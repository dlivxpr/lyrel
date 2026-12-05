use super::*;
use lyrel_wire::terminal::{HistoryRange, Precision, Terminal};

fn foreground(client: &mut Client) -> (Terminal, u32) {
    let terminal = open(client, command());
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable");
    };
    await_text(client, &format!("original:{pid}"));
    client.request(ClientRequest::TakeControl).unwrap();
    (terminal, pid)
}

#[test]
fn crash_restores_complete_evidence_and_resumes_original_job() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let (terminal, pid) = foreground(&mut client);
    send(&mut client, "before-crash");
    await_text(&mut client, &format!("reply:{pid}:before-crash"));
    client.update().unwrap();
    let before = client.screen().unwrap().clone();
    let rows = client.rows().to_vec();
    source.0.kill().unwrap();
    source.0.wait().unwrap();

    let mut target = Runtime::start(state.path());
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    let screen = returning.screen().unwrap();
    assert_eq!(screen.process, Process::Running { pid });
    assert_eq!(screen.precision, Precision::Exact);
    assert_eq!(screen.history, before.history);
    assert_eq!(screen.cursor, before.cursor);
    assert_eq!(screen.modes, before.modes);
    assert_eq!(returning.rows(), rows);
    assert!(matches!(screen.retained_output, Some(HistoryRange { first: 0, end }) if end > 0));
    returning.request(ClientRequest::TakeControl).unwrap();
    send(&mut returning, "after-crash");
    await_text(&mut returning, &format!("reply:{pid}:after-crash"));
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}
