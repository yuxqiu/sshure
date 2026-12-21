//! `sshure session-socket` as a shell's startup runs it: what it prints,
//! and when it says why it prints nothing.

mod common;

use std::process::Command;

/// Runs it with only `env` in its environment: (standard output, standard
/// error).
fn session_socket(env: &[(&str, &str)]) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_sshure"))
        .arg("session-socket")
        .env_clear()
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn a_forwarded_agent_is_printed_without_a_runtime_dir_and_without_a_message() {
    let (stdout, stderr) = session_socket(&[
        ("SSH_CONNECTION", "10.0.0.1 50000 10.0.0.2 22"),
        ("SSH_AUTH_SOCK", "/made-up/forwarded.sock"),
    ]);
    assert_eq!(
        (stdout.as_str(), stderr.as_str()),
        ("/made-up/forwarded.sock", "")
    );
}

#[test]
fn without_a_runtime_dir_nothing_is_printed_and_a_script_is_not_told_why() {
    let (stdout, stderr) = session_socket(&[("SSH_AUTH_SOCK", "/made-up/other.sock")]);
    assert_eq!((stdout.as_str(), stderr.as_str()), ("", ""));
}

#[test]
fn without_a_runtime_dir_a_person_at_a_terminal_is_told_why() {
    let dir = tempfile::tempdir().unwrap();
    let sshure = env!("CARGO_BIN_EXE_sshure");
    // The test terminal sets XDG_RUNTIME_DIR, which the shell unsets.
    let script = format!("unset XDG_RUNTIME_DIR; {sshure} session-socket; echo \"status=$?.\"");
    let mut shown =
        common::Wrapped::start_plain(dir.path(), dir.path(), &["sh", "-c", &script], &[]);
    assert!(shown.wait_for_exit().success());
    let shown = shown.contents().replace('\n', "");
    assert!(
        shown.contains("XDG_RUNTIME_DIR is not set")
            && shown.contains("no SSH agent for this session")
            && shown.contains("status=0."),
        "{shown}"
    );
}

#[test]
fn with_a_runtime_dir_the_agents_socket_is_printed() {
    let (stdout, stderr) = session_socket(&[("XDG_RUNTIME_DIR", "/made-up/runtime")]);
    assert_eq!(
        (stdout.as_str(), stderr.as_str()),
        ("/made-up/runtime/sshure/agent.sock", "")
    );
}
