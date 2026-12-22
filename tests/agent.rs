//! `sshure agent` in front of a real `ssh-agent`, with a throwaway key,
//! signing with `ssh-keygen -Y sign` from inside `sshure wrap` (run under a
//! test pty, read back through libghostty-vt), through a desktop askpass,
//! and through a made-up wrapper that registers a terminal.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread;

mod common;
use common::agents::*;
use common::{DEADLINE, Screen, agent_exchange, runtime_dir_path, wait_for};
use sshure::agent_protocol::{
    self, SSH_AGENT_FAILURE, SSH_AGENT_SUCCESS, SSH_AGENTC_EXTENSION,
    SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES, SSH2_AGENT_IDENTITIES_ANSWER, SSH2_AGENT_SIGN_RESPONSE,
    SSH2_AGENTC_REMOVE_ALL_IDENTITIES, SSH2_AGENTC_REQUEST_IDENTITIES, ssh_string,
};
use sshure::socket_dir::SocketDir;
use sshure::terminal_protocol;

#[test]
fn inside_a_wrapper_the_prompt_shows_the_key_and_the_chain_and_takes_the_answer() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    for file in ["allowed.txt", "refused.txt"] {
        std::fs::write(agents.path(file), "made-up data\n").unwrap();
    }
    let wrapped = agents.wrap("sh sign.sh allowed.txt refused.txt; echo finished; read line");

    wrapped.wait_for_screen("the first prompt", Screen::prompt_is_up);
    let shown = wrapped.contents();
    assert!(shown.contains(&format!("{COMMENT}  ED25519")), "{shown}");
    assert!(shown.contains(&agents.fingerprint()), "{shown}");
    // The shell the wrapper runs is left out; the script and the signer are
    // shown, outermost first.
    assert!(!shown.contains("sh -c"), "{shown}");
    assert!(
        shown.contains("sh sign.sh allowed.txt refused.txt"),
        "{shown}"
    );
    assert!(
        shown.contains("└─ ssh-keygen -Y sign -U -f key.pub -n file allowed.txt"),
        "{shown}"
    );
    wrapped.type_keys(b"y");
    wait_for(
        "the first signature",
        || agents.path("allowed.txt.sig").exists(),
        || wrapped.contents(),
    );
    assert!(agents.signed("allowed.txt"));

    wrapped.wait_for_screen("the second prompt", |s| {
        s.prompt_is_up() && s.contents().contains("-n file refused.txt")
    });
    wrapped.type_keys(b"n");
    wrapped.wait_for_screen("the refusal", |s| s.contents().contains("refused.txt: "));
    let shown = wrapped.contents();
    assert!(shown.contains("allowed.txt: 0"), "{shown}");
    assert!(!shown.contains("refused.txt: 0"), "{shown}");
    assert!(!agents.signed("refused.txt"));
    let log = agents.log();
    assert!(
        log.contains(&format!(
            "Allow use of SSH key? Key {COMMENT} ED25519 {}: refused at the prompt",
            agents.fingerprint()
        )),
        "{log}"
    );
    finish(wrapped);
}

#[test]
fn a_caller_that_goes_away_takes_its_prompt_down() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    std::fs::write(agents.path("data.txt"), "made-up data\n").unwrap();
    let wrapped = agents.wrap(
        "ssh-keygen -Y sign -U -f key.pub -n file data.txt & echo $! > signer.pid; \
         wait; echo finished; read line",
    );
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    let pid = std::fs::read_to_string(agents.path("signer.pid")).unwrap();
    let killed = Command::new("kill").arg(pid.trim()).status().unwrap();
    assert!(killed.success());
    wrapped.wait_for_screen("the prompt to go", |s| {
        !s.prompt_is_up() && s.contents().contains("finished")
    });
    assert!(!agents.signed("data.txt"));
    finish(wrapped);
}

#[test]
fn without_a_wrapper_the_askpass_decides() {
    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();

    std::fs::write(askpass.path().join("askpass.answer"), "0").unwrap();
    assert!(agents.sign_and_wait("allowed.txt").success());
    assert!(agents.signed("allowed.txt"));
    let read = |suffix: &str| {
        std::fs::read_to_string(askpass.path().join(format!("askpass.{suffix}"))).unwrap()
    };
    assert_eq!(read("hint"), "confirm");
    assert_eq!(
        read("message"),
        format!(
            "Allow use of SSH key?\nKey {COMMENT} ED25519 {}\n\
             Asked by: ssh-keygen -Y sign -U -f key.pub -n file allowed.txt",
            agents.fingerprint()
        )
    );

    std::fs::write(askpass.path().join("askpass.answer"), "1").unwrap();
    assert!(!agents.sign_and_wait("refused.txt").success());
    assert!(!agents.signed("refused.txt"));
    let log = agents.log();
    assert!(
        log.contains("refused in the askpass window (exit status: 1)"),
        "{log}"
    );
}

#[test]
fn a_request_through_a_forwarded_agent_names_the_host_it_came_from() {
    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    std::fs::write(askpass.path().join("askpass.answer"), "1").unwrap();
    // A made-up remote host: its key signs the session id, as the host
    // does in the key exchange; the backend makes that signature here.
    run(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "made-up host", "-f"])
            .arg(agents.path("host_key")),
        "ssh-keygen making the host key",
    );
    agents.ssh_add(&agents.backend_socket(), &["host_key"]);
    let host_key = agents.public_key_blob("host_key.pub");
    let session_id = b"made-up session id";
    let mut backend = std::os::unix::net::UnixStream::connect(agents.backend_socket()).unwrap();
    let signed = agent_exchange(&mut backend, &sign_request(&host_key, session_id));
    assert_eq!(signed[0], SSH2_AGENT_SIGN_RESPONSE);
    // The reply holds the signature as one string, which goes on as it is.
    let signature = &signed[1..];

    // As `ssh -A` binds each agent connection it forwards, then the
    // request the remote program makes.
    let mut client = std::os::unix::net::UnixStream::connect(agents.agent_socket()).unwrap();
    let bind = [
        &[SSH_AGENTC_EXTENSION][..],
        &ssh_string("session-bind@openssh.com"),
        &ssh_string(&host_key),
        &ssh_string(session_id),
        signature,
        &[1],
    ]
    .concat();
    assert_eq!(agent_exchange(&mut client, &bind), [SSH_AGENT_SUCCESS]);
    let sign = sign_request(&agents.public_key_blob("key.pub"), b"made-up data");
    assert_eq!(agent_exchange(&mut client, &sign), [SSH_AGENT_FAILURE]);
    let host_fingerprint = agents.fingerprint_of("host_key.pub");
    let message = std::fs::read_to_string(askpass.path().join("askpass.message")).unwrap();
    assert!(
        message.ends_with(&format!(
            "; a program on the host with key ED25519 {host_fingerprint}"
        )),
        "{message}"
    );
}

#[test]
fn without_a_wrapper_or_ssh_askpass_signing_is_refused() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    assert!(!agents.sign_and_wait("data.txt").success());
    assert!(!agents.signed("data.txt"));
    let log = agents.log();
    assert!(
        log.contains("the client came to the agent's own socket, and SSH_ASKPASS is not set"),
        "{log}"
    );
}

#[test]
fn a_key_the_backend_does_not_hold_is_refused_and_named_in_the_log() {
    let agents = Agents::start(&[], &[]);
    // `ssh-keygen -Y sign` asks only for keys the agent lists, so the
    // request is written by hand: the key, the data and no flags.
    let message = sign_request(&agents.public_key_blob("key.pub"), b"made-up data");
    let mut agent = std::os::unix::net::UnixStream::connect(agents.agent_socket()).unwrap();
    assert_eq!(agent_exchange(&mut agent, &message), [SSH_AGENT_FAILURE]);
    let log = agents.log();
    assert!(
        log.contains(&format!(
            "Allow use of SSH key? Key ED25519 {}: the backend agent does not list this key",
            agents.fingerprint()
        )),
        "{log}"
    );
}

#[test]
fn a_wrapper_that_closes_without_an_answer_refuses_and_holds_up_no_one_else() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    // A made-up wrapper: this test process, the signer's parent.
    let terminal_protocol::RegisteredTerminal {
        channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let (requests, received) = mpsc::channel();
    let (close, closed) = mpsc::channel::<()>();
    thread::spawn(move || {
        let terminal_protocol::FromAgent::Request(mut stream) =
            terminal_protocol::receive_request_stream(&channel).unwrap()
        else {
            panic!("no request arrived");
        };
        let mut request = String::new();
        stream.read_to_string(&mut request).unwrap();
        requests.send(request).unwrap();
        let _ = closed.recv();
    });

    let mut signer = agents
        .sign_through("data.txt", &terminal_socket)
        .spawn()
        .unwrap();
    let request: serde_json::Value =
        serde_json::from_str(&received.recv_timeout(DEADLINE).unwrap()).unwrap();
    assert_eq!(
        request,
        serde_json::json!({
            "action": {
                "sign": {
                    "comment": COMMENT,
                    "name": {
                        "algorithm": "ED25519",
                        "fingerprint": agents.fingerprint(),
                    },
                },
            },
            // The signer is the wrapper's direct child, so it is shown.
            "requested_by": [
                ["ssh-keygen", "-Y", "sign", "-U", "-f", "key.pub", "-n", "file", "data.txt"],
            ],
            // Made on this machine, not through a forwarded agent.
            "forwarded_from": [],
        })
    );

    // Another client is served while the prompt waits.
    let listed = agents.ssh_add(&agents.agent_socket(), &["-l"]);
    assert!(listed.contains(&agents.fingerprint()), "{listed}");

    close.send(()).unwrap();
    assert!(!wait_with_deadline(&mut signer, "the signer").success());
    assert!(!agents.signed("data.txt"));
    let log = agents.log();
    assert!(
        log.contains("the wrapper closed the connection without an answer"),
        "{log}"
    );
}

#[test]
fn a_key_added_with_confirm_through_sshure_is_confirmed_only_by_sshure() {
    // Approves, and records that ssh-agent asked: it would ask only for a
    // key that kept its confirm constraint. DISPLAY lets ssh-agent use it
    // (OpenSSH 10.6p2 `readpass.c` `read_passphrase`).
    let backend_askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(backend_askpass.path());
    let agents = Agents::start(
        &[("SSH_ASKPASS", &script), ("DISPLAY", Path::new(":made-up"))],
        &[],
    );
    std::fs::write(backend_askpass.path().join("askpass.answer"), "0").unwrap();

    agents.ssh_add(&agents.agent_socket(), &["-c", "key"]);
    std::fs::write(agents.path("data.txt"), "made-up data\n").unwrap();
    let wrapped = agents.wrap("sh sign.sh data.txt; echo finished; read line");
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    wrapped.type_keys(b"y");
    wrapped.wait_for_screen("the signature", |s| s.contents().contains("data.txt: 0"));
    assert!(agents.signed("data.txt"));
    assert!(
        !backend_askpass.path().join("askpass.message").exists(),
        "ssh-agent asked too: the confirm constraint was kept"
    );
    finish(wrapped);
}

#[test]
fn certificates_of_every_key_type_are_added_with_confirm_through_sshure() {
    let agents = Agents::start(&[], &[]);
    let keygen = |args: &[&str]| {
        run(
            Command::new("ssh-keygen")
                .args(args)
                .current_dir(agents.dir.path()),
            "ssh-keygen",
        )
    };
    keygen(&["-q", "-t", "ed25519", "-N", "", "-f", "ca"]);
    let key_types = [
        ("rsa", "2048", "ssh-rsa-cert-v01@openssh.com"),
        ("ecdsa", "256", "ecdsa-sha2-nistp256-cert-v01@openssh.com"),
        ("ecdsa", "384", "ecdsa-sha2-nistp384-cert-v01@openssh.com"),
        ("ecdsa", "521", "ecdsa-sha2-nistp521-cert-v01@openssh.com"),
        ("ed25519", "0", "ssh-ed25519-cert-v01@openssh.com"),
        ("mldsa44-ed25519", "0", "ssh-mldsa44-ed25519-cert"),
    ];
    for (key_type, bits, _) in key_types {
        let name = format!("{key_type}{bits}");
        let mut args = vec!["-q", "-t", key_type, "-N", "", "-f", &name];
        if bits != "0" {
            args.extend(["-b", bits]);
        }
        keygen(&args);
        keygen(&[
            "-q",
            "-s",
            "ca",
            "-I",
            "made-up",
            "-n",
            "demo",
            &format!("{name}.pub"),
        ]);
        // ssh-add adds the key and, from `<name>-cert.pub`, its
        // certificate; `-c` makes sshure read every private field to drop
        // the constraint, so a wrong field count refuses the add.
        agents.ssh_add(&agents.agent_socket(), &["-c", &name]);
    }
    let listed = agents.ssh_add(&agents.backend_socket(), &["-L"]);
    for (_, _, certificate) in key_types {
        assert!(listed.contains(certificate), "{certificate}: {listed}");
    }
}

#[test]
fn every_remove_all_is_asked_and_the_protocol_1_one_is_refused() {
    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    let answer = |status: &str| std::fs::write(askpass.path().join("askpass.answer"), status);
    // One connection, messages written by hand.
    const REMOVE_ALL: u8 = SSH2_AGENTC_REMOVE_ALL_IDENTITIES;
    let mut agent = std::os::unix::net::UnixStream::connect(agents.agent_socket()).unwrap();
    let mut exchange = |message_type: u8| agent_exchange(&mut agent, &[message_type])[0];
    // Allowed at the prompt, but never asked: the backend keeps its key.
    answer("0").unwrap();
    assert_eq!(
        exchange(SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES),
        SSH_AGENT_FAILURE
    );
    let listed = agents.ssh_add(&agents.backend_socket(), &["-l"]);
    assert!(listed.contains(&agents.fingerprint()), "{listed}");
    answer("1").unwrap();
    assert_eq!(
        exchange(REMOVE_ALL),
        SSH_AGENT_FAILURE,
        "asked, and refused"
    );
    answer("0").unwrap();
    assert_eq!(
        exchange(REMOVE_ALL),
        SSH_AGENT_SUCCESS,
        "asked, and allowed"
    );
    answer("1").unwrap();
    assert_eq!(
        exchange(REMOVE_ALL),
        SSH_AGENT_FAILURE,
        "asked again right after, and refused"
    );
}

#[test]
fn a_caller_that_goes_away_takes_the_askpass_window_down() {
    let askpass = tempfile::tempdir().unwrap();
    let script = askpass.path().join("askpass");
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    // Askpasses that record their pid and never answer, as a window left
    // open on the desktop: one with its output open, one that has closed
    // it (its exit status is still to come).
    for closing_output in ["", "exec >&-\n"] {
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s' \"$$\" > \"$0.pid\"\n{closing_output}exec sleep infinity\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pid_file = askpass.path().join("askpass.pid");
        let _ = std::fs::remove_file(&pid_file);

        // Remove every key, then the caller goes away while the window is
        // up.
        let mut caller = std::os::unix::net::UnixStream::connect(agents.agent_socket()).unwrap();
        agent_protocol::write(&mut caller, &[SSH2_AGENTC_REMOVE_ALL_IDENTITIES]).unwrap();
        let pid = || std::fs::read_to_string(&pid_file).unwrap_or_default();
        wait_for("the askpass window", || !pid().is_empty(), || agents.log());
        let window = Path::new("/proc").join(pid());
        drop(caller);

        wait_for(
            &format!("the askpass window ({closing_output:?}) to be killed and reaped"),
            || !window.exists(),
            || agents.log(),
        );
    }
    // The backend, asked directly, still lists the key.
    let mut backend = std::os::unix::net::UnixStream::connect(agents.backend_socket()).unwrap();
    let answer = agent_exchange(&mut backend, &[SSH2_AGENTC_REQUEST_IDENTITIES]);
    assert_eq!(
        agent_protocol::identities(&answer).map(|keys| keys.len()),
        Ok(1),
        "the key is kept"
    );
}

#[test]
fn a_closed_terminals_socket_leads_to_the_askpass() {
    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    std::fs::write(askpass.path().join("askpass.answer"), "0").unwrap();
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    let terminal_protocol::RegisteredTerminal {
        channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    // A client of the terminal, served while the wrapper was there.
    let mut client = UnixStream::connect(&terminal_socket).unwrap();
    let listed = agent_exchange(&mut client, &[SSH2_AGENTC_REQUEST_IDENTITIES]);
    assert_eq!(listed[0], SSH2_AGENT_IDENTITIES_ANSWER);
    drop(channel);
    let is_link = || {
        std::fs::symlink_metadata(&terminal_socket).is_ok_and(|meta| meta.file_type().is_symlink())
    };
    wait_for("the terminal's socket to become a link", is_link, || {
        agents.log()
    });
    assert_eq!(
        std::fs::read_link(&terminal_socket).unwrap(),
        agents.agent_socket()
    );
    // The client still connected is asked in the askpass window.
    let sign = sign_request(&agents.public_key_blob("key.pub"), b"made-up data");
    assert_eq!(
        agent_exchange(&mut client, &sign)[0],
        SSH2_AGENT_SIGN_RESPONSE
    );
    let message = std::fs::read_to_string(askpass.path().join("askpass.message")).unwrap();
    assert!(message.starts_with("Allow use of SSH key?"), "{message}");
    std::fs::remove_file(askpass.path().join("askpass.message")).unwrap();
    // A program that still has the path is asked in the askpass window.
    let mut signer = agents
        .sign_through("later.txt", &terminal_socket)
        .spawn()
        .unwrap();
    assert!(wait_with_deadline(&mut signer, "the signer").success());
    assert!(agents.signed("later.txt"));
    let message = std::fs::read_to_string(askpass.path().join("askpass.message")).unwrap();
    assert!(message.starts_with("Allow use of SSH key?"), "{message}");
}

/// A client that connects as the terminal's channel closes, both seen in
/// one wake-up of the agent, is still served, and asked in the askpass
/// window. The agent is stopped while both happen, so they are.
#[test]
fn a_client_connecting_as_its_terminal_closes_leads_to_the_askpass() {
    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    std::fs::write(askpass.path().join("askpass.answer"), "0").unwrap();
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    let terminal_protocol::RegisteredTerminal {
        channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let signal = |name: &str| {
        let sent = Command::new("kill")
            .args([name, &agents.sshure.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    };
    signal("-STOP");
    let mut client = UnixStream::connect(&terminal_socket).unwrap();
    drop(channel);
    signal("-CONT");
    let sign = sign_request(&agents.public_key_blob("key.pub"), b"made-up data");
    assert_eq!(
        agent_exchange(&mut client, &sign)[0],
        SSH2_AGENT_SIGN_RESPONSE,
        "{}",
        agents.log()
    );
    let message = std::fs::read_to_string(askpass.path().join("askpass.message")).unwrap();
    assert!(message.starts_with("Allow use of SSH key?"), "{message}");
}

/// The agent sends a request as it read it, and the wrapper makes it shown
/// text once: a newline in an argument reads `\n`, a backslash `\\`.
#[test]
fn a_terminal_gets_each_argument_escaped_once() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    // A made-up wrapper: this test process. It allows the request and
    // passes on who asked, as the wrapper reads it.
    let terminal_protocol::RegisteredTerminal {
        channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let (requests, received) = mpsc::channel();
    thread::spawn(move || {
        if let Ok(terminal_protocol::FromAgent::Request(mut stream)) =
            terminal_protocol::receive_request_stream(&channel)
        {
            let request = terminal_protocol::read_request(&mut stream).unwrap();
            terminal_protocol::answer(&mut stream, &terminal_protocol::Verdict::Allow);
            let _ = requests.send(request.requested_by.clone());
        }
    });

    let file = "line one\nline \\two.txt";
    let mut signer = agents.sign_through(file, &terminal_socket).spawn().unwrap();
    assert!(wait_with_deadline(&mut signer, "the signer").success());
    let asked_by = received.recv_timeout(DEADLINE).unwrap();
    assert_eq!(asked_by[0].last().unwrap(), r"line one\nline \\two.txt");
}

#[test]
fn a_terminal_asks_only_the_callers_its_wrapper_started() {
    use std::os::unix::process::CommandExt;

    let askpass = tempfile::tempdir().unwrap();
    let script = write_askpass(askpass.path());
    std::fs::write(askpass.path().join("askpass.answer"), "0").unwrap();
    let agents = Agents::start(&[], &[("SSH_ASKPASS", &script)]);
    agents.add_key_to_backend();
    // A made-up wrapper: this test process. It allows every request and
    // passes on who asked.
    let terminal_protocol::RegisteredTerminal {
        channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let (requests, received) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(terminal_protocol::FromAgent::Request(mut stream)) =
            terminal_protocol::receive_request_stream(&channel)
        {
            let request = terminal_protocol::read_request(&mut stream).unwrap();
            terminal_protocol::answer(&mut stream, &terminal_protocol::Verdict::Allow);
            if requests.send(request.requested_by.clone()).is_err() {
                return;
            }
        }
    });

    // A child in a session of its own, as Claude Code runs its commands:
    // still the wrapper's, so the terminal asks.
    let mut own_session = agents.sign_through("own-session.txt", &terminal_socket);
    // SAFETY: setsid is async-signal-safe (signal-safety(7), man-pages
    // 6.20), as code between fork and exec must be.
    unsafe {
        own_session.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    let mut own_session = own_session.spawn().unwrap();
    assert!(wait_with_deadline(&mut own_session, "the signer in its own session").success());
    let asked_by = received.recv_timeout(DEADLINE).unwrap();
    assert_eq!(asked_by[0][..3], ["ssh-keygen", "-Y", "sign"]);
    assert!(!askpass.path().join("askpass.message").exists());

    // A signer whose parent exits first, so it is no longer the wrapper's
    // (as `code .` or a daemon leaves the shell): the askpass asks.
    std::fs::write(agents.path("detached.txt"), "made-up data\n").unwrap();
    std::fs::write(
        agents.path("detached.sh"),
        "parent=$1\n\
         while read -r stat < /proc/$$/stat && set -- $stat && [ \"$4\" = \"$parent\" ]; do\n\
           sleep 0.01\n\
         done\n\
         exec ssh-keygen -Y sign -U -f key.pub -n file detached.txt 2>/dev/null\n",
    )
    .unwrap();
    let started = Command::new("sh")
        .args(["-c", "sh detached.sh $$ &"])
        .current_dir(agents.path("."))
        .env("SSH_AUTH_SOCK", &terminal_socket)
        .status()
        .unwrap();
    assert!(started.success());
    wait_for(
        "the detached signer's signature",
        || agents.signed("detached.txt"),
        || agents.log(),
    );
    let message = std::fs::read_to_string(askpass.path().join("askpass.message")).unwrap();
    assert!(
        message.ends_with("Asked by: ssh-keygen -Y sign -U -f key.pub -n file detached.txt"),
        "{message}"
    );
    assert!(received.try_recv().is_err(), "the terminal was asked too");
}

#[test]
fn a_terminal_registers_while_the_backend_is_down() {
    let mut agents = Agents::start(&[], &[]);
    agents.ssh_agent.kill().unwrap();
    agents.ssh_agent.wait().unwrap();
    let terminal_protocol::RegisteredTerminal {
        channel: _channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    assert!(terminal_socket.exists());
}

#[test]
fn a_terminal_registers_only_through_the_agents_own_socket() {
    let agents = Agents::start(&[], &[]);
    let terminal_protocol::RegisteredTerminal {
        channel: _channel,
        socket: terminal_socket,
        ..
    } = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let through_terminal = terminal_protocol::register_terminal(
        &terminal_socket,
        &terminal_protocol::Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    );
    assert!(through_terminal.is_err(), "{}", agents.log());
}

#[test]
fn a_second_agent_does_not_start_and_a_left_over_socket_is_replaced() {
    let agents = Agents::start(&[], &[]);
    let backend = agents.backend_socket();
    let second_dir = agents.path("second");
    std::fs::create_dir(&second_dir).unwrap();
    std::os::unix::fs::symlink(agents.runtime_dir(), runtime_dir_path(&second_dir)).unwrap();
    let mut second = start_sshure(
        &second_dir,
        &["--backend-socket".as_ref(), backend.as_os_str()],
        &[],
    );
    assert_eq!(read_line(&mut second), "");
    assert!(!wait_with_deadline(&mut second, "the second agent").success());
    let log = log(&second_dir);
    assert!(log.contains("in use by another process"), "{log}");

    // Killed, the first leaves its socket behind, and its terminals'
    // sockets (made-up ones here); a new agent replaces the first and
    // removes the others and a link left in the making, keeping a link
    // left in place of one.
    let mut agents = agents;
    agents.sshure.kill().unwrap();
    agents.sshure.wait().unwrap();
    assert!(agents.agent_socket().exists());
    let socket_dir = SocketDir::in_runtime_dir(&agents.runtime_dir());
    let dead_terminal = socket_dir.terminal(4242, 0);
    drop(std::os::unix::net::UnixListener::bind(&dead_terminal).unwrap());
    let closed_terminal = socket_dir.terminal(4242, 1);
    std::os::unix::fs::symlink(agents.agent_socket(), &closed_terminal).unwrap();
    let link_in_making = sshure::socket_dir::link_in_making(&socket_dir.terminal(4242, 2));
    std::os::unix::fs::symlink(agents.agent_socket(), &link_in_making).unwrap();
    let mut third = start_sshure(
        agents.dir.path(),
        &["--backend-socket".as_ref(), backend.as_os_str()],
        &[],
    );
    assert!(read_line(&mut third).starts_with("SSH_AUTH_SOCK="));
    assert!(!dead_terminal.exists());
    assert!(std::fs::symlink_metadata(&link_in_making).is_err());
    assert!(std::fs::symlink_metadata(&closed_terminal).is_ok());
    third.kill().unwrap();
    third.wait().unwrap();
}

#[test]
fn an_agent_out_of_file_descriptors_refuses_clients_and_goes_on() {
    use rustix::process::{Pid, Resource, prlimit};
    let agents = Agents::start(&[], &[]);
    let pid = Pid::from_raw(agents.sshure.id().try_into().unwrap()).unwrap();
    // A new descriptor takes the lowest free number, and the limit bounds
    // that number (getrlimit(2), man-pages 6.20, RLIMIT_NOFILE). The agent
    // opens nothing until a client connects, so a limit of its lowest free
    // number leaves it none for one.
    let open: std::collections::HashSet<u64> =
        std::fs::read_dir(format!("/proc/{}/fd", agents.sshure.id()))
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_str()
                    .unwrap()
                    .parse()
                    .unwrap()
            })
            .collect();
    // One of the first `open.len() + 1` numbers is free.
    let lowest_free = (0..=u64::try_from(open.len()).unwrap())
        .find(|n| !open.contains(n))
        .unwrap();
    // The hard limit stays: the agent inherited this process's.
    let hard = rustix::process::getrlimit(Resource::Nofile).maximum;
    let open = rustix::process::Rlimit {
        current: Some(lowest_free),
        maximum: hard,
    };
    let before = prlimit(Some(pid), Resource::Nofile, open).unwrap();
    let mut refused = UnixStream::connect(agents.agent_socket()).unwrap();
    refused.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut reply = Vec::new();
    refused.read_to_end(&mut reply).unwrap();
    assert_eq!(reply, Vec::<u8>::new());
    assert!(
        agents.log().contains("out of file descriptors"),
        "{}",
        agents.log()
    );
    prlimit(Some(pid), Resource::Nofile, before).unwrap();
    // The agent goes on and serves again.
    let lists_keys = || {
        UnixStream::connect(agents.agent_socket())
            .and_then(|mut client| {
                agent_protocol::exchange(&mut client, &[SSH2_AGENTC_REQUEST_IDENTITIES])
            })
            .is_ok_and(|listed| listed[0] == SSH2_AGENT_IDENTITIES_ANSWER)
    };
    assert!(lists_keys(), "{}", agents.log());
}

#[test]
fn the_agent_starts_its_backend_and_ends_with_it() {
    let dir = dir_with_key();
    // A csh user's SHELL, which would change ssh-agent's first line.
    let mut sshure = start_sshure(dir.path(), &[], &[("SHELL", Path::new("/made-up/tcsh"))]);
    assert!(read_line(&mut sshure).starts_with("SSH_AUTH_SOCK="));
    let runtime_dir = runtime_dir_path(dir.path());
    let socket = SocketDir::in_runtime_dir(&runtime_dir).agent();
    ssh_add(dir.path(), &socket, &["key"]);
    assert!(ssh_add(dir.path(), &socket, &["-l"]).contains(COMMENT));

    // Stopping the agent stops the backend, and both remove their sockets.
    let backend_socket = SocketDir::in_runtime_dir(&runtime_dir).backend();
    let backend = only_child(sshure.id());
    Command::new("kill")
        .arg(sshure.id().to_string())
        .status()
        .unwrap();
    // A stop, not a failure, though the backend ends as the agent does.
    assert!(wait_with_deadline(&mut sshure, "the agent to stop").success());
    wait_for(
        "the backend to stop",
        || !Path::new("/proc").join(backend.to_string()).exists(),
        String::new,
    );
    assert!(!socket.exists() && !backend_socket.exists());

    // A backend that ends takes the agent with it.
    let mut sshure = start_sshure(dir.path(), &[], &[]);
    assert!(read_line(&mut sshure).starts_with("SSH_AUTH_SOCK="));
    let backend = only_child(sshure.id());
    Command::new("kill")
        .arg(backend.to_string())
        .status()
        .unwrap();
    assert!(!wait_with_deadline(&mut sshure, "the agent to end").success());
    assert!(!socket.exists());
    let log = log(dir.path());
    assert!(log.contains("the backend agent ended"), "{log}");
}

/// A backend that fails to start is stopped, whatever made it fail: here
/// a first line that is not UTF-8. It ignores SIGTERM, as the
/// parent-death signal does not reach a set-group-ID `ssh-agent`.
#[test]
fn a_backend_that_does_not_start_is_stopped() {
    let dir = dir_with_key();
    let script = dir.path().join("made-up-agent");
    let pid_file = dir.path().join("made-up-agent.pid");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ntrap '' TERM\necho $$ > '{}'\nprintf '\\377\\n'\nexec sleep 1000\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut sshure = start_sshure(dir.path(), &["--backend".as_ref(), script.as_os_str()], &[]);
    assert!(!wait_with_deadline(&mut sshure, "the agent to give up").success());
    let pid =
        std::fs::read_to_string(&pid_file).unwrap_or_else(|e| panic!("{e}: {}", log(dir.path())));
    let left_running = Path::new("/proc").join(pid.trim()).exists();
    if left_running {
        Command::new("kill")
            .args(["-KILL", pid.trim()])
            .status()
            .unwrap();
    }
    let log = log(dir.path());
    assert!(!left_running && log.contains("did not start"), "{log}");
}

/// The one child process of `pid`, from each process's parent in
/// `/proc/<pid>/stat` (the fourth field, counted after the command name's
/// closing parenthesis; proc_pid_stat(5), man-pages 6.20).
fn only_child(pid: u32) -> u32 {
    let children: Vec<u32> = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|child: &u32| {
            std::fs::read_to_string(format!("/proc/{child}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
                    == Some(pid)
            })
        })
        .collect();
    assert_eq!(children.len(), 1, "children of {pid}: {children:?}");
    children[0]
}

#[test]
fn removing_every_key_is_asked_once_and_refusing_keeps_them() {
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    let wrapped = agents.wrap(
        "ssh-add -D; echo first $?; ssh-add -l >/dev/null; echo kept $?; read line; \
         ssh-add -D; echo second $?; ssh-add -l; echo finished; read line",
    );
    let asked_to_remove = |s: &Screen| {
        s.prompt_is_up()
            && s.contents()
                .contains("Remove every SSH key from the agent?")
    };

    wrapped.wait_for_screen("the first prompt", asked_to_remove);
    assert!(wrapped.contents().contains("Asked by  ssh-add -D"));
    wrapped.type_keys(b"n");
    // `ssh-add -D` also sends the protocol 1 remove-all, which is refused
    // unasked, so there is one prompt each time. The shell waits for a
    // line before asking again, so the first prompt is gone for good.
    wrapped.wait_for_screen("the refusal", |s| {
        !s.prompt_is_up() && s.contents().contains("first 1\nkept 0")
    });
    let refused = "Remove every SSH key from the agent?: refused at the prompt";
    assert!(agents.log().contains(refused));
    assert!(
        agents
            .log()
            .contains("the SSH protocol 1 request to remove every key is not served")
    );

    wrapped.type_keys(b"\r");
    wrapped.wait_for_screen("the second prompt", asked_to_remove);
    wrapped.type_keys(b"y");
    wrapped.wait_for_screen("the keys removed", |s| {
        s.contents().contains("The agent has no identities.")
    });
    assert!(wrapped.contents().contains("second 0"));
    finish(wrapped);
}

/// An agent that stops and starts again (a restart, an upgrade) serves an
/// open terminal at the socket its program already has, and the terminal
/// asks about its programs again.
#[test]
fn a_terminal_keeps_its_socket_when_the_agent_starts_again() {
    use std::os::unix::fs::FileTypeExt;
    let mut agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    std::fs::write(agents.path("after.txt"), "made-up data\n").unwrap();
    let wrapped = agents.wrap(
        "echo \"socket=$SSH_AUTH_SOCK|\"; read line; sh sign.sh after.txt; echo finished; read line",
    );
    wrapped.wait_for_screen("the program to start", |s| s.contents().contains('|'));
    let contents = wrapped.contents().replace('\n', "");
    let socket = contents
        .split_once("socket=")
        .and_then(|(_, rest)| rest.split_once('|'))
        .map_or_else(
            || panic!("{contents}"),
            |(socket, _)| std::path::PathBuf::from(socket),
        );

    // Stopped as a service manager stops it: it removes its sockets.
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(agents.sshure.id().try_into().unwrap()).unwrap(),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    assert!(wait_with_deadline(&mut agents.sshure, "the agent").success());
    assert!(
        std::fs::symlink_metadata(&socket).is_err(),
        "{}",
        agents.log()
    );

    let backend = agents.backend_socket();
    agents.sshure = start_sshure(
        agents.dir.path(),
        &["--backend-socket".as_ref(), backend.as_os_str()],
        &[],
    );
    assert!(read_line(&mut agents.sshure).starts_with("SSH_AUTH_SOCK="));
    let is_socket =
        || std::fs::symlink_metadata(&socket).is_ok_and(|meta| meta.file_type().is_socket());
    wait_for(
        "the terminal's socket to be served again",
        is_socket,
        || agents.log(),
    );
    wrapped.type_keys(b"\r");
    wrapped.wait_for_screen("the prompt through the new agent", Screen::prompt_is_up);
    wrapped.type_keys(b"y");
    wait_for(
        "the signature",
        || agents.path("after.txt.sig").exists(),
        || wrapped.contents(),
    );
    assert!(agents.signed("after.txt"));
    finish(wrapped);
}

/// A wrapper may have back only a terminal's socket in the agent's own
/// directory that no one listens on.
#[test]
fn a_terminal_gets_back_only_a_free_terminal_socket_of_the_agents_directory() {
    use terminal_protocol::Registration;
    let agents = Agents::start(&[], &[]);
    // Each registration keeps its socket while it is held.
    let in_use = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &Registration::NewSocket,
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    let socket_dir = SocketDir::in_runtime_dir(&agents.runtime_dir());
    let free = socket_dir.terminal(4242, 7);
    let again = terminal_protocol::register_terminal(
        &agents.agent_socket(),
        &Registration::SameSocket(free.clone()),
        Some(terminal_protocol::REGISTRATION_TIMEOUT),
    )
    .unwrap();
    assert_eq!(again.socket, free);
    let elsewhere = agents.path("terminal-4242-8.sock");
    for asked in [in_use.socket, agents.agent_socket(), elsewhere.clone()] {
        let refused = terminal_protocol::register_terminal(
            &agents.agent_socket(),
            &Registration::SameSocket(asked.clone()),
            Some(terminal_protocol::REGISTRATION_TIMEOUT),
        );
        assert!(refused.is_err(), "{asked:?}");
    }
    assert!(!elsewhere.exists());
    let log = agents.log();
    assert!(log.contains("in use by another process"), "{log}");
    assert!(log.contains("which is not a terminal's socket"), "{log}");
}
