//! The queries the wrapper sends the terminal, and the replies it still
//! owes. No I/O here: `keys::TerminalInput` finds the replies in what it
//! reads and counts them off here.

use std::collections::VecDeque;
use std::ffi::OsStr;

use crate::wrapped_terminal::draws_prompts;

/// Sent after every drawing of a prompt: Primary Device Attributes (DA1,
/// `CSI c`, xterm "Control Sequences"), which every terminal answers. A
/// terminal handles what it reads in order, so its reply (`CSI ? … c`)
/// comes after it has taken in the whole prompt. Keys read before the reply
/// were typed before the prompt could be seen, and never answer it.
pub const PROMPT_DRAWN_QUERY: &str = "\x1b[c";

/// A prompt's query, `PROMPT_DRAWN_QUERY` after S7C1T where the terminal
/// knows it (`queried`), whose reply is counted as due. Only
/// `DueReplies::prompt_drawn` makes one and `prompt::draw` needs one, so
/// no prompt is drawn without its reply counted.
#[must_use = "a prompt's query is sent with its drawing"]
pub struct DrawnQuery(String);

impl DrawnQuery {
    /// The query's text, taken so that it is sent once.
    pub fn into_string(self) -> String {
        self.0
    }
}

/// The kind of terminal, where it changes what the wrapper sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKind {
    /// The Linux console. It has no 8-bit controls and does not know
    /// S7C1T: its escape parser stops at the space and prints the `F`
    /// (Linux 6.18 `drivers/tty/vt/vt.c`, `handle_esc`).
    LinuxConsole,
    Other,
}

impl TerminalKind {
    /// The kind `TERM` names, or none for a terminal that cannot show a
    /// prompt (`wrapped_terminal::draws_prompts`). `linux` and its
    /// variants (`linux-16color`, say) are the console's terminfo entries;
    /// agetty sets `linux` for a virtual console `[unverified]`. sshure
    /// targets the terminals people use every day, so a terminal that
    /// names itself otherwise is taken to know S7C1T.
    pub fn from_term(term: Option<&OsStr>) -> Option<Self> {
        let term = term.filter(|term| draws_prompts(Some(term)))?;
        Some(
            if term == "linux" || term.as_encoded_bytes().starts_with(b"linux-") {
                TerminalKind::LinuxConsole
            } else {
                TerminalKind::Other
            },
        )
    }
}

/// `query` as sent to `terminal`: after S7C1T (`ESC SP F`, xterm
/// "Control Sequences"), so the reply comes with 7-bit controls, which
/// `keys::TerminalInput` reads, even if an earlier program left the terminal
/// sending 8-bit ones. Left out on the Linux console (`TerminalKind`),
/// which has no 8-bit controls. libghostty-vt 1.1.0 does not track S8C1T
/// (it does not honour 8-bit controls, `src/terminal/parse_table.zig`
/// line 261), so a program that set it gets 7-bit replies after the
/// wrapper's first query. Whether a terminal other than xterm honours
/// S8C1T is `[unverified]`.
fn queried(terminal: TerminalKind, query: &str) -> String {
    let seven_bit = match terminal {
        TerminalKind::LinuxConsole => "",
        TerminalKind::Other => "\x1b F",
    };
    format!("{seven_bit}{query}")
}

/// Whether prompts go up in a terminal, and in what kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompts {
    Shown(TerminalKind),
    /// The program's requests go elsewhere (`program_agent`): the wrapper
    /// sends the terminal no queries, and every key read is the
    /// program's.
    Never,
}

/// Whether the terminal has an alternate screen it is not on, where a
/// prompt over the main screen can go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlternateScreen {
    Free,
    NotFree,
}

/// A reply the terminal owes the wrapper. Each query ends in a Primary
/// Device Attributes request, and the terminal answers queries in the
/// order they were sent, so each DA1 reply is the one at the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueReply {
    /// To the start query (`DueReplies::start`), sent first. `reported`
    /// is `Free` once a mode 1049 report before its DA1 reply said so.
    Start { reported: AlternateScreen },
    /// To a prompt's `PROMPT_DRAWN_QUERY`.
    PromptDrawn,
}

/// The replies the terminal owes, and what its replies to the start query
/// said.
pub enum DueReplies {
    /// A terminal no prompt goes up in.
    NoPrompts,
    Prompts {
        terminal: TerminalKind,
        /// In the order the queries were sent.
        due: VecDeque<DueReply>,
        /// Until the start replies come (one round trip after the wrapper
        /// starts, sooner than a request can come through the program and
        /// the agent) it is taken to be free, as in every terminal
        /// emulator in a desktop.
        alternate_screen: AlternateScreen,
    },
}

impl DueReplies {
    /// The replies due from a terminal just started with `prompts`, and the
    /// query to send it first, before the program's output, which it does
    /// not hold up. Where prompts go up, that asks whether the alternate
    /// screen is free: DECRQM for xterm mode 1049 (`CSI ? 1049 $ p`), then
    /// `PROMPT_DRAWN_QUERY`, after S7C1T (`queried`). A terminal that knows
    /// DECRQM answers with DECRPM, `CSI ? 1049 ; Ps $ y` (xterm "Control
    /// Sequences", DECRQM; what `Ps` means is at
    /// `keys::pieces::Piece::AlternateScreenReport`). One that does not know DECRQM
    /// ignores it and answers DA1 alone. Replies come in order, so a
    /// report counts if it comes before the DA1 reply.
    pub fn start(prompts: Prompts) -> (Self, Option<String>) {
        match prompts {
            Prompts::Shown(terminal) => (
                DueReplies::Prompts {
                    terminal,
                    due: VecDeque::from([DueReply::Start {
                        reported: AlternateScreen::NotFree,
                    }]),
                    alternate_screen: AlternateScreen::Free,
                },
                Some(queried(
                    terminal,
                    &format!("\x1b[?1049$p{PROMPT_DRAWN_QUERY}"),
                )),
            ),
            Prompts::Never => (DueReplies::NoPrompts, None),
        }
    }

    /// Whether any reply is still due.
    pub fn any_due(&self) -> bool {
        match self {
            DueReplies::NoPrompts => false,
            DueReplies::Prompts { due, .. } => !due.is_empty(),
        }
    }

    /// Whether a prompt's reply to `PROMPT_DRAWN_QUERY` is still due.
    pub fn prompt_reply_due(&self) -> bool {
        match self {
            DueReplies::NoPrompts => false,
            DueReplies::Prompts { due, .. } => due.contains(&DueReply::PromptDrawn),
        }
    }

    /// A prompt is drawn: the query it ends in, whose reply is now due,
    /// and whether the terminal's alternate screen is free for it.
    pub fn prompt_drawn(&mut self) -> (DrawnQuery, AlternateScreen) {
        let DueReplies::Prompts {
            terminal,
            due,
            alternate_screen,
        } = self
        else {
            panic!("a prompt is drawn in a terminal without prompts");
        };
        due.push_back(DueReply::PromptDrawn);
        (
            DrawnQuery(queried(*terminal, PROMPT_DRAWN_QUERY)),
            *alternate_screen,
        )
    }

    /// A Primary Device Attributes reply came: it answers the query at the
    /// front, which this returns, or, with none due, the program's own.
    /// The start query's reply settles the alternate screen.
    pub fn device_attributes_reply(&mut self) -> Option<DueReply> {
        let DueReplies::Prompts {
            due,
            alternate_screen,
            ..
        } = self
        else {
            return None;
        };
        let reply = due.pop_front();
        if let Some(DueReply::Start { reported }) = reply {
            *alternate_screen = reported;
        }
        reply
    }

    /// A mode 1049 report came saying `report`: whether it answers the
    /// start query, which it does while that query's DA1 reply is the one
    /// due, whatever it reports. Only a report of `Free` makes the screen
    /// free when the DA1 reply comes.
    pub fn alternate_screen_report(&mut self, report: AlternateScreen) -> bool {
        let DueReplies::Prompts { due, .. } = self else {
            return false;
        };
        let Some(DueReply::Start { reported }) = due.front_mut() else {
            return false;
        };
        if report == AlternateScreen::Free {
            *reported = AlternateScreen::Free;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kind of terminal `TERM` names, one that shows prompts.
    fn kind(term: &str) -> TerminalKind {
        TerminalKind::from_term(Some(OsStr::new(term))).unwrap()
    }

    /// The query the start sends a terminal `TERM` names.
    fn start_query_for(term: &str) -> String {
        DueReplies::start(Prompts::Shown(kind(term))).1.unwrap()
    }

    /// The query a prompt drawn in a terminal `TERM` names ends in.
    fn drawn_query(term: &str) -> String {
        let terminal = kind(term);
        let mut replies = DueReplies::start(Prompts::Shown(terminal)).0;
        replies.prompt_drawn().0.into_string()
    }

    #[test]
    fn the_linux_console_is_not_sent_s7c1t() {
        const S7C1T: &str = "\x1b F";
        for term in ["linux", "linux-16color"] {
            assert_eq!(kind(term), TerminalKind::LinuxConsole, "{term}");
            assert!(!start_query_for(term).contains(S7C1T), "{term}");
            assert!(!drawn_query(term).contains(S7C1T), "{term}");
        }
        for term in ["xterm-256color", "linuxish"] {
            assert!(start_query_for(term).starts_with(S7C1T), "{term}");
            assert!(drawn_query(term).starts_with(S7C1T), "{term}");
        }
    }

    #[test]
    fn a_terminal_that_cannot_show_a_prompt_has_no_kind() {
        for term in [None, Some(""), Some("dumb")] {
            assert_eq!(
                TerminalKind::from_term(term.map(OsStr::new)),
                None,
                "{term:?}"
            );
        }
    }

    #[test]
    fn a_terminal_without_prompts_is_asked_nothing_and_owes_nothing() {
        let (mut replies, query) = DueReplies::start(Prompts::Never);
        assert_eq!(query, None);
        assert!(!replies.any_due());
        assert!(!replies.alternate_screen_report(AlternateScreen::Free));
        assert_eq!(replies.device_attributes_reply(), None);
    }
}
