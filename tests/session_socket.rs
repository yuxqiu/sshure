//! `sshure shell-init` as a shell's startup runs it, where it only sets
//! `SSH_AUTH_SOCK`: the socket it names, and when it says why. Read from
//! the record it prints for nushell, so that is checked too.

mod common;

use std::process::Command;

use sshure::socket_dir::SocketDir;

/// Runs `sshure shell-init nu` with only `env` in its environment: (the
/// socket it sets, or `""` when it unsets it, and its standard error).
fn session_socket(env: &[(&str, &str)]) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_sshure"))
        .args(["shell-init", "nu"])
        .env_clear()
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let record: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["exec"], serde_json::Value::Null, "{record}");
    (
        record["SSH_AUTH_SOCK"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn a_forwarded_agent_is_kept_without_a_runtime_dir_and_without_a_message() {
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
fn without_a_runtime_dir_the_socket_is_unset_and_a_script_is_not_told_why() {
    let (stdout, stderr) = session_socket(&[("SSH_AUTH_SOCK", "/made-up/other.sock")]);
    assert_eq!((stdout.as_str(), stderr.as_str()), ("", ""));
}

#[test]
fn without_a_runtime_dir_a_person_at_a_terminal_is_told_why() {
    let dir = tempfile::tempdir().unwrap();
    let sshure = env!("CARGO_BIN_EXE_sshure");
    // The test terminal sets XDG_RUNTIME_DIR, which the shell unsets.
    let script = format!("unset XDG_RUNTIME_DIR; {sshure} shell-init nu; echo \"status=$?.\"");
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
fn with_a_runtime_dir_the_agents_socket_is_set() {
    use std::os::unix::fs::PermissionsExt;
    let runtime_dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = runtime_dir.path().to_str().unwrap();
    let (stdout, stderr) = session_socket(&[("XDG_RUNTIME_DIR", runtime)]);
    assert_eq!(
        (stdout.as_str(), stderr.as_str()),
        (
            SocketDir::in_runtime_dir(runtime_dir.path())
                .agent()
                .to_str()
                .unwrap(),
            ""
        )
    );
}

#[test]
fn a_runtime_dir_other_users_can_use_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let runtime_dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime_dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let runtime = runtime_dir.path().to_str().unwrap();
    let (stdout, _) = session_socket(&[("XDG_RUNTIME_DIR", runtime)]);
    assert_eq!(stdout, "");
}

/// A shell `sshure shell-init --wrap` cannot read (a process gone, here)
/// still gets the line setting `SSH_AUTH_SOCK`.
#[test]
fn shell_init_that_cannot_read_the_shell_still_sets_the_socket() {
    use std::os::unix::fs::PermissionsExt;
    let runtime_dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut gone = Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sshure"))
        .args(["shell-init", "bash", "--wrap", &gone.id().to_string()])
        .env_clear()
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "export SSH_AUTH_SOCK='{}'\n",
            SocketDir::in_runtime_dir(runtime_dir.path())
                .agent()
                .display()
        )
    );
    // Standard error is not a terminal here, as under cron: nothing is
    // said.
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}
