//! Where the wrapped program's SSH key requests go: the terminal's own
//! socket, registered with the agent, or, without prompts, where
//! `SessionSocket` says.

use crate::session_socket::{SessionEnv, SessionSocket};
use crate::socket_dir::SocketDir;
use crate::terminal_protocol::{self, REGISTRATION_TIMEOUT, RegisteredTerminal};

/// Where the wrapped program's requests go.
pub(super) enum ProgramAgent {
    /// The terminal's own socket: prompts here.
    Terminal(RegisteredTerminal),
    SessionSocket(SessionSocket),
}

/// Where the wrapped program's requests go. A forwarded agent is kept: its
/// requests are asked about on the machine the person sits at. Otherwise
/// the wrapper registers through the agent's own socket, not an inherited
/// SSH_AUTH_SOCK, which may be the socket of a terminal that is gone (in a
/// tmux server started from one). The channel stays open until the wrapper
/// ends, which tells the agent to replace the terminal's socket with a link
/// to its own. If that
/// fails, the wrapper says why and where the requests go instead. Keeping
/// a forwarded agent is what a person who forwarded one wants, so it is
/// done without a word.
pub(super) fn agent_for_program(socket_dir: &SocketDir) -> ProgramAgent {
    let (agent, notice) = program_agent(SessionEnv::here().session_socket(socket_dir), || {
        terminal_protocol::register_terminal(
            &socket_dir.agent(),
            &terminal_protocol::Registration::NewSocket,
            Some(REGISTRATION_TIMEOUT),
        )
    });
    if let Some(notice) = notice {
        eprintln!("{notice}");
    }
    agent
}

/// The decision `agent_for_program` carries out: where the program's
/// requests go given where they go without prompts (`session_socket`), and
/// the notice to print, if any. `register` registers the terminal with the
/// agent; it is called only when no agent is forwarded.
fn program_agent(
    session_socket: SessionSocket,
    register: impl FnOnce() -> anyhow::Result<RegisteredTerminal>,
) -> (ProgramAgent, Option<String>) {
    if matches!(session_socket, SessionSocket::Forwarded(_)) {
        return (ProgramAgent::SessionSocket(session_socket), None);
    }
    match register() {
        Ok(terminal) => (ProgramAgent::Terminal(terminal), None),
        Err(e) => {
            let notice = super::without_prompts(&e, "no prompts in this terminal", &session_socket);
            (ProgramAgent::SessionSocket(session_socket), Some(notice))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    use super::*;

    fn agent_socket() -> SessionSocket {
        SessionSocket::Agent(PathBuf::from("/run/user/1000/sshure/agent.sock"))
    }

    #[test]
    fn a_forwarded_agent_is_kept_without_registering_or_a_notice() {
        let forwarded = SessionSocket::Forwarded(PathBuf::from("/tmp/ssh-demo/agent.1"));
        let (agent, notice) = program_agent(forwarded, || panic!("registered"));
        assert!(matches!(
            agent,
            ProgramAgent::SessionSocket(SessionSocket::Forwarded(_))
        ));
        assert_eq!(notice, None);
    }

    #[test]
    fn a_registered_terminal_gets_its_own_socket_without_a_notice() {
        let terminal_socket = PathBuf::from("/run/user/1000/sshure/terminal-1-0.sock");
        let (channel, _agent_end) = UnixStream::pair().unwrap();
        let (agent, notice) = program_agent(agent_socket(), || {
            Ok(RegisteredTerminal {
                agent: agent_socket().socket().to_owned(),
                channel,
                socket: terminal_socket.clone(),
            })
        });
        let ProgramAgent::Terminal(terminal) = agent else {
            panic!("not registered");
        };
        assert_eq!(terminal.socket, terminal_socket);
        assert_eq!(notice, None);
    }

    #[test]
    fn a_failed_registration_in_a_wrapped_terminal_keeps_its_socket() {
        let inherited =
            SessionSocket::Inherited(PathBuf::from("/run/user/1000/sshure/terminal-1-0.sock"));
        let (agent, notice) = program_agent(inherited, || Err(anyhow::anyhow!("no agent here")));
        assert!(matches!(
            agent,
            ProgramAgent::SessionSocket(SessionSocket::Inherited(_))
        ));
        assert!(notice.unwrap().ends_with(
            "its SSH key requests keep going to /run/user/1000/sshure/terminal-1-0.sock."
        ));
    }

    #[test]
    fn a_failed_registration_says_why_and_where_requests_go_instead() {
        let (agent, notice) =
            program_agent(agent_socket(), || Err(anyhow::anyhow!("no agent here")));
        assert!(matches!(
            agent,
            ProgramAgent::SessionSocket(SessionSocket::Agent(_))
        ));
        let notice = notice.expect("no notice");
        assert!(notice.starts_with("sshure: no agent here\n"), "{notice}");
        assert!(
            notice.ends_with(&format!(
                "no prompts in this terminal; its SSH key requests {}.",
                agent_socket()
            )),
            "{notice}"
        );
    }
}
