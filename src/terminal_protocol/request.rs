//! What a request asks: the action, the key, who asked, and the wording
//! the prompt, the askpass window and the log all show. How it travels is
//! `super`.

use serde::{Deserialize, Serialize};

use crate::shown_text::sanitize;

/// What the person is asked to confirm, as it travels from the agent to the
/// wrapper. It is drawn only as a [`ShownRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmRequest {
    pub action: Action<KeyIdentity>,
    /// Command lines (argv) of the processes that asked, outermost first;
    /// the last is the process that connected to the agent.
    pub requested_by: Vec<Vec<String>>,
    /// The host keys of the hosts an agent forwarded with `ssh -A` carried
    /// the request from, in the order the connection was bound: the host
    /// the local `ssh` forwards to first. Empty for a request made here.
    pub forwarded_from: Vec<HostKey>,
}

/// A host's key, as the agent read it from the `session-bind@openssh.com`
/// that `ssh` sends for a forwarded agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum HostKey {
    Known(KeyName),
    /// A key sshure cannot read, and why.
    Unreadable(String),
}

/// What the person is asked to allow: one agent message that uses or
/// takes away keys. `K` is how the key is known: its blob as the agent
/// reads it from the message (`Vec<u8>`), then its description
/// ([`KeyIdentity`]) as the request carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Action<K> {
    /// Sign with the key.
    Sign(K),
    /// Remove the key from the agent.
    Remove(K),
    /// Remove every key from the agent.
    RemoveAll,
    /// Remove the keys of a PKCS#11 provider (a smartcard reader).
    RemoveSmartcard { provider: String },
    /// Lock the agent with a password, until it is unlocked with it.
    Lock,
}

impl<K> Action<K> {
    /// The question a person is asked about it, in the prompt, the askpass
    /// window and the log.
    pub(crate) fn question(&self) -> &'static str {
        match self {
            Action::Sign(_) => "Allow use of SSH key?",
            Action::Remove(_) => "Remove this SSH key from the agent?",
            Action::RemoveAll => "Remove every SSH key from the agent?",
            Action::RemoveSmartcard { .. } => "Remove this reader's SSH keys?",
            Action::Lock => "Lock the SSH agent?",
        }
    }

    /// The key it is about, if it is about one.
    pub(crate) fn key(&self) -> Option<&K> {
        match self {
            Action::Sign(key) | Action::Remove(key) => Some(key),
            Action::RemoveAll | Action::RemoveSmartcard { .. } | Action::Lock => None,
        }
    }

    /// The same action, about the key `known` makes of its key, or the
    /// error `known` gives.
    pub(crate) fn try_map_key<L, E>(
        self,
        known: impl FnOnce(K) -> Result<L, E>,
    ) -> Result<Action<L>, E> {
        Ok(match self {
            Action::Sign(key) => Action::Sign(known(key)?),
            Action::Remove(key) => Action::Remove(known(key)?),
            Action::RemoveAll => Action::RemoveAll,
            Action::RemoveSmartcard { provider } => Action::RemoveSmartcard { provider },
            Action::Lock => Action::Lock,
        })
    }
}

impl Action<KeyIdentity> {
    /// The key or reader it is about; `None` for removing every key or
    /// locking.
    pub(crate) fn subject(&self) -> Option<Subject<'_>> {
        match self {
            Action::Sign(key) | Action::Remove(key) => Some(Subject::Key(key)),
            Action::RemoveSmartcard { provider } => Some(Subject::Reader(provider)),
            Action::RemoveAll | Action::Lock => None,
        }
    }
}

/// What an [`Action`] is about, as the prompt, the askpass window and the
/// log name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subject<'a> {
    Key(&'a KeyIdentity),
    /// A smartcard reader: its PKCS#11 provider.
    Reader(&'a str),
}

impl Subject<'_> {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Subject::Key(_) => KEY_LABEL,
            Subject::Reader(_) => READER_LABEL,
        }
    }

    /// On one line after its label, for the askpass window and the log.
    pub(crate) fn one_line(self) -> String {
        let parts = match self {
            Subject::Key(key) => vec![
                key.comment.as_str(),
                key.name.algorithm.as_str(),
                key.name.fingerprint.as_str(),
            ],
            Subject::Reader(provider) => vec![provider],
        };
        // The comment may be empty.
        std::iter::once(self.label())
            .chain(parts.into_iter().filter(|part| !part.is_empty()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// What labels a key, in the prompt and in [`Subject::label`].
pub(crate) const KEY_LABEL: &str = "Key";
/// What labels a smartcard reader (a PKCS#11 provider), in the prompt and in
/// [`Subject::label`].
pub(crate) const READER_LABEL: &str = "Reader";
/// What labels the processes that asked, in the prompt and the askpass
/// message.
pub(crate) const CHAIN_LABEL: &str = "Asked by";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyIdentity {
    /// The comment stored with the key; may be empty.
    pub comment: String,
    pub name: KeyName,
}

/// A key's type and fingerprint, as `ssh-keygen -l` shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyName {
    /// As `ssh-keygen -l` prints it, e.g. `ED25519`.
    pub algorithm: String,
    /// As `ssh-keygen -l` prints it, e.g. `SHA256:…`.
    pub fingerprint: String,
}

impl KeyName {
    /// The name as a person is shown it ([`sanitize`]).
    fn shown(self) -> Self {
        KeyName {
            algorithm: sanitize(&self.algorithm),
            fingerprint: sanitize(&self.fingerprint),
        }
    }
}

impl ConfirmRequest {
    /// The request with every string as a person is shown it
    /// (`shown_text::sanitize`). The wrapper calls this when it reads a
    /// request, and the agent for the askpass window.
    pub(crate) fn shown(self) -> ShownRequest {
        // Taken apart field by field, so a new field cannot be missed.
        let ConfirmRequest {
            action,
            requested_by,
            forwarded_from,
        } = self;
        let shown_key = |key: KeyIdentity| {
            let KeyIdentity { comment, name } = key;
            KeyIdentity {
                comment: sanitize(&comment),
                name: name.shown(),
            }
        };
        // Every variant listed, so one that carries text cannot pass
        // through unsanitized.
        let action = match action {
            Action::Sign(key) => Action::Sign(shown_key(key)),
            Action::Remove(key) => Action::Remove(shown_key(key)),
            Action::RemoveAll => Action::RemoveAll,
            Action::RemoveSmartcard { provider } => Action::RemoveSmartcard {
                provider: sanitize(&provider),
            },
            Action::Lock => Action::Lock,
        };
        ShownRequest(ConfirmRequest {
            action,
            requested_by: requested_by
                .iter()
                .map(|argv| argv.iter().map(|arg| sanitize(arg)).collect())
                .collect(),
            forwarded_from: forwarded_from
                .into_iter()
                .map(|key| match key {
                    HostKey::Known(name) => HostKey::Known(name.shown()),
                    HostKey::Unreadable(why) => HostKey::Unreadable(sanitize(&why)),
                })
                .collect(),
        })
    }
}

/// A request whose every string is shown text, so the prompt and the
/// askpass window draw each field as it is. Only `ConfirmRequest::shown`
/// makes one, and it is never sent: shown text made shown text again would
/// have its escapes escaped (`terminal_protocol::send_request`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownRequest(ConfirmRequest);

/// One line of "Asked by", as the prompt and the askpass window show it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShownCaller {
    /// A process's command line, quoted as a shell would take it.
    CommandLine(String),
    /// A stand-in where there is no command line to show.
    Missing(&'static str),
    /// A host a forwarded agent carried the request from, whose program
    /// sshure cannot name.
    Forwarded(String),
}

impl ShownCaller {
    pub(crate) fn text(&self) -> &str {
        match self {
            ShownCaller::CommandLine(text) | ShownCaller::Forwarded(text) => text,
            ShownCaller::Missing(text) => text,
        }
    }
}

impl ShownRequest {
    /// Who asked, outermost first, as in `requested_by`: the local
    /// processes, each one's command line, "(no command line)" for one
    /// that has none (a zombie's), or "(no process named)" alone when none
    /// is named; then, for a request a forwarded agent carried, the hosts
    /// it passed through and last the one it came from.
    pub(crate) fn callers(&self) -> Vec<ShownCaller> {
        let host = |key: &HostKey| match key {
            HostKey::Known(KeyName {
                algorithm,
                fingerprint,
            }) => format!("the host with key {algorithm} {fingerprint}"),
            HostKey::Unreadable(why) => format!("a host whose key sshure cannot read ({why})"),
        };
        let hosts = self.forwarded_from.len();
        let remote = self.forwarded_from.iter().enumerate().map(|(i, key)| {
            ShownCaller::Forwarded(if i + 1 == hosts {
                format!("a program on {}", host(key))
            } else {
                format!("forwarded through {}", host(key))
            })
        });
        let local: Vec<ShownCaller> = if self.requested_by.is_empty() {
            vec![ShownCaller::Missing("(no process named)")]
        } else {
            self.requested_by
                .iter()
                .map(|argv| {
                    if argv.is_empty() {
                        ShownCaller::Missing("(no command line)")
                    } else {
                        ShownCaller::CommandLine(crate::shown_text::command_line(argv))
                    }
                })
                .collect()
        };
        local.into_iter().chain(remote).collect()
    }
}

impl std::ops::Deref for ShownRequest {
    type Target = ConfirmRequest;

    fn deref(&self) -> &ConfirmRequest {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_protocol::tests::made_up_request;

    #[test]
    fn callers_without_a_command_line_get_a_stand_in() {
        let callers = |requested_by: Vec<Vec<String>>| {
            made_up_request("demo@laptop", requested_by)
                .shown()
                .callers()
        };
        assert_eq!(
            callers(vec![]),
            [ShownCaller::Missing("(no process named)")]
        );
        assert_eq!(
            callers(vec![vec![], vec!["ssh".to_owned(), "demo host".to_owned()]]),
            [
                ShownCaller::Missing("(no command line)"),
                ShownCaller::CommandLine("ssh 'demo host'".to_owned()),
            ]
        );
    }

    #[test]
    fn a_forwarded_request_names_the_hosts_after_the_local_processes() {
        let mut request = made_up_request("demo@laptop", vec![vec!["ssh".to_owned()]]);
        request.forwarded_from = vec![
            HostKey::Known(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up-near".to_owned(),
            }),
            HostKey::Unreadable("made-up\nreason".to_owned()),
            HostKey::Known(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up-far".to_owned(),
            }),
        ];
        assert_eq!(
            request.shown().callers(),
            [
                ShownCaller::CommandLine("ssh".to_owned()),
                ShownCaller::Forwarded(
                    "forwarded through the host with key ED25519 SHA256:made-up-near".to_owned()
                ),
                ShownCaller::Forwarded(
                    "forwarded through a host whose key sshure cannot read (made-up\\nreason)"
                        .to_owned()
                ),
                ShownCaller::Forwarded(
                    "a program on the host with key ED25519 SHA256:made-up-far".to_owned()
                ),
            ]
        );
    }
}
