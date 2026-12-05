//! The pty's line discipline decides whether a prompt can reach an agent at all.
//!
//! Measured on the fleet (swarm-bykl, 2026-12-04): a prompt written into a pane whose
//! agent harness was still in its boot sequence returned `agent_prompted`, appeared in
//! full on the pane, and never became a turn, because the pty was still in canonical
//! mode with echo on — the kernel echoed the bytes and the booting harness discarded
//! them. `herdr agent prompt` now refuses that state instead of reporting a delivery.
//! `herdr agent send-keys` was a second door onto the same defect (swarm-xg9u): the kernel echoed
//! the keys and the booting harness discarded them, and the request answered `ok`. It refuses that
//! state too, under its own code, so a refused key press is not mistaken for a refused prompt.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::api::schema::{AgentPromptParams, AgentSendKeysParams, Method, Request};
use crate::app::{App, AppPolicy, AppState};
use crate::detect::{Agent, AgentState};
use crate::pty::actor::{PtyIoActor, PtyIoActorConfig, PtyReadResult};
use crate::terminal::TerminalRuntime;

fn pty_pair() -> (OwnedFd, std::fs::File) {
    let mut master = -1;
    let mut slave = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    (
        unsafe { OwnedFd::from_raw_fd(master) },
        std::fs::File::from(unsafe { OwnedFd::from_raw_fd(slave) }),
    )
}

/// Put the slave side into the mode a terminal is in while a shell, or a booting agent
/// harness, owns it: canonical input, optionally echoing what it is given.
fn set_line_mode(slave: &std::fs::File, canonical: bool, echo: bool) {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(slave.as_raw_fd(), termios.as_mut_ptr()) },
        0
    );
    let mut termios = unsafe { termios.assume_init() };
    termios.c_lflag &= !(libc::ICANON | libc::ECHO);
    if canonical {
        termios.c_lflag |= libc::ICANON;
    }
    if echo {
        termios.c_lflag |= libc::ECHO;
    }
    assert_eq!(
        unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &termios) },
        0
    );
}

fn owner(master: &OwnedFd) -> Option<super::unix_common::PtyInputOwner> {
    super::unix_common::pty_input_owner(master.as_raw_fd()).expect("termios of a pty")
}

#[test]
fn a_fresh_pty_is_line_buffered_and_echoing() {
    let (master, _slave) = pty_pair();
    assert_eq!(
        owner(&master),
        Some(super::unix_common::PtyInputOwner::LineBuffered)
    );
}

#[test]
fn raw_mode_is_the_only_state_an_interactive_agent_can_be_reading() {
    let (master, slave) = pty_pair();
    set_line_mode(&slave, false, false);
    assert_eq!(
        owner(&master),
        Some(super::unix_common::PtyInputOwner::Interactive)
    );
}

#[test]
fn echo_without_canonical_input_is_still_not_an_agent() {
    // A booting harness that has half-restored the terminal echoes what it is given
    // without ever reading it as keys, so echo alone is enough to refuse.
    let (master, slave) = pty_pair();
    set_line_mode(&slave, false, true);
    assert_eq!(
        owner(&master),
        Some(super::unix_common::PtyInputOwner::LineBuffered)
    );
}

#[test]
fn canonical_input_without_echo_is_still_line_buffered() {
    let (master, slave) = pty_pair();
    set_line_mode(&slave, true, false);
    assert_eq!(
        owner(&master),
        Some(super::unix_common::PtyInputOwner::LineBuffered)
    );
}

#[test]
fn a_non_terminal_fd_has_no_line_discipline_to_judge() {
    let (reader, _writer) = std::io::pipe().expect("pipe");
    let pipe_file = std::fs::File::from(std::os::fd::OwnedFd::from(reader));
    assert_eq!(
        super::unix_common::pty_input_owner(pipe_file.as_raw_fd()).expect("a pipe is not an error"),
        None
    );
    // With no line discipline there is nothing to refuse, so the write reports for itself.
    super::unix_common::validate_agent_input(Some(&pipe_file)).unwrap();
}

#[test]
fn validate_agent_input_refuses_a_pty_that_no_agent_is_reading() {
    let (master, slave) = pty_pair();
    set_line_mode(&slave, true, true);
    let master = std::fs::File::from(master);
    let error = super::unix_common::validate_agent_input(Some(&master)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        super::unix_common::AGENT_TERMINAL_NOT_READY
    );

    set_line_mode(&slave, false, false);
    super::unix_common::validate_agent_input(Some(&master)).unwrap();
}

fn app_with_actor(
    handle: crate::pty::actor::PtyIoActorHandle,
) -> (App, String, crate::terminal::TerminalId) {
    let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(
        &crate::config::Config::default(),
        AppPolicy::TEST,
        None,
        api_rx,
        crate::api::EventHub::default(),
    );
    app.state = AppState::test_with_adversarial_identity_state();
    let pane = app.state.workspaces[0].tabs[0].root_pane;
    let terminal_id = app.state.workspaces[0].terminal_id(pane).unwrap().clone();
    app.terminal_runtimes.insert(
        terminal_id.clone(),
        TerminalRuntime::test_with_actor(handle),
    );
    let pane_id = app.public_pane_id(0, pane).unwrap();
    (app, pane_id, terminal_id)
}

/// Drive the same deferred path the app runtime uses for `agent.prompt`.
fn prompt(app: &mut App, target: &str, text: &str) -> serde_json::Value {
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    let handled = app.handle_deferred_agent_api_request(
        Request {
            id: "prompt".into(),
            method: Method::AgentPrompt(AgentPromptParams {
                target: target.into(),
                text: text.into(),
                wait: None,
            }),
        },
        respond_to,
    );
    assert!(handled, "agent.prompt is handled by the app runtime");
    let response = response_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("agent prompt answers");
    serde_json::from_str(&response).expect("agent prompt answers with JSON")
}

fn read_available(slave: &mut std::fs::File) -> Vec<u8> {
    let mut poll = libc::pollfd {
        fd: slave.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut poll, 1, 1_000) };
    if ready <= 0 {
        return Vec::new();
    }
    let mut received = vec![0; 4096];
    let count = slave.read(&mut received).unwrap_or(0);
    received.truncate(count);
    received
}

/// Drive `agent.send_keys` through the same synchronous dispatch the api server uses.
fn send_keys(app: &mut App, target: &str, keys: &[&str]) -> serde_json::Value {
    let response = app.handle_api_request(Request {
        id: "send-keys".into(),
        method: Method::AgentSendKeys(AgentSendKeysParams {
            target: target.into(),
            keys: keys.iter().map(|key| (*key).to_string()).collect(),
        }),
    });
    serde_json::from_str(&response).expect("send-keys answers with JSON")
}

fn spawn_actor(master: OwnedFd) -> crate::pty::actor::PtyIoActorHandle {
    PtyIoActor::spawn(PtyIoActorConfig {
        pane_id: 1,
        master_fd: master,
        initially_quiesced: false,
        on_read: Box::new(|_| PtyReadResult::empty()),
        on_reader_exit: None,
    })
    .expect("pty actor starts")
}

#[tokio::test]
async fn a_prompt_into_a_booting_harness_is_refused_and_writes_nothing() {
    let (master, mut slave) = pty_pair();
    set_line_mode(&slave, true, true);
    let (mut app, _pane_id, terminal_id) = app_with_actor(spawn_actor(master));

    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    let _ = terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
    terminal.set_agent_name("worker".into());

    let response = prompt(&mut app, "worker", "start the work");
    assert_eq!(
        response["error"]["code"], "agent_not_ready",
        "a booting harness must be refused, not prompted: {response}"
    );
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("canonical/echo"),
        "the refusal must name the state that stops delivery: {response}"
    );
    assert_eq!(
        read_available(&mut slave),
        b"",
        "a refused prompt must not put a single byte on the pty"
    );

    // Same pane, same agent: once the harness owns the terminal in raw mode the prompt is
    // accepted and the bytes really do arrive.
    set_line_mode(&slave, false, false);
    let response = prompt(&mut app, "worker", "start the work");
    assert!(
        response.get("error").is_none(),
        "an agent holding the terminal must accept the prompt: {response}"
    );
    let received = read_available(&mut slave);
    assert!(
        String::from_utf8_lossy(&received).contains("start the work"),
        "the accepted prompt must reach the pty: {received:?}"
    );
}

/// A zero-byte assertion is only evidence if the instrument could have reported bytes.
///
/// `read_available` reads the SLAVE side of a canonical pty, where the kernel holds input in its
/// line buffer until a delimiter arrives. The refused key payload in the test below therefore ends
/// in `Enter` — the byte that makes a leak observable — and this test proves a leak WOULD be seen:
/// bytes written straight to the master with a line ending come back out of the slave. Without it,
/// "zero bytes" could be a property of the instrument rather than of the refusal.
#[test]
fn the_slave_side_instrument_reports_bytes_that_are_actually_written() {
    let (master, mut slave) = pty_pair();
    set_line_mode(&slave, true, true);
    let mut master = std::fs::File::from(master);
    master.write_all(b"LEAK\r").unwrap();
    master.flush().unwrap();
    let received = read_available(&mut slave);
    assert!(
        String::from_utf8_lossy(&received).contains("LEAK"),
        "a write that does happen must be visible to the zero-byte assertion: {received:?}"
    );
}

/// The send-keys half of swarm-bykl: keys aimed at a booting harness are echoed by the kernel and
/// never read by the agent, so `agent.send_keys` must refuse them rather than report a delivery.
#[tokio::test]
async fn send_keys_into_a_booting_harness_is_refused_and_writes_nothing() {
    let (master, mut slave) = pty_pair();
    set_line_mode(&slave, true, true);
    let (mut app, _pane_id, terminal_id) = app_with_actor(spawn_actor(master));

    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    let _ = terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
    terminal.set_agent_name("worker".into());

    let response = send_keys(&mut app, "worker", &["up", "enter"]);
    assert_eq!(
        response["error"]["code"], "agent_send_keys_not_ready",
        "a key press aimed at a booting harness must be refused under its own code: {response}"
    );
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("canonical/echo"),
        "the refusal must name the state that stops delivery: {response}"
    );
    assert_eq!(
        read_available(&mut slave),
        b"",
        "a refused key press must not put a single byte on the pty"
    );

    // Same pane, same agent: once the harness owns the terminal in raw mode the keys are accepted
    // and really arrive. The pty's ICRNL maps `enter` to NL on the slave side, so the byte read
    // back is not the CR that was written.
    set_line_mode(&slave, false, false);
    let response = send_keys(&mut app, "worker", &["up", "enter"]);
    assert!(
        response.get("error").is_none(),
        "an agent holding the terminal must accept keys: {response}"
    );
    let received = read_available(&mut slave);
    assert!(
        received.starts_with(b"\x1b[A"),
        "the accepted keys must reach the pty: {received:?}"
    );
    assert!(
        received.ends_with(b"\n") || received.ends_with(b"\r"),
        "the accepted Enter must reach the pty as a line ending: {received:?}"
    );
}
