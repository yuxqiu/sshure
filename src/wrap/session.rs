//! What the wrapper does with each thing that happens: program output, typed
//! keys, a confirmation request, a resize. No I/O: it returns the effects
//! for the I/O layer to carry out.
//!
//! While a prompt is up the program is paused: its next output is held and
//! not acknowledged, so the reader stops reading the pty and the kernel's
//! buffer makes the program wait. The screen model therefore still matches
//! what the terminal showed before the prompt, and the prompt is removed by
//! repainting from it. Repainting a model that had kept running would lose
//! every sequence the model does not track (see `docs/DECISIONS.md`).

use std::collections::VecDeque;
use std::num::NonZeroU16;

use libghostty_vt::Terminal;

use super::keys::{Answer, PASTE_END, TerminalInput};
use super::prompt;
use super::screen::{release_from_program, repaint, screen_model};
use super::whole_sequences::WholeSequences;
use crate::terminal_protocol::{ShownRequest, Verdict};

/// Identifies one confirmation request; chosen by the I/O layer.
pub type RequestId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Write these bytes to the outer terminal.
    ToTerminal(Vec<u8>),
    /// Write these bytes to the program's pty.
    ToProgram(Vec<u8>),
    /// The held output chunk is consumed; let the reader read the next one.
    ResumeOutput,
    /// Answer this request.
    Reply(RequestId, Verdict),
}

struct OpenRequest {
    id: RequestId,
    request: ShownRequest,
}

pub struct Session {
    model: Terminal<'static>,
    whole: WholeSequences,
    state: PromptState,
    /// Every read from the outer terminal goes through this, with or without
    /// a prompt up: a paste that starts before a prompt appears still
    /// counts as a paste when it ends during the prompt, and one in progress
    /// continues across a resize and from one prompt to the next.
    input: TerminalInput,
}

enum PromptState {
    /// No prompt: output and typed keys pass through.
    Passing,
    /// A prompt (or the notice in its place) is on screen and the program
    /// is paused.
    Prompting(Prompting),
}

/// What is on screen for the request being asked about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    /// Its prompt.
    Prompt,
    /// The screen is too small for its prompt: `prompt::notice`, which can
    /// only refuse. A resize lays it out again.
    TooSmall,
}

struct Prompting {
    /// The request whose prompt is on screen.
    shown: OpenRequest,
    view: View,
    /// Requests asked while a prompt was up, shown in turn.
    waiting: VecDeque<OpenRequest>,
    /// Program output that arrived during the prompt, not yet acknowledged.
    held_output: Option<Vec<u8>>,
}

impl Session {
    pub fn new(rows: NonZeroU16, cols: NonZeroU16) -> Self {
        Self {
            model: screen_model(rows.get(), cols.get()),
            whole: WholeSequences::default(),
            state: PromptState::Passing,
            input: TerminalInput::default(),
        }
    }

    /// A chunk read from the pty. The reader waits for `ResumeOutput` before
    /// reading the next one.
    pub fn program_output(&mut self, bytes: Vec<u8>) -> Vec<Effect> {
        match &mut self.state {
            PromptState::Prompting(prompting) => {
                assert!(
                    prompting.held_output.is_none(),
                    "the reader sent output before its previous chunk was acknowledged"
                );
                prompting.held_output = Some(bytes);
                Vec::new()
            }
            PromptState::Passing => {
                let mut effects = self.show(&bytes);
                effects.push(Effect::ResumeOutput);
                effects
            }
        }
    }

    /// Bytes read from the outer terminal (typed or pasted).
    pub fn typed(&mut self, keys: Vec<u8>) -> Vec<Effect> {
        let Some(prompting) = self.take_prompting() else {
            let program_brackets_pastes = self
                .model
                .mode(libghostty_vt::mode::Mode::BRACKETED_PASTE)
                .expect("libghostty-vt reports its modes");
            let bytes = self.input.take_passing(&keys, program_brackets_pastes);
            return if bytes.is_empty() {
                Vec::new()
            } else {
                vec![Effect::ToProgram(bytes)]
            };
        };
        let verdict = match (self.input.take_under_prompt(&keys), prompting.view) {
            (Some(Answer::Yes), View::Prompt) => Verdict::Allow,
            (Some(Answer::No), _) => Verdict::Refuse("refused at the prompt".to_owned()),
            (None, _) | (Some(Answer::Yes), View::TooSmall) => {
                self.state = PromptState::Prompting(prompting);
                return Vec::new();
            }
        };
        let mut effects = vec![Effect::Reply(prompting.shown.id, verdict)];
        effects.extend(self.take_down(prompting.waiting, prompting.held_output));
        effects
    }

    pub fn request(&mut self, id: RequestId, request: ShownRequest) -> Vec<Effect> {
        let open = OpenRequest { id, request };
        match &mut self.state {
            PromptState::Prompting(prompting) => {
                prompting.waiting.push_back(open);
                Vec::new()
            }
            PromptState::Passing => self.show_next(VecDeque::from([open]), None),
        }
    }

    /// The client of request `id` went away: nobody waits for the answer, so
    /// its prompt is taken down, or it leaves the queue.
    pub fn client_gone(&mut self, id: RequestId) -> Vec<Effect> {
        let Some(mut prompting) = self.take_prompting() else {
            return Vec::new();
        };
        if prompting.shown.id != id {
            prompting.waiting.retain(|r| r.id != id);
            self.state = PromptState::Prompting(prompting);
            return Vec::new();
        }
        self.take_down(prompting.waiting, prompting.held_output)
    }

    /// The outer terminal changed size (the I/O layer resizes the pty).
    pub fn resize(&mut self, rows: NonZeroU16, cols: NonZeroU16) -> Vec<Effect> {
        // The model answers no size queries (`screen_model`), so it needs no
        // cell size in pixels.
        self.model
            .resize(cols.get(), rows.get(), 0, 0)
            .expect("libghostty-vt resizes the model");
        let Some(mut prompting) = self.take_prompting() else {
            return Vec::new();
        };
        // Paint over the old drawing, then lay the request out again for the
        // new size.
        prompting.waiting.push_front(prompting.shown);
        self.take_down(prompting.waiting, prompting.held_output)
    }

    /// The wrapper is ending (`reason` says why): every request still open
    /// is refused, and the screen is left as the program drew it, with any
    /// output held during a prompt shown. Output the program left unfinished
    /// (part of an escape sequence or character, held by `WholeSequences`)
    /// is dropped: sent on, the start of a string sequence would swallow what
    /// the outer shell writes next.
    pub fn end(&mut self, reason: &str) -> Vec<Effect> {
        let Some(prompting) = self.take_prompting() else {
            return Vec::new();
        };
        let mut effects = vec![self.repaint()];
        if let Some(held) = prompting.held_output {
            effects.extend(self.show(&held));
        }
        effects.extend(
            std::iter::once(prompting.shown)
                .chain(prompting.waiting)
                .map(|r| Effect::Reply(r.id, Verdict::Refuse(reason.to_owned()))),
        );
        effects
    }

    /// Hands the terminal back when the wrapper ends while the program
    /// still runs (`screen::release_from_program`).
    pub fn release_from_program(&self) -> Effect {
        Effect::ToTerminal(release_from_program(&self.model))
    }

    /// Leaves prompting mode, handing back its state; `None` if no prompt
    /// is up.
    fn take_prompting(&mut self) -> Option<Prompting> {
        match std::mem::replace(&mut self.state, PromptState::Passing) {
            PromptState::Prompting(prompting) => Some(prompting),
            PromptState::Passing => None,
        }
    }

    /// Paints over the prompt taken down, then shows the next request in
    /// `queue` or lets the program go.
    fn take_down(
        &mut self,
        queue: VecDeque<OpenRequest>,
        held_output: Option<Vec<u8>>,
    ) -> Vec<Effect> {
        let mut effects = vec![self.repaint()];
        effects.extend(self.show_next(queue, held_output));
        effects
    }

    /// Passes the whole sequences in `bytes` to the model and the terminal.
    fn show(&mut self, bytes: &[u8]) -> Vec<Effect> {
        let whole = self.whole.push(bytes);
        if whole.is_empty() {
            return Vec::new();
        }
        self.model.vt_write(&whole);
        vec![Effect::ToTerminal(whole)]
    }

    fn repaint(&self) -> Effect {
        Effect::ToTerminal(repaint(&self.model))
    }

    /// Shows the first request in `queue`: its prompt, or the notice in its
    /// place when the screen is too small. If none is left, the program is
    /// let go: the output held meanwhile is shown and acknowledged.
    fn show_next(
        &mut self,
        mut queue: VecDeque<OpenRequest>,
        held_output: Option<Vec<u8>>,
    ) -> Vec<Effect> {
        let Some(open) = queue.pop_front() else {
            let Some(held) = held_output else {
                return Vec::new();
            };
            let mut effects = self.show(&held);
            effects.push(Effect::ResumeOutput);
            return effects;
        };
        let rows = self.model.rows().expect("libghostty-vt reports the rows");
        let cols = self
            .model
            .cols()
            .expect("libghostty-vt reports the columns");
        let (lines, view) = match prompt::layout(&open.request, rows, cols) {
            Ok(lines) => (lines, View::Prompt),
            Err(too_small) => (prompt::notice(too_small), View::TooSmall),
        };
        let mut effects = Vec::new();
        if self.input.prompt_shown() {
            effects.push(Effect::ToProgram(PASTE_END.to_vec()));
        }
        effects.push(Effect::ToTerminal(prompt::draw(&lines)));
        self.state = PromptState::Prompting(Prompting {
            shown: open,
            view,
            waiting: queue,
            held_output,
        });
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libghostty_vt::fmt::{Extras, Format};
    use libghostty_vt::mode::Mode;

    use crate::terminal_protocol::tests::made_up_request;
    use crate::wrap::keys::tests::DRAWN_REPLY;
    use crate::wrap::screen::tests::{OBSERVED_EXTRAS, formatted};

    fn size(rows: u16, cols: u16) -> (NonZeroU16, NonZeroU16) {
        (
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
        )
    }

    fn session(rows: u16, cols: u16) -> Session {
        let (rows, cols) = size(rows, cols);
        Session::new(rows, cols)
    }

    fn terminal_bytes(effects: &[Effect]) -> Vec<u8> {
        effects
            .iter()
            .filter_map(|a| match a {
                Effect::ToTerminal(b) => Some(b.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// A request for a key whose comment is `comment`.
    fn demo_request(comment: &str) -> ShownRequest {
        made_up_request(comment, vec![vec!["git".to_owned(), "push".to_owned()]]).shown()
    }

    /// The reason given if request `id` was refused.
    fn refusal(effects: &[Effect], id: RequestId) -> Option<&str> {
        effects.iter().find_map(|a| match a {
            Effect::Reply(i, Verdict::Refuse(reason)) if *i == id => Some(reason.as_str()),
            _ => None,
        })
    }

    /// The terminal replies to the query sent after the prompt it was last
    /// drawn: keys answer from here on.
    fn seen(s: &mut Session) {
        assert_eq!(s.typed(DRAWN_REPLY.to_vec()), []);
    }

    /// A terminal fed everything the session sends to the outer terminal.
    struct OuterTerminal(Terminal<'static>);

    impl OuterTerminal {
        fn new() -> Self {
            Self(screen_model(24, 80))
        }
        fn apply(&mut self, effects: &[Effect]) {
            self.0.vt_write(&terminal_bytes(effects));
        }
        /// The text on screen: rows joined by newlines, trailing blanks
        /// trimmed.
        fn contents(&self) -> String {
            formatted(&self.0, Format::Plain, Extras::NONE, false, true)
        }
        /// The screen and its state (modes, scroll region, cursor) as
        /// escape sequences.
        fn state(&self) -> String {
            formatted(&self.0, Format::Vt, OBSERVED_EXTRAS, false, true)
        }
        /// Row and column of the cursor, from 0.
        fn cursor(&self) -> (u16, u16) {
            (self.0.cursor_y().unwrap(), self.0.cursor_x().unwrap())
        }
    }

    #[test]
    fn without_a_prompt_output_and_keys_pass_through() {
        let mut s = session(24, 80);
        assert_eq!(
            s.program_output(b"hi".to_vec()),
            [Effect::ToTerminal(b"hi".to_vec()), Effect::ResumeOutput]
        );
        assert_eq!(
            s.typed(b"ls\r".to_vec()),
            [Effect::ToProgram(b"ls\r".to_vec())]
        );
    }

    #[test]
    fn the_repaint_does_not_scroll_a_programs_scroll_region() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        let mut screen: Vec<u8> = (1..=24)
            .flat_map(|row| format!("\x1b[{row};1Hrow {row}").into_bytes())
            .collect();
        // A scroll region over rows 2-5, as vim or less set while running.
        screen.extend_from_slice(b"\x1b[2;5r\x1b[3;1H");
        term.apply(&s.program_output(screen));
        let before = term.state();

        term.apply(&s.request(1, demo_request("demo-key")));
        seen(&mut s);
        term.apply(&s.typed(b"y".to_vec()));
        assert_eq!(term.state(), before);

        // The region still scrolls as the program set it.
        let scroll = b"\x1b[5;1H\n".to_vec();
        term.apply(&s.program_output(scroll));
        assert!(
            term.contents()
                .starts_with("row 1\nrow 3\nrow 4\nrow 5\n\nrow 6\n")
        );
    }

    #[test]
    fn the_prompt_looks_the_same_whatever_state_the_program_left() {
        let prompt_over = |program: &[u8]| {
            let mut s = session(24, 80);
            let mut term = OuterTerminal::new();
            term.apply(&s.program_output(program.to_vec()));
            term.apply(&s.request(1, demo_request("demo-key")));
            term.contents()
        };
        let plain = prompt_over(b"");
        assert!(plain.contains("[y] Allow"));
        // A scroll region in origin mode, insert mode, and the DEC
        // line-drawing set in G0.
        assert_eq!(prompt_over(b"\x1b[5;20r\x1b[?6h\x1b[4h\x1b(0"), plain);
    }

    #[test]
    fn a_prompt_reads_plain_keys_and_marked_pastes_then_restores_the_programs_input_modes() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        // Kitty keyboard flags, mouse and focus reports, as full-screen
        // programs turn them on, and win32-input-mode.
        let program = b"\x1b[>11u\x1b[?1000h\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?9001h";
        term.apply(&s.program_output(program.to_vec()));
        let before = term.state();

        term.apply(&s.request(1, demo_request("demo-key")));
        seen(&mut s);
        assert_eq!(term.0.kitty_keyboard_flags().unwrap().bits(), 0);
        let win32_input = Mode::new(9001, libghostty_vt::mode::Kind::Dec);
        for mode in [
            Mode::NORMAL_MOUSE,
            Mode::ANY_MOUSE,
            Mode::FOCUS_EVENT,
            win32_input,
        ] {
            assert!(!term.0.mode(mode).unwrap(), "{}", mode.value());
        }
        assert!(term.0.mode(Mode::BRACKETED_PASTE).unwrap());

        assert_eq!(s.typed(b"\x1b[200~y\x1b[201~".to_vec()), []);
        let answer = s.typed(b"y".to_vec());
        assert!(answer.contains(&Effect::Reply(1, Verdict::Allow)));
        term.apply(&answer);
        assert_eq!(term.state(), before);
    }

    #[test]
    fn a_prompt_over_a_synchronized_frame_is_shown_and_the_frame_mode_restored() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        // A program paused after it began a synchronized frame.
        term.apply(&s.program_output(b"\x1b[?2026hframe".to_vec()));
        let prompt = terminal_bytes(&s.request(1, demo_request("demo-key")));
        // The older form, which the test terminal does not track, ends too.
        let older_end = b"\x1bP=2s\x1b\\";
        assert!(prompt.windows(older_end.len()).any(|w| w == older_end));
        term.0.vt_write(&prompt);
        seen(&mut s);
        assert!(!term.0.mode(Mode::SYNC_OUTPUT).unwrap());
        term.apply(&s.typed(b"y".to_vec()));
        assert!(term.0.mode(Mode::SYNC_OUTPUT).unwrap());
    }

    #[test]
    fn the_terminal_is_handed_back_where_the_program_left_it() {
        // On the main screen the cursor stays where the program put it.
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"\x1b[5;10Hshell$ ".to_vec()));
        let cursor = term.cursor();
        term.apply(&[s.release_from_program()]);
        assert_eq!(term.cursor(), cursor);

        // From the alternate screen, the main screen comes back.
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"\x1b[?1049h\x1b[?1000hfull screen".to_vec()));
        term.apply(&[s.release_from_program()]);
        assert!(!term.0.mode(Mode::ALT_SCREEN_SAVE).unwrap());
        assert!(!term.0.mode(Mode::NORMAL_MOUSE).unwrap());

        // Each screen has its own kitty keyboard flags, and leaving the
        // alternate screen brings back the style and character set saved on
        // entering it: the main screen's are reset too.
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"\x1b[>1u\x1b[1m\x1b(0\x1b[?1049hfull screen".to_vec()));
        term.apply(&[s.release_from_program()]);
        assert_eq!(term.0.kitty_keyboard_flags().unwrap().bits(), 0);
        term.0.vt_write(b"q");
        assert_eq!(term.contents(), "q", "G0 is still line drawing");
        assert!(!term.state().contains("\x1b[1m"), "still bold");
    }

    #[test]
    fn a_prompt_takes_keys_and_restores_the_screen() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"\x1b[?1049h\x1b[5;3Hfull screen".to_vec()));
        let before = term.contents();

        term.apply(&s.request(1, demo_request("demo-key")));
        seen(&mut s);
        assert!(term.contents().contains("[y] Allow"));

        assert_eq!(s.typed(b"q".to_vec()), []);
        let answer = s.typed(b"y".to_vec());
        assert!(answer.contains(&Effect::Reply(1, Verdict::Allow)));
        term.apply(&answer);
        assert_eq!(term.contents(), before);
        assert_eq!(term.cursor(), (4, 13));
        assert_eq!(s.typed(b"y".to_vec()), [Effect::ToProgram(b"y".to_vec())]);
    }

    #[test]
    fn output_during_a_prompt_waits_for_the_answer() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.request(1, demo_request("m")));
        seen(&mut s);
        assert_eq!(s.program_output(b"later".to_vec()), []);
        let effects = s.typed(b"n".to_vec());
        assert!(refusal(&effects, 1).is_some());
        assert_eq!(effects.last(), Some(&Effect::ResumeOutput));
        term.apply(&effects);
        assert!(term.contents().starts_with("later"));
        assert!(!term.contents().contains("Refuse"));
    }

    #[test]
    fn requests_are_shown_one_at_a_time_in_order() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.request(1, demo_request("first")));
        term.apply(&s.request(2, demo_request("second")));
        seen(&mut s);
        assert!(term.contents().contains("first"));
        let effects = s.typed(b"y".to_vec());
        term.apply(&effects);
        seen(&mut s);
        assert!(effects.contains(&Effect::Reply(1, Verdict::Allow)));
        assert!(term.contents().contains("second"));
        assert!(!term.contents().contains("first"));
        assert_eq!(
            refusal(&s.typed(b"n".to_vec()), 2),
            Some("refused at the prompt")
        );
    }

    #[test]
    fn a_paste_still_going_when_the_prompt_is_redrawn_never_answers() {
        let mut s = session(24, 80);
        s.request(1, demo_request("first"));
        s.request(2, demo_request("second"));
        seen(&mut s);
        // A resize redraws the prompt in the middle of a paste.
        assert_eq!(s.typed(b"\x1b[200~pasted".to_vec()), []);
        let (rows, cols) = size(30, 90);
        s.resize(rows, cols);
        seen(&mut s);
        assert_eq!(s.typed(b"y\x1b[201~".to_vec()), []);
        // The first client goes away in the middle of another paste; the
        // next prompt appears while it goes on.
        assert_eq!(s.typed(b"\x1b[200~pasted".to_vec()), []);
        s.client_gone(1);
        seen(&mut s);
        assert_eq!(s.typed(b"y\x1b[201~".to_vec()), []);
        assert_eq!(
            refusal(&s.typed(b"n".to_vec()), 2),
            Some("refused at the prompt")
        );
    }

    #[test]
    fn a_paste_that_starts_before_the_prompt_never_answers_it() {
        let mut s = session(24, 80);
        // The program turned bracketed paste on; the start of the paste
        // goes to it.
        s.program_output(b"\x1b[?2004h".to_vec());
        assert_eq!(
            s.typed(b"\x1b[200~pasted".to_vec()),
            [Effect::ToProgram(b"\x1b[200~pasted".to_vec())]
        );
        s.request(1, demo_request("demo@laptop"));
        seen(&mut s);
        assert_eq!(s.typed(b"y\x1b[201~".to_vec()), []);
        assert_eq!(
            refusal(&s.typed(b"n".to_vec()), 1),
            Some("refused at the prompt")
        );
    }

    /// The bytes `effects` send to the program.
    fn program_bytes(effects: &[Effect]) -> Vec<u8> {
        effects
            .iter()
            .filter_map(|a| match a {
                Effect::ToProgram(b) => Some(b.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn the_rest_of_a_paste_dropped_by_a_prompt_never_reaches_the_program() {
        let mut s = session(24, 80);
        s.request(1, demo_request("demo@laptop"));
        assert_eq!(s.typed(b"\x1b[200~echo a\r".to_vec()), []);
        // The prompt goes away unanswered while the paste goes on.
        s.client_gone(1);
        assert_eq!(s.typed(b"rm x\r".to_vec()), []);
        assert_eq!(s.typed(b"\x1b[201~".to_vec()), []);
        assert_eq!(
            s.typed(b"ls\r".to_vec()),
            [Effect::ToProgram(b"ls\r".to_vec())]
        );
    }

    #[test]
    fn a_paste_cut_by_a_prompt_is_ended_for_the_program() {
        let mut s = session(24, 80);
        // The program turned bracketed paste on; the start of the paste
        // goes to it, and the prompt drops the rest.
        s.program_output(b"\x1b[?2004h".to_vec());
        s.typed(b"\x1b[200~echo a\r".to_vec());
        let shown = s.request(1, demo_request("demo@laptop"));
        assert_eq!(program_bytes(&shown), b"\x1b[201~");
        assert_eq!(s.typed(b"rm x\r".to_vec()), []);
        s.client_gone(1);
        assert_eq!(s.typed(b"rm y\r\x1b[201~".to_vec()), []);
        assert_eq!(
            s.typed(b"ls\r".to_vec()),
            [Effect::ToProgram(b"ls\r".to_vec())]
        );
    }

    #[test]
    fn a_request_too_big_for_the_screen_waits_for_a_larger_one() {
        let mut s = session(3, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.request(7, demo_request("m")));
        assert!(term.contents().starts_with("sshure: a request is waiting"));
        seen(&mut s);
        // `y` cannot allow what is not shown, and goes nowhere.
        assert_eq!(s.typed(b"y".to_vec()), []);
        let (rows, cols) = size(24, 80);
        term.apply(&s.resize(rows, cols));
        assert!(term.contents().contains("[y] Allow"));
        seen(&mut s);
        assert!(
            s.typed(b"y".to_vec())
                .contains(&Effect::Reply(7, Verdict::Allow))
        );
    }

    #[test]
    fn a_request_too_big_for_the_screen_can_be_refused() {
        let mut s = session(3, 80);
        s.request(7, demo_request("m"));
        seen(&mut s);
        let effects = s.typed(b"n".to_vec());
        assert_eq!(refusal(&effects, 7), Some("refused at the prompt"));
    }

    #[test]
    fn a_resize_that_makes_the_prompt_unfit_keeps_the_program_paused() {
        let mut s = session(24, 80);
        s.request(1, demo_request("m"));
        assert_eq!(s.program_output(b"held".to_vec()), []);
        let (rows, cols) = size(3, 80);
        let effects = s.resize(rows, cols);
        assert!(refusal(&effects, 1).is_none());
        assert!(!effects.contains(&Effect::ResumeOutput));
    }

    #[test]
    fn open_requests_are_refused_when_the_program_exits() {
        let mut s = session(24, 80);
        s.request(1, demo_request("a"));
        s.request(2, demo_request("b"));
        let effects = s.end("the wrapped program exited");
        assert_eq!(refusal(&effects, 1), Some("the wrapped program exited"));
        assert_eq!(refusal(&effects, 2), Some("the wrapped program exited"));
    }

    #[test]
    fn ending_during_a_prompt_restores_the_screen_and_shows_held_output() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"before".to_vec()));
        term.apply(&s.request(1, demo_request("first")));
        assert_eq!(s.program_output(b" held".to_vec()), []);
        let effects = s.end("the wrapped program exited");
        term.apply(&effects);
        assert_eq!(refusal(&effects, 1), Some("the wrapped program exited"));

        // The same output with no prompt ever shown.
        let mut plain = session(24, 80);
        let mut expected = OuterTerminal::new();
        expected.apply(&plain.program_output(b"before".to_vec()));
        expected.apply(&plain.program_output(b" held".to_vec()));
        assert_eq!(term.state(), expected.state());
    }

    #[test]
    fn a_client_that_goes_away_takes_its_prompt_down() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"before".to_vec()));
        let before = term.contents();
        term.apply(&s.request(1, demo_request("first")));
        term.apply(&s.request(2, demo_request("second")));
        assert_eq!(s.program_output(b" held".to_vec()), []);

        let effects = s.client_gone(1);
        assert!(!effects.iter().any(|a| matches!(a, Effect::Reply(..))));
        term.apply(&effects);
        assert!(term.contents().contains("second"));

        let effects = s.client_gone(2);
        assert_eq!(effects.last(), Some(&Effect::ResumeOutput));
        term.apply(&effects);
        assert_eq!(term.contents(), format!("{before} held"));
    }

    #[test]
    fn a_waiting_client_that_goes_away_is_never_shown() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.request(1, demo_request("first")));
        s.request(2, demo_request("second"));
        seen(&mut s);
        assert_eq!(s.client_gone(2), []);
        term.apply(&s.typed(b"y".to_vec()));
        assert!(!term.contents().contains("second"));
        assert_eq!(s.typed(b"y".to_vec()), [Effect::ToProgram(b"y".to_vec())]);
    }
}
