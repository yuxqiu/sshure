//! The desktop confirmation window, for every client no terminal asks
//! (`NoTerminal`): run `$SSH_ASKPASS` as OpenSSH's `ssh-agent` does for a
//! key added with `-c`.

use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, ExitStatus, Stdio};

use super::Outcome;
use crate::poll::{self, Awaited};
use crate::shown_text::{Kept, cut};
use crate::terminal_protocol::{CHAIN_LABEL, ShownRequest, Verdict};

/// Why a request is asked through the askpass rather than in a terminal;
/// displayed, the start of the reason it is refused without one.
#[derive(Debug)]
pub enum NoTerminal {
    /// The client came to the agent's own socket.
    AgentSocket,
    /// The client came to a terminal's socket, but that terminal's wrapper
    /// did not start it (`caller::started_by`).
    NotStartedByWrapper,
    /// The terminal's wrapper could not take the request: it is ending or
    /// gone, or no stream could be made for it.
    WrapperNotTaking(std::io::Error),
}

impl std::fmt::Display for NoTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AgentSocket => f.write_str("the client came to the agent's own socket"),
            Self::NotStartedByWrapper => {
                f.write_str("the client was not started by the terminal whose socket it used")
            }
            Self::WrapperNotTaking(e) => {
                write!(f, "the terminal's wrapper could not take the request ({e})")
            }
        }
    }
}

/// Asks through `askpass` (the value of `SSH_ASKPASS`, if set), and waits,
/// with no time limit, for its answer or for `caller` to hang up. A caller
/// that hangs up first takes the window down: the askpass is killed, so a
/// window left on the screen cannot answer for a request no one waits on.
/// An error is the reason the request is refused unanswered.
pub fn ask(
    askpass: Option<&OsStr>,
    no_terminal: &NoTerminal,
    request: &ShownRequest,
    caller: &UnixStream,
) -> Result<Outcome, String> {
    let askpass = askpass.ok_or_else(|| format!("{no_terminal}, and SSH_ASKPASS is not set"))?;
    let shown_name = askpass.to_string_lossy();
    let mut child = command(askpass, &message(request))
        .spawn()
        .map_err(|e| format!("running {shown_name}: {e}"))?;
    let read = read_answer(&mut child, caller);
    if !matches!(read, Ok(AskpassEnd::Answer(_))) {
        // Killing one that has exited already fails harmlessly; the wait
        // below reaps it either way.
        let _ = child.kill();
    }
    let status = child.wait();
    match read.map_err(|e| format!("reading the answer of {shown_name}: {e}"))? {
        AskpassEnd::CallerGone => Ok(Outcome::CallerGone),
        AskpassEnd::Answer(output) => {
            let status = status.map_err(|e| format!("waiting for {shown_name}: {e}"))?;
            Ok(Outcome::Answered(verdict(status, &output)))
        }
    }
}

/// What reading the askpass's output came to.
enum AskpassEnd {
    /// All it wrote, up to its closing its output.
    Answer(Vec<u8>),
    CallerGone,
}

/// Reads `child`'s output to its end and waits for it to exit, since its
/// exit status is part of the answer, unless `caller` hangs up first.
fn read_answer(child: &mut Child, caller: &UnixStream) -> std::io::Result<AskpassEnd> {
    let stdout = child
        .stdout
        .as_mut()
        .expect("the askpass command pipes its output");
    let mut output = Vec::new();
    // Any size reads the same bytes; the output is a line or none.
    let mut chunk = [0; 4096];
    loop {
        if poll::await_answer(&*stdout, caller)? == Awaited::CallerGone {
            return Ok(AskpassEnd::CallerGone);
        }
        // Readable or closed: either way a read does not block.
        match stdout.read(&mut chunk)? {
            0 => break,
            n => output.extend_from_slice(&chunk[..n]),
        }
    }
    // An askpass may close its output and keep its window up. A pidfd
    // becomes readable when the process exits, and refers to its zombie
    // if it has exited already; the child is not reaped before `ask`
    // waits for it (pidfd_open(2), man-pages 6.20).
    let pid = rustix::process::Pid::from_child(child);
    let exited = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())?;
    Ok(match poll::await_answer(&exited, caller)? {
        Awaited::Answer => AskpassEnd::Answer(output),
        Awaited::CallerGone => AskpassEnd::CallerGone,
    })
}

/// The most bytes one argument of `execve` may have, its terminating null
/// included: `MAX_ARG_STRLEN`, 32 pages (Linux 7.3
/// `include/uapi/linux/binfmts.h`), with the smallest page size, 4 KiB.
const MAX_ARGUMENT_BYTES: usize = 32 * 4096;

/// The question and the key or reader it is about, as the prompt words them
/// ([`Action::question`](crate::terminal_protocol::Action::question),
/// [`Action::subject`](crate::terminal_protocol::Action::subject)), then the command lines of the
/// processes that asked. The request's fields are shown text
/// ([`ShownRequest`]), so none can add a line. A message too long to be one argument is cut in the middle,
/// keeping the question and the last command line.
///
/// The first line is the question alone, which holds no `<` or `&`: a Qt
/// askpass (`ksshaskpass` shows it in a `KMessageBox`, whose `QLabel`
/// guesses the format) then takes the whole message as plain text, as
/// `Qt::mightBeRichText` looks for a tag only up to the first line break
/// (qtbase `src/gui/text/qtextdocument.cpp`). Markup in a command line or
/// a key comment is shown as typed.
fn message(request: &ShownRequest) -> String {
    let requested_by: Vec<String> = request
        .callers()
        .iter()
        .map(|caller| caller.text().to_owned())
        .collect();
    let action = &request.action;
    let about = action
        .subject()
        .map(|subject| format!("\n{}", subject.one_line()))
        .unwrap_or_default();
    let message = format!(
        "{}{about}\n{CHAIN_LABEL}: {}",
        action.question(),
        requested_by.join("; ")
    );
    cut(
        &message,
        MAX_ARGUMENT_BYTES - 1,
        char::len_utf8,
        Kept::StartAndEnd,
    )
}

/// As OpenSSH 10.6p2 `readpass.c` `ssh_askpass` runs it: the message as the
/// only argument, `SSH_ASKPASS_PROMPT=confirm` (set by `read_passphrase` for
/// `RP_ASK_PERMISSION`), the answer read from its standard output. The
/// program is found on `PATH`, as `execlp` does.
fn command(askpass: &OsStr, message: &str) -> Command {
    let mut command = Command::new(askpass);
    command
        .arg(message)
        .env("SSH_ASKPASS_PROMPT", "confirm")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Its complaints belong in the agent's log.
        .stderr(Stdio::inherit());
    command
}

/// Yes or no from how the askpass ended, as OpenSSH 10.6p2 decides it: an
/// exit other than a normal exit with status 0 is no (`readpass.c`
/// `ssh_askpass` returns NULL); otherwise the first line of its output,
/// up to `\r` or `\n`, must be empty or `yes` in any case (`readpass.c`
/// `ask_permission`).
fn verdict(status: ExitStatus, output: &[u8]) -> Verdict {
    if !status.success() {
        return Verdict::Refuse(format!("refused in the askpass window ({status})"));
    }
    let answer = output
        .split(|&byte| byte == b'\r' || byte == b'\n')
        .next()
        .unwrap_or_default();
    if answer.is_empty() || answer.eq_ignore_ascii_case(b"yes") {
        Verdict::Allow
    } else {
        Verdict::Refuse(format!(
            "the askpass answered {:?}",
            String::from_utf8_lossy(answer)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_protocol::tests::made_up_request;
    use crate::terminal_protocol::{Action, KeyIdentity};
    use std::os::unix::process::ExitStatusExt;

    /// A wait status for a normal exit with `code` (wait(2): the code is in
    /// the second byte).
    fn exited(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn an_empty_or_yes_answer_with_status_0_allows() {
        for output in [&b""[..], b"\n", b"yes", b"YES\n", b"Yes\r\nmore", b"\nno"] {
            assert_eq!(verdict(exited(0), output), Verdict::Allow, "{output:?}");
        }
    }

    #[test]
    fn any_other_answer_refuses() {
        assert_eq!(
            verdict(exited(0), b"no\n"),
            Verdict::Refuse("the askpass answered \"no\"".to_owned())
        );
        assert!(matches!(
            verdict(exited(0), b"yes please"),
            Verdict::Refuse(_)
        ));
    }

    #[test]
    fn a_failed_askpass_refuses_whatever_it_printed() {
        assert!(matches!(verdict(exited(1), b""), Verdict::Refuse(_)));
        // Killed by SIGTERM.
        assert!(matches!(
            verdict(ExitStatus::from_raw(15), b"yes"),
            Verdict::Refuse(_)
        ));
    }

    /// A made-up request from `caller` for a key with `comment`.
    fn request(comment: &str, caller: &[&str]) -> ShownRequest {
        made_up_request(
            comment,
            vec![caller.iter().map(|arg| arg.to_string()).collect()],
        )
        .shown()
    }

    #[test]
    fn the_message_starts_with_a_line_a_qt_askpass_takes_as_plain_text() {
        let request = request("<b>demo</b>", &["<font size=1>ssh", "&lt;host&gt;"]);
        assert_eq!(
            message(&request).lines().next(),
            Some(request.action.question())
        );
        let key = || crate::terminal_protocol::tests::made_up_key("demo@laptop");
        let actions: [Action<KeyIdentity>; 5] = [
            Action::Sign(key()),
            Action::Remove(key()),
            Action::RemoveAll,
            Action::RemoveSmartcard {
                provider: String::new(),
            },
            Action::Lock,
        ];
        for question in actions.iter().map(Action::question) {
            assert!(!question.contains(['<', '&', '\n']), "{question}");
        }
    }

    #[test]
    fn no_field_of_a_shown_request_can_add_a_line_to_the_message() {
        let request = request(
            "demo@laptop\nKey fingerprint SHA256:made-up.\u{2028}",
            &["ssh\u{2029}Asked by: git"],
        );
        let message = message(&request);
        let lines = message.split(['\n', '\u{2028}', '\u{2029}']).count();
        assert_eq!(lines, 3, "{message}");
    }

    #[test]
    fn a_caller_without_a_command_line_is_named_as_in_the_prompt() {
        let asked_by = |requested_by: Vec<Vec<String>>| {
            let message = message(&made_up_request("demo@laptop", requested_by).shown());
            message.lines().last().unwrap().to_owned()
        };
        assert_eq!(asked_by(vec![]), "Asked by: (no process named)");
        assert_eq!(
            asked_by(vec![vec![], vec!["ssh".to_owned()]]),
            "Asked by: (no command line); ssh"
        );
    }

    #[test]
    fn the_askpass_gets_the_message_and_the_confirm_hint() {
        let request = request(
            "demo@laptop",
            &["ssh", "git@example.org", "git-upload-pack 'demo.git'"],
        );
        let message = message(&request);
        assert_eq!(
            message,
            "Allow use of SSH key?\nKey demo@laptop ED25519 SHA256:3f9aQm1x0pVd2Lr8u7Kc41eZbN6yTqWj5sHgFo0c41e\n\
             Asked by: ssh git@example.org \"git-upload-pack 'demo.git'\""
        );
        let command = command(OsStr::new("made-up-askpass"), &message);
        assert_eq!(command.get_program(), "made-up-askpass");
        assert_eq!(command.get_args().collect::<Vec<_>>(), [message.as_str()]);
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            [(
                OsStr::new("SSH_ASKPASS_PROMPT"),
                Some(OsStr::new("confirm"))
            )]
        );
    }

    #[test]
    fn a_caller_with_a_huge_command_line_still_reaches_the_askpass() {
        let script = "x".repeat(200 * 1024);
        let request = request("demo@laptop", &["bash", "-c", &script, "demo.example.org"]);
        assert!(message(&request).ends_with("demo.example.org"));
        // `true` answers nothing with status 0, which allows; an argument
        // over the kernel's limit would fail to start it instead.
        let (caller, _caller_end) = UnixStream::pair().unwrap();
        assert!(matches!(
            ask(
                Some(OsStr::new("true")),
                &NoTerminal::AgentSocket,
                &request,
                &caller
            ),
            Ok(Outcome::Answered(Verdict::Allow))
        ));
    }

    #[test]
    fn a_caller_that_hung_up_gets_no_answer() {
        let (caller, caller_end) = UnixStream::pair().unwrap();
        drop(caller_end);
        // `true` would allow; the hangup is seen first.
        assert!(matches!(
            ask(
                Some(OsStr::new("true")),
                &NoTerminal::AgentSocket,
                &request("demo@laptop", &["ssh"]),
                &caller
            ),
            Ok(Outcome::CallerGone)
        ));
    }

    #[test]
    fn without_ssh_askpass_the_request_is_refused() {
        let (caller, _caller_end) = UnixStream::pair().unwrap();
        assert!(
            ask(
                None,
                &NoTerminal::AgentSocket,
                &request("demo@laptop", &["ssh"]),
                &caller
            )
            .is_err()
        );
    }
}
