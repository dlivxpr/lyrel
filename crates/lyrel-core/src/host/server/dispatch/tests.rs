use super::super::serve;
use super::test_support::SlowGit;
use super::*;
use crate::daemon::control::{ControlHello, ControlServerMsg};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

#[test]
fn cancelling_an_inflight_request_drops_its_reply_but_keeps_the_link_usable() {
    let (host, started, release, finished) = SlowGit::gated();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let served = std::thread::spawn(move || {
        let (server, _) = listener.accept().unwrap();
        serve(server, host).unwrap();
    });
    let mut peer = TcpStream::connect(address).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ControlClientMsg::Hello(ControlHello::host_rpc("cancel-token", "cancel-consumer"))
        .encode(&mut peer)
        .unwrap();
    peer.flush().unwrap();
    assert!(matches!(
        ControlServerMsg::read(&mut peer).unwrap(),
        ControlServerMsg::HelloOk(_)
    ));

    ControlClientMsg::Request {
        req_id: 41,
        req: ControlRequest::Git {
            cwd: ".".into(),
            args: vec!["status".into()],
        },
    }
    .encode(&mut peer)
    .unwrap();
    peer.flush().unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();

    // Cancel only after the Host has entered Git, and leave that work blocked
    // until a different correlated request has answered on this same link.
    ControlClientMsg::Cancel { req_id: 41 }
        .encode(&mut peer)
        .unwrap();
    ControlClientMsg::Request {
        req_id: 42,
        req: ControlRequest::Ping,
    }
    .encode(&mut peer)
    .unwrap();
    peer.flush().unwrap();
    assert_eq!(
        ControlServerMsg::read(&mut peer).unwrap(),
        ControlServerMsg::Response {
            req_id: 42,
            reply: ControlReply::Ok(ReplyOk::Pong)
        }
    );

    release.send(()).unwrap();
    finished.recv_timeout(Duration::from_secs(5)).unwrap();
    // Give the completed worker a full read interval to leak a response. The
    // retired correlation must remain silent, not just lose a race to Ping.
    peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let silence = ControlServerMsg::read(&mut peer).unwrap_err();
    assert!(
        matches!(
            silence.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
        "{silence}"
    );

    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ControlClientMsg::Request {
        req_id: 43,
        req: ControlRequest::Ping,
    }
    .encode(&mut peer)
    .unwrap();
    peer.flush().unwrap();
    assert_eq!(
        ControlServerMsg::read(&mut peer).unwrap(),
        ControlServerMsg::Response {
            req_id: 43,
            reply: ControlReply::Ok(ReplyOk::Pong)
        }
    );
    drop(peer);
    served.join().unwrap();
}

#[test]
fn tab_move_to_workspace_advertises_feature_and_transfers_atomically_over_wire() {
    use super::super::{Services, serve_with};
    use crate::core::machine::{MACHINE_FILE, MachineStore, PaneSeed};
    use crate::daemon::control::{ControlClient, ControlRequest, ReplyOk, feature};
    use crate::host::local::LocalHost;

    let dir = tempfile::TempDir::new().unwrap();
    let machine = MachineStore::open(dir.path().join(MACHINE_FILE));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let machine_for_server = Arc::clone(&machine);
    let served = std::thread::spawn(move || {
        let (server, _) = listener.accept().unwrap();
        serve_with(
            server,
            LocalHost::new(),
            Services::with_machine(machine_for_server),
        )
        .unwrap();
    });

    let stream = TcpStream::connect(address).unwrap();
    let read_half = stream.try_clone().unwrap();
    let shutdown_handle = stream.try_clone().unwrap();
    let hello = ControlHello::host_rpc("transfer-token", "transfer-test");
    let client =
        ControlClient::connect_with(read_half, stream, None, &hello, Box::new(|_| {})).unwrap();
    assert!(
        client.hello().has_feature(feature::TAB_TRANSFER),
        "server with machine store must advertise tab-transfer-v1"
    );

    let ws1 = match client
        .call(ControlRequest::WorkspaceCreate {
            name: Some("source".into()),
            workspace: None,
        })
        .unwrap()
    {
        ReplyOk::WorkspaceTree(ws) => ws.id,
        other => panic!("expected WorkspaceTree, got {other:?}"),
    };
    let ws2 = match client
        .call(ControlRequest::WorkspaceCreate {
            name: Some("dest".into()),
            workspace: None,
        })
        .unwrap()
    {
        ReplyOk::WorkspaceTree(ws) => ws.id,
        other => panic!("expected WorkspaceTree, got {other:?}"),
    };
    let tab = match client
        .call(ControlRequest::TabCreate {
            workspace: ws1,
            at: None,
            pane: PaneSeed {
                pane: 42,
                cwd: Some("/project".into()),
                shell: None,
                agent: None,
                ssh_spec: None,
            },
            tab: None,
            focus: true,
        })
        .unwrap()
    {
        ReplyOk::TabTree(t) => *t,
        other => panic!("expected TabTree, got {other:?}"),
    };

    let reply = client
        .call(ControlRequest::TabMoveToWorkspace {
            from: ws1,
            to: ws2,
            tab: tab.id,
            at: Some(0),
        })
        .unwrap();
    assert_eq!(reply, ReplyOk::Unit);

    let tree = match client.call(ControlRequest::MachineGet).unwrap() {
        ReplyOk::MachineTree(m) => *m,
        other => panic!("expected MachineTree, got {other:?}"),
    };
    assert!(
        tree.workspaces
            .iter()
            .find(|w| w.id == ws1)
            .unwrap()
            .tabs
            .is_empty()
    );
    assert_eq!(
        tree.workspaces
            .iter()
            .find(|w| w.id == ws2)
            .unwrap()
            .tabs
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![tab.id]
    );
    assert!(
        tree.panes.iter().any(|p| p.id == 42),
        "pane record must survive cross-workspace transfer"
    );

    // Invalid transfer (same workspace) fails atomically without altering ws2.
    assert!(
        client
            .call(ControlRequest::TabMoveToWorkspace {
                from: ws2,
                to: ws2,
                tab: tab.id,
                at: None,
            })
            .is_err()
    );
    assert_eq!(
        machine.workspace(ws2).unwrap().tabs.len(),
        1,
        "failed transfer must leave target workspace intact"
    );

    let _ = shutdown_handle.shutdown(std::net::Shutdown::Both);
    drop(client);
    served.join().unwrap();
}
