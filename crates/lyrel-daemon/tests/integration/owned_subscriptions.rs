//! Behavioral tests for strongly-typed `owned_subscriptions` (`SessionDelivery`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lyrel_daemon::owned_subscriptions::{
    BinaryReplyRequestKind, RequestContext, SessionDelivery, SourceId, SubscriptionError,
};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::SessionOutboundMessage;
use lyrel_protocol::session::plugins::{PluginRpcClosedPayload, PluginsOutbound};
use tokio::sync::Mutex;
use uuid::Uuid;

#[test]
fn bind_once_forbids_renegotiation() {
    let delivery = SessionDelivery::new();
    let s1 = SourceId::new(1);

    assert!(delivery.attach(s1, SubscriptionOwnership::Modern).is_ok());
    // Idempotent with same mode
    assert!(delivery.attach(s1, SubscriptionOwnership::Modern).is_ok());
    // Renegotiating to Legacy must fail
    let err = delivery
        .attach(s1, SubscriptionOwnership::Legacy)
        .expect_err("renegotiation must fail");
    assert_eq!(err, SubscriptionError::RenegotiationForbidden);

    let s2 = SourceId::new(2);
    assert!(delivery.attach(s2, SubscriptionOwnership::Legacy).is_ok());
    assert_eq!(
        delivery.attach(s2, SubscriptionOwnership::Modern),
        Err(SubscriptionError::RenegotiationForbidden)
    );
}

#[tokio::test]
async fn modern_assigns_server_uuid_and_rejects_client_chosen_id() {
    let delivery = SessionDelivery::new();
    let source = SourceId::new(10);
    delivery
        .attach(source, SubscriptionOwnership::Modern)
        .unwrap();

    // Missing requestId rejected in Modern mode
    let no_req_id = delivery.request_context(source, None, None).unwrap();
    let err = delivery
        .begin_subscription(
            &no_req_id,
            "timeline",
            None,
            None,
            Arc::new(|| true),
            Arc::new(|| {}),
        )
        .expect_err("modern requires requestId");
    assert_eq!(err, SubscriptionError::MissingRequestId);

    // Client-chosen subscriptionId rejected in Modern mode
    let ctx = delivery
        .request_context(source, Some("req-1".to_owned()), None)
        .unwrap();
    let err = delivery
        .begin_subscription(
            &ctx,
            "timeline",
            Some("client-chosen-id"),
            None,
            Arc::new(|| true),
            Arc::new(|| {}),
        )
        .expect_err("modern must reject client-chosen subscriptionId");
    assert_eq!(err, SubscriptionError::ClientSubscriptionIdForbidden);

    // Valid Modern subscription gets a server-assigned UUID
    let sub = delivery
        .begin_subscription(
            &ctx,
            "timeline",
            None,
            None,
            Arc::new(|| true),
            Arc::new(|| {}),
        )
        .expect("modern sub ok");
    assert_eq!(sub.id(), sub.response_id());
    assert!(Uuid::parse_str(sub.id()).is_ok(), "id must be a valid UUID");

    // DeliveryProof is valid for owning source and rejected for another source
    let other = SourceId::new(11);
    delivery
        .attach(other, SubscriptionOwnership::Modern)
        .unwrap();
    let proof = sub.delivery_proof().expect("active proof");
    assert!(delivery.permits(source, &proof));
    assert!(!delivery.permits(other, &proof));
}

#[tokio::test]
async fn legacy_allows_client_id_and_replaces_same_slot() {
    let delivery = SessionDelivery::new();
    let source = SourceId::new(20);
    delivery
        .attach(source, SubscriptionOwnership::Legacy)
        .unwrap();
    let ctx = delivery.request_context(source, None, None).unwrap();

    let stopped_first = Arc::new(AtomicBool::new(false));
    let stopped_first_cb = Arc::clone(&stopped_first);
    let sub1 = delivery
        .begin_subscription(
            &ctx,
            "terminals",
            Some("legacy-1"),
            Some("slot-a"),
            Arc::new(|| true),
            Arc::new(move || stopped_first_cb.store(true, Ordering::Release)),
        )
        .unwrap();
    assert_eq!(sub1.response_id(), "legacy-1");

    let sub2 = delivery
        .begin_subscription(
            &ctx,
            "terminals",
            Some("legacy-2"),
            Some("slot-a"),
            Arc::new(|| true),
            Arc::new(|| {}),
        )
        .unwrap();
    assert_eq!(sub2.response_id(), "legacy-2");
    assert!(
        stopped_first.load(Ordering::Acquire),
        "prior slot sub must stop"
    );
    assert!(sub1.token().is_cancelled());
    assert!(!sub2.token().is_cancelled());
    assert_eq!(delivery.source_registration_count(source), 1);
}

#[tokio::test]
async fn detach_automatically_cancels_all_request_and_subscription_tokens() {
    let delivery = SessionDelivery::new();
    let source = SourceId::new(30);
    delivery
        .attach(source, SubscriptionOwnership::Modern)
        .unwrap();

    let req1 = delivery
        .request_context(source, Some("r1".to_owned()), None)
        .unwrap();
    let req2 = delivery
        .request_context(source, Some("r2".to_owned()), None)
        .unwrap();

    let stops = Arc::new(AtomicUsize::new(0));
    let s1_cb = Arc::clone(&stops);
    let s2_cb = Arc::clone(&stops);
    let sub1 = delivery
        .begin_subscription(
            &req1,
            "timeline",
            None,
            None,
            Arc::new(|| true),
            Arc::new(move || {
                s1_cb.fetch_add(1, Ordering::AcqRel);
            }),
        )
        .unwrap();
    let sub2 = delivery
        .begin_subscription(
            &req2,
            "plugin-rpc",
            None,
            None,
            Arc::new(|| true),
            Arc::new(move || {
                s2_cb.fetch_add(1, Ordering::AcqRel);
            }),
        )
        .unwrap();

    let proof1 = sub1.delivery_proof().unwrap();
    assert!(delivery.permits(source, &proof1));

    delivery.detach(source);

    assert!(req1.cancel.is_cancelled());
    assert!(req2.cancel.is_cancelled());
    assert!(sub1.token().is_cancelled());
    assert!(sub2.token().is_cancelled());
    assert_eq!(stops.load(Ordering::Acquire), 2);
    assert_eq!(delivery.source_registration_count(source), 0);
    assert!(!delivery.permits(source, &proof1));
    assert!(sub1.delivery_proof().is_none());
}

#[tokio::test]
async fn permission_revocation_emits_close_notification_via_terminal_bypass() {
    let delivery = SessionDelivery::new();
    let source = SourceId::new(40);
    delivery
        .attach(source, SubscriptionOwnership::Modern)
        .unwrap();
    let req = delivery
        .request_context(
            source,
            Some("r-plug".to_owned()),
            BinaryReplyRequestKind::from_wire_tag("plugin.rpc.invoke.request"),
        )
        .unwrap();

    let allowed = Arc::new(AtomicBool::new(true));
    let allowed_clone = Arc::clone(&allowed);
    let sub = delivery
        .begin_subscription(
            &req,
            "plugin-rpc",
            None,
            None,
            Arc::new(move || allowed_clone.load(Ordering::Acquire)),
            Arc::new(|| {}),
        )
        .unwrap();
    let sub_id = sub.response_id().to_owned();

    // Normal proof works while allowed
    let proof_before = sub.delivery_proof().unwrap();
    assert!(delivery.permits(source, &proof_before));

    // Revoke permission
    allowed.store(false, Ordering::Release);
    assert!(
        sub.delivery_proof().is_none(),
        "normal delivery must stop once revoked"
    );
    assert!(!delivery.permits(source, &proof_before));

    let emitted = Arc::new(Mutex::new(Vec::<(SourceId, SessionOutboundMessage)>::new()));
    let emitted_cb = Arc::clone(&emitted);

    let revoked_count = delivery.release_disallowed(Some("plugin-rpc"), |owner| {
        let close_msg = SessionOutboundMessage::Plugins(Box::new(PluginsOutbound::RpcClosed {
            payload: PluginRpcClosedPayload {
                subscription_id: owner.response_id.to_owned(),
                reason: Some("permission_revoked".to_owned()),
                code: None,
                message: None,
            },
        }));
        let bypass_proof = owner.issue_terminal_bypass_proof();
        assert!(
            delivery.permits_terminal_bypass(owner.source_id, &bypass_proof),
            "terminal bypass must permit close frame even after allow() is false"
        );
        emitted_cb
            .try_lock()
            .unwrap()
            .push((owner.source_id, close_msg));
    });

    assert_eq!(revoked_count, 1);
    assert!(sub.token().is_cancelled());
    assert_eq!(delivery.source_registration_count(source), 0);

    let sent = emitted.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, source);
    assert_eq!(sent[0].1.wire_type(), "plugin.rpc.closed");
    if let SessionOutboundMessage::Plugins(inner) = &sent[0].1 {
        if let PluginsOutbound::RpcClosed { payload } = inner.as_ref() {
            assert_eq!(payload.subscription_id, sub_id);
        } else {
            panic!("expected RpcClosed");
        }
    } else {
        panic!("expected Plugins outbound");
    }
}

#[test]
fn binary_reply_restricted_strictly_to_allowed_request_kinds() {
    let delivery = SessionDelivery::new();
    let source = SourceId::new(50);
    delivery
        .attach(source, SubscriptionOwnership::Modern)
        .unwrap();

    // Allowed: file_explorer_request
    let fs_ctx: RequestContext = delivery
        .request_context(
            source,
            Some("r-fs".to_owned()),
            Some(BinaryReplyRequestKind::FileExplorerRequest),
        )
        .unwrap();
    let fs_proof = delivery
        .authorize_binary_reply(&fs_ctx)
        .expect("file_explorer_request allows binary reply");
    assert!(delivery.permits(source, &fs_proof));

    // Allowed: plugin.rpc.invoke.request
    let plugin_ctx = delivery
        .request_context(
            source,
            Some("r-plugin".to_owned()),
            Some(BinaryReplyRequestKind::PluginRpcInvokeRequest),
        )
        .unwrap();
    let plugin_proof = delivery
        .authorize_binary_reply(&plugin_ctx)
        .expect("plugin.rpc.invoke.request allows binary reply");
    assert!(delivery.permits(source, &plugin_proof));

    // Disallowed: any other request kind (None)
    let other_ctx = delivery
        .request_context(source, Some("r-other".to_owned()), None)
        .unwrap();
    assert_eq!(
        delivery.authorize_binary_reply(&other_ctx),
        Err(SubscriptionError::BinaryReplyNotAllowed)
    );

    // Check enum conversion rejects unknown/other request tags
    assert_eq!(
        BinaryReplyRequestKind::from_wire_tag("file_explorer_request"),
        Some(BinaryReplyRequestKind::FileExplorerRequest)
    );
    assert_eq!(
        BinaryReplyRequestKind::from_wire_tag("plugin.rpc.invoke.request"),
        Some(BinaryReplyRequestKind::PluginRpcInvokeRequest)
    );
    assert_eq!(
        BinaryReplyRequestKind::from_wire_tag("fetch_agent_request"),
        None
    );
    assert_eq!(
        BinaryReplyRequestKind::from_wire_tag("send_agent_message_request"),
        None
    );
}
