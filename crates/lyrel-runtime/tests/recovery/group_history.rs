#[cfg(feature = "cold-test-hooks")]
#[test]
fn full_history_group_retains_original_anchors_or_aborts_as_one() {
    use lyrel_transport::{Endpoint, PRIVATE};
    use lyrel_wire::holder::{Evidence, Position, Request, Response, VERSION, Writer};
    use lyrel_wire::terminal::RecoveryReason;

    fn holder_status(root: &Path, terminal: Terminal) -> (Writer, Evidence) {
        let catalog: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("terminal-catalog-v1.json")).unwrap())
                .unwrap();
        let entry = catalog["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| {
                serde_json::from_value::<Terminal>(entry["terminal"].clone()).unwrap() == terminal
            })
            .unwrap();
        let endpoint: Endpoint = serde_json::from_value(entry["holder_endpoint"].clone()).unwrap();
        let mut wire = endpoint.connect(VERSION, PRIVATE).unwrap();
        wire.send(&Request::Owner {
            owner: serde_json::from_value(catalog["owner"].clone()).unwrap(),
        })
        .unwrap();
        let Response::Claimed { writer, .. } = wire.recv().unwrap() else {
            panic!("writer unavailable")
        };
        wire.send(&Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        })
        .unwrap();
        let Response::Read { evidence, .. } = wire.recv().unwrap() else {
            panic!("position unavailable")
        };
        (writer, evidence)
    }

    for (allowance, abort) in [(256 * 1024, false), (0, true)] {
        let state = fixture_state();
        let mut source = Runtime(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state.path())
                .env("LYREL_RUNTIME_HANDOVER_TEST_ALLOWANCE", allowance.to_string())
                .env("LYREL_RUNTIME_HANDOVER_TEST_WAIT", "1")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let (mut first, a, a_pid) = open_fixture(state.path(), false);
        let (mut second, b, b_pid) = open_fixture(state.path(), false);
        for client in [&mut first, &mut second] {
            input(client, "prepare-quota\n");
            wait_visible(client, |client| client.text().contains("quota-ready"));
        }
        let collect = |client: &mut PushClient, terminal| {
            let mut rows = std::collections::BTreeMap::new();
            for item in walk(client, terminal) {
                let HistoryItem::Row(row) = item else {
                    panic!("unexpected history gap")
                };
                rows.insert(row.start, row.runs);
            }
            rows
        };
        let a_before = collect(&mut first, a);
        let b_before = collect(&mut second, b);
        assert!(a_before.len() >= 1900 && b_before.len() >= 1900);
        let a_writer = holder_status(state.path(), a).0;
        let b_writer = holder_status(state.path(), b).0;
        let mut coordinator = await_client(state.path());
        let result = std::thread::scope(|scope| {
            let handover = scope.spawn(|| coordinator.request(ClientRequest::Handover).unwrap());
            let until = Instant::now() + Duration::from_secs(8);
            while !holder_status(state.path(), a).1.pinned
                || !holder_status(state.path(), b).1.pinned
            {
                assert!(Instant::now() < until, "group did not pin both Holders");
                std::thread::sleep(Duration::from_millis(5));
            }
            if !abort {
                input(&mut first, "roll-160\n");
            }
            input(&mut second, "roll-160\n");
            if !abort {
                for client in [&mut first, &mut second] {
                    for size in [Size { cols: 100, ..WIDE }, WIDE] {
                        assert_eq!(
                            client.request(ClientRequest::Resize(size)).unwrap(),
                            ClientResponse::Done
                        );
                    }
                }
            }
            let until = Instant::now() + Duration::from_secs(8);
            while !state.path().join("group-fixture-continue").exists() {
                let finished = |client: &mut PushClient| {
                    if let Some(PushNotice::Display { .. }) =
                        client.next(Duration::from_millis(5)).unwrap()
                    {
                        client.acknowledge_display().unwrap();
                    }
                    client.text().contains("roll-done")
                };
                if finished(&mut second) && (abort || finished(&mut first)) {
                    std::fs::write(state.path().join("group-fixture-continue"), []).unwrap();
                }
                assert!(
                    Instant::now() < until,
                    "foreground did not roll its history"
                );
            }
            handover.join().unwrap()
        });
        if abort {
            let ClientResponse::HandoverBlocked { blockers } = result else {
                panic!("expected a group abort: {result:?}")
            };
            assert_eq!(blockers.len(), 1);
            assert_eq!(blockers[0].terminal, b);
            assert_eq!(blockers[0].reason, RecoveryReason::PinnedQuota);
        } else {
            assert!(
                matches!(result, ClientResponse::Transferred { .. }),
                "{result:?}"
            );
        }
        let mut owner = if abort {
            source
        } else {
            source.wait();
            let owner = Runtime::start(state.path());
            await_client(state.path());
            first = PushClient::connect(state.path()).unwrap();
            second = PushClient::connect(state.path()).unwrap();
            first.attach(a, WIDE, None).unwrap();
            wait_visible(&mut first, |client| client.screen().is_some());
            second.attach(b, WIDE, None).unwrap();
            wait_visible(&mut second, |client| client.screen().is_some());
            owner
        };
        for (client, terminal, pid, old_writer, original) in [
            (&mut first, a, a_pid, a_writer, a_before),
            (&mut second, b, b_pid, b_writer, b_before),
        ] {
            let (writer, evidence) = holder_status(state.path(), terminal);
            assert!(!evidence.pinned);
            assert_eq!(writer.epoch, old_writer.epoch + u64::from(!abort));
            assert_eq!(client.screen().unwrap().process, Process::Running { pid });
            if !abort {
                let recovered = collect(client, terminal);
                assert!(
                    original
                        .iter()
                        .all(|(point, runs)| recovered.get(point) == Some(runs))
                );
            }
            client.request(ClientRequest::TakeControl).unwrap();
            input(client, "fresh\n");
            wait_visible(client, |client| {
                client.text().contains(&format!("fresh:{pid}"))
            });
            println!(
                "allowance={allowance}, aborted={abort}, pid={pid}, ordered head={:?}, history before={:?}..={:?}, count={}, writer epoch {} -> {}",
                evidence.head,
                original.first_key_value().map(|(point, _)| point),
                original.last_key_value().map(|(point, _)| point),
                original.len(),
                old_writer.epoch,
                writer.epoch
            );
        }
        assert!(
            std::fs::read_dir(state.path())
                .unwrap()
                .flatten()
                .all(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with("terminal-cold-") && !name.starts_with("terminal-checkpoint-")
                })
        );
        first.request(ClientRequest::Shutdown).unwrap();
        owner.wait();
    }
}
