//! What the wrapper does with each thing that happens: program output, typed
//! keys, a confirmation request, a resize. No I/O: it returns the effects
//! for the I/O layer to carry out.
//!
//! While a prompt is up the program is paused: its next output is held and
//! not acknowledged, so the reader stops reading the pty and the kernel's
//! buffer makes the program wait. The screen model therefore still matches
//! what the terminal showed before the prompt, and the prompt is removed
//! as `screen::PromptScreen` says: by leaving the alternate screen it was
//! drawn on, setting the program's modes back from the model, or by
//! repainting the program's screen from the model. A model that had kept
//! running would lose every sequence it does not track
//! (see `docs/DECISIONS.md`).

use std::collections::VecDeque;
use std::num::NonZeroU16;

use libghostty_vt::Terminal;

use super::keys::{Answer, PASTE_END, PromptDrawn, TerminalInput};
use super::prompt::{self, PromptLine, ScreenTooSmall};
use super::replies::{DueReplies, Prompts};
use super::screen::{PromptScreen, release_from_program, screen_model};
use super::terminal::TerminalSize;
use super::whole_sequences::WholeSequences;
use crate::terminal_protocol::{ShownRequest, Verdict};

/// Identifies one confirmation request; chosen by the I/O layer.
pub type RequestId = u64;

/// What the I/O layer is to do. `C` is how it answers a request (the
/// request's stream), handed to the session with the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect<C> {
    /// Write these bytes to the outer terminal.
    ToTerminal(Vec<u8>),
    /// Write these bytes to the program's pty.
    ToProgram(Vec<u8>),
    /// The held output chunk is consumed; let the reader read the next one.
    ResumeOutput,
    /// Give the program's pty this size.
    ResizeProgram(TerminalSize),
    /// Answer the request this reply handle belongs to.
    Reply(C, Verdict),
}

struct OpenRequest<C> {
    id: RequestId,
    request: ShownRequest,
    /// How it is answered.
    client: C,
}

/// The wrapper's decisions; `C` is the handle each request is answered by
/// (`Effect::Reply`), which the session keeps with the request until then.
pub struct Session<C> {
    model: Terminal<'static>,
    whole: WholeSequences,
    state: PromptState<C>,
    /// Every read from the outer terminal goes through this, with or without
    /// a prompt up: a paste that starts before a prompt appears still
    /// counts as a paste when it ends during the prompt, and one in progress
    /// continues across a resize and from one prompt to the next.
    input: TerminalInput,
    /// The replies the terminal owes to the queries the wrapper sent.
    replies: DueReplies,
}

#[expect(
    clippy::large_enum_variant,
    reason = "one value per wrapper, kept for its whole run: the bytes \
              `Passing` leaves unused cost nothing, and boxing would \
              allocate for every prompt"
)]
enum PromptState<C> {
    /// No prompt: output and typed keys pass through.
    Passing,
    /// A prompt (or the notice in its place) is on screen and the program
    /// is paused.
    Prompting(Prompting<C>),
}

struct Prompting<C> {
    /// The request whose prompt is on screen.
    shown: OpenRequest<C>,
    /// Where the prompt is drawn, which decides how it is taken down.
    screen: PromptScreen,
    paused: Paused<C>,
}

/// What waits while the program is paused: the requests still to be shown,
/// and its output.
struct Paused<C> {
    /// Requests asked while a prompt was up, shown in turn.
    waiting: VecDeque<OpenRequest<C>>,
    /// Program output that arrived during the prompt, not yet acknowledged.
    held_output: Option<Vec<u8>>,
    /// The terminal's latest size, if it changed during the prompt: the
    /// program gets it when it is let go. A program may ask the terminal
    /// something when its size changes (Lig asks where the cursor went and
    /// waits 200 ms for the answer, Lig fca2eb7 `src/session.rs`,
    /// `CURSOR_REPORT_WAIT`); asked while its output is held, the question
    /// would reach the terminal only after the prompt, and the late answer
    /// would reach whatever reads the pty then as typed text.
    resized: Option<TerminalSize>,
}

impl<C> Paused<C> {
    /// The program is paused for `open`, with no output held yet.
    fn for_request(open: OpenRequest<C>) -> Self {
        Paused {
            waiting: VecDeque::from([open]),
            held_output: None,
            resized: None,
        }
    }
}

impl<C> Session<C> {
    /// A session for a terminal of `rows` x `cols`, and what to write to
    /// the terminal before anything else. Where prompts can be shown, that
    /// is the query from `DueReplies::start`, which asks whether the
    /// terminal's alternate screen is free; where they cannot, nothing, so
    /// no reply is due and every key read is the program's. The model
    /// starts as an empty screen whatever the terminal shows: a prompt
    /// over the program on the main screen goes on the alternate screen
    /// (`PromptScreen::Alternate`) when the terminal's is free, and leaving
    /// that gives the main screen back as the terminal has it, text from
    /// before the wrapper included.
    pub fn start(rows: NonZeroU16, cols: NonZeroU16, prompts: Prompts) -> (Self, Vec<Effect<C>>) {
        let (replies, query) = DueReplies::start(prompts);
        let start = query
            .map(|query| Effect::ToTerminal(query.into_bytes()))
            .into_iter()
            .collect();
        let session = Self {
            model: screen_model(rows.get(), cols.get()),
            whole: WholeSequences::default(),
            state: PromptState::Passing,
            input: TerminalInput::default(),
            replies,
        };
        (session, start)
    }

    /// A chunk read from the pty. The reader waits for `ResumeOutput` before
    /// reading the next one.
    pub fn program_output(&mut self, bytes: Vec<u8>) -> Vec<Effect<C>> {
        match &mut self.state {
            PromptState::Prompting(prompting) => {
                assert!(
                    prompting.paused.held_output.is_none(),
                    "the reader sent output before its previous chunk was acknowledged"
                );
                prompting.paused.held_output = Some(bytes);
                Vec::new()
            }
            PromptState::Passing => {
                let mut effects = self.show(&bytes);
                effects.push(Effect::ResumeOutput);
                effects
            }
        }
    }

    /// Whether the terminal still owes a reply to a query the wrapper sent.
    /// An ending wrapper reads on until it has come (`typed_after_end`):
    /// left behind, it would reach whatever reads the terminal next, which
    /// shows it as typed text.
    pub fn reply_due(&self) -> bool {
        self.replies.any_due()
    }

    /// Bytes read from the outer terminal after `end`: they count off the
    /// replies due and go nowhere else.
    pub fn typed_after_end(&mut self, keys: &[u8]) {
        self.input.take_after_end(&mut self.replies, keys);
    }

    /// Bytes read from the outer terminal (typed or pasted).
    pub fn typed(&mut self, keys: Vec<u8>) -> Vec<Effect<C>> {
        let Some(prompting) = self.take_prompting() else {
            let program_brackets_pastes = self
                .model
                .mode(libghostty_vt::mode::Mode::BRACKETED_PASTE)
                .expect("libghostty-vt reports its modes");
            let bytes = self
                .input
                .take_passing(&mut self.replies, &keys, program_brackets_pastes);
            return if bytes.is_empty() {
                Vec::new()
            } else {
                vec![Effect::ToProgram(bytes)]
            };
        };
        let answer = self.input.take_under_prompt(&mut self.replies, &keys);
        // On a screen too small for the prompt, the notice in its place can
        // only refuse: the request was never shown. Every resize lays it
        // out again, so the layout at the current size is what is on screen.
        let verdict = match answer {
            Some(Answer::Yes) if self.layout(&prompting.shown.request).is_ok() => Verdict::Allow,
            Some(Answer::No) => Verdict::Refuse("refused at the prompt".to_owned()),
            Some(Answer::Yes) | None => {
                self.state = PromptState::Prompting(prompting);
                return Vec::new();
            }
        };
        let mut effects = vec![Effect::Reply(prompting.shown.client, verdict)];
        effects.extend(self.take_down(prompting.screen, prompting.paused));
        effects
    }

    /// Request `id`, answered by `client`, is to be asked about.
    pub fn request(&mut self, id: RequestId, request: ShownRequest, client: C) -> Vec<Effect<C>> {
        let open = OpenRequest {
            id,
            request,
            client,
        };
        match &mut self.state {
            PromptState::Prompting(prompting) => {
                prompting.paused.waiting.push_back(open);
                Vec::new()
            }
            PromptState::Passing => self.show_next(Paused::for_request(open)),
        }
    }

    /// The client of request `id` went away: nobody waits for the answer, so
    /// its prompt is taken down, or it leaves the queue.
    pub fn client_gone(&mut self, id: RequestId) -> Vec<Effect<C>> {
        let Some(mut prompting) = self.take_prompting() else {
            return Vec::new();
        };
        if prompting.shown.id != id {
            prompting.paused.waiting.retain(|r| r.id != id);
            self.state = PromptState::Prompting(prompting);
            return Vec::new();
        }
        self.take_down(prompting.screen, prompting.paused)
    }

    /// The outer terminal changed size. The program gets the new size at
    /// once, or with a prompt up when it is let go (`Paused::resized`).
    pub fn resize(&mut self, size: TerminalSize) -> Vec<Effect<C>> {
        // The model answers no size queries (`screen_model`), so it needs no
        // cell size in pixels.
        self.model
            .resize(size.cols.get(), size.rows.get(), 0, 0)
            .expect("libghostty-vt resizes the model");
        let Some(mut prompting) = self.take_prompting() else {
            return vec![Effect::ResizeProgram(size)];
        };
        prompting.paused.resized = Some(size);
        // Paint over the old drawing, then lay the request out again for the
        // new size.
        prompting.paused.waiting.push_front(prompting.shown);
        self.take_down(prompting.screen, prompting.paused)
    }

    /// The wrapper is ending (`reason` says why): every request still open
    /// is refused, and the screen is left as the program drew it, with any
    /// output held during a prompt shown. Output the program left unfinished
    /// (part of an escape sequence or character, held by `WholeSequences`)
    /// is dropped: sent on, the start of a string sequence would swallow what
    /// the outer shell writes next.
    pub fn end(&mut self, reason: &str) -> Vec<Effect<C>> {
        let Some(prompting) = self.take_prompting() else {
            return Vec::new();
        };
        let mut effects = vec![Effect::ToTerminal(prompting.screen.take_down(&self.model))];
        if let Some(held) = prompting.paused.held_output {
            effects.extend(self.show(&held));
        }
        effects.extend(
            std::iter::once(prompting.shown)
                .chain(prompting.paused.waiting)
                .map(|r| Effect::Reply(r.client, Verdict::Refuse(reason.to_owned()))),
        );
        effects
    }

    /// Hands the terminal back when the wrapper ends while the program
    /// still runs (`screen::release_from_program`).
    pub fn release_from_program(&self) -> Effect<C> {
        Effect::ToTerminal(release_from_program(&self.model))
    }

    /// Leaves prompting mode, handing back its state; `None` if no prompt
    /// is up.
    fn take_prompting(&mut self) -> Option<Prompting<C>> {
        match std::mem::replace(&mut self.state, PromptState::Passing) {
            PromptState::Prompting(prompting) => Some(prompting),
            PromptState::Passing => None,
        }
    }

    /// Takes down the prompt drawn on `screen`, then shows the next request
    /// `paused` holds or lets the program go.
    fn take_down(&mut self, screen: PromptScreen, paused: Paused<C>) -> Vec<Effect<C>> {
        let mut effects = vec![Effect::ToTerminal(screen.take_down(&self.model))];
        effects.extend(self.show_next(paused));
        effects
    }

    /// The prompt for `request` laid out on the screen as it is now.
    fn layout(&self, request: &ShownRequest) -> Result<Vec<PromptLine>, ScreenTooSmall> {
        let rows = self.model.rows().expect("libghostty-vt reports the rows");
        let cols = self
            .model
            .cols()
            .expect("libghostty-vt reports the columns");
        prompt::layout(request, rows, cols)
    }

    /// Passes the whole sequences in `bytes` to the model and the terminal.
    fn show(&mut self, bytes: &[u8]) -> Vec<Effect<C>> {
        let whole = self.whole.push(bytes);
        if whole.is_empty() {
            return Vec::new();
        }
        self.model.vt_write(&whole);
        vec![Effect::ToTerminal(whole)]
    }

    /// Shows the first request `paused` holds: its prompt, or the notice in
    /// its place when the screen is too small. If none is left, the program
    /// is let go: it gets the size the terminal changed to meanwhile, and
    /// the output held meanwhile is shown and acknowledged.
    fn show_next(&mut self, mut paused: Paused<C>) -> Vec<Effect<C>> {
        let Some(open) = paused.waiting.pop_front() else {
            let mut effects: Vec<_> = paused
                .resized
                .map(Effect::ResizeProgram)
                .into_iter()
                .collect();
            if let Some(held) = paused.held_output {
                effects.extend(self.show(&held));
                effects.push(Effect::ResumeOutput);
            }
            return effects;
        };
        let lines = self.layout(&open.request).unwrap_or_else(prompt::notice);
        let mut effects = Vec::new();
        let PromptDrawn {
            query,
            alternate_screen,
            paste_end_to_program,
        } = self.input.prompt_drawn(&mut self.replies);
        let screen = PromptScreen::for_program(&self.model, alternate_screen);
        if paste_end_to_program {
            effects.push(Effect::ToProgram(PASTE_END.to_vec()));
        }
        effects.push(Effect::ToTerminal(prompt::draw(screen, &lines, query)));
        self.state = PromptState::Prompting(Prompting {
            shown: open,
            screen,
            paused,
        });
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests answer each request by its id.
    type Session = super::Session<RequestId>;
    type Effect = super::Effect<RequestId>;
    use libghostty_vt::fmt::{Extras, Format};
    use libghostty_vt::mode::Mode;

    use crate::terminal_protocol::tests::made_up_request;
    use crate::wrap::keys::tests::{DRAWN_REPLY, START_REPLIES};
    use crate::wrap::screen::tests::{OBSERVED_EXTRAS, formatted};
    use crate::wrap::terminal::tests::made_up_size;

    fn size(rows: u16, cols: u16) -> (NonZeroU16, NonZeroU16) {
        (
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
        )
    }

    /// A session whose terminal has answered the start query with `replies`.
    fn session_answered(rows: u16, cols: u16, replies: &[u8]) -> Session {
        let (rows, cols) = size(rows, cols);
        let terminal = crate::wrap::replies::TerminalKind::Other;
        let (mut s, query) = Session::start(rows, cols, Prompts::Shown(terminal));
        assert!(
            matches!(query.as_slice(), [Effect::ToTerminal(_)]),
            "{query:?}"
        );
        assert_eq!(s.typed(replies.to_vec()), []);
        s
    }

    #[test]
    fn a_terminal_without_prompts_is_asked_nothing_and_every_key_passes() {
        let (rows, cols) = size(24, 80);
        let (mut s, start) = Session::start(rows, cols, Prompts::Never);
        assert_eq!(start, []);
        // A program's own query gets its reply, split or whole, and an Esc
        // key reaches it at once.
        let (part, rest) = START_REPLIES.split_at(5);
        assert_eq!(s.typed(part.to_vec()), [Effect::ToProgram(part.to_vec())]);
        assert_eq!(s.typed(rest.to_vec()), [Effect::ToProgram(rest.to_vec())]);
        assert_eq!(
            s.typed(b"\x1b".to_vec()),
            [Effect::ToProgram(b"\x1b".to_vec())]
        );
    }

    /// A session whose terminal has an alternate screen.
    fn session(rows: u16, cols: u16) -> Session {
        session_answered(rows, cols, START_REPLIES)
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
    fn text_from_before_the_wrapper_stays_through_prompts_and_a_resize() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&[Effect::ToTerminal(b"earlier 1\r\nearlier 2\r\n".to_vec())]);
        term.apply(&s.program_output(b"$ ".to_vec()));
        let before = term.state();

        term.apply(&s.request(1, demo_request("demo-key"), 1));
        assert!(term.contents().contains("[y] Allow"));
        assert!(!term.contents().contains("earlier"));
        term.apply(&s.resize(made_up_size(24, 80)));
        seen(&mut s);
        seen(&mut s);
        term.apply(&s.typed(b"y".to_vec()));
        assert_eq!(term.state(), before);
        assert!(term.contents().starts_with("earlier 1\nearlier 2\n$"));
    }

    #[test]
    fn the_terminals_start_replies_choose_where_a_prompt_goes() {
        let no_alternate_screen = [b"\x1b[?1049;0$y", DRAWN_REPLY].concat();
        for (replies, on_alternate_screen) in [
            (START_REPLIES, true),
            (DRAWN_REPLY, false),
            (no_alternate_screen.as_slice(), false),
        ] {
            // Text from before the wrapper comes back only from the
            // alternate screen; a repaint over the main screen has only
            // the model's rows.
            let mut s = session_answered(24, 80, replies);
            let mut term = OuterTerminal::new();
            term.apply(&[Effect::ToTerminal(b"earlier\r\n".to_vec())]);
            term.apply(&s.program_output(b"$ ".to_vec()));
            term.apply(&s.request(1, demo_request("demo-key"), 1));
            assert!(term.contents().contains("[y] Allow"));
            // The prompt stands on a blank screen either way.
            assert!(!term.contents().contains("earlier"), "{replies:?}");
            seen(&mut s);
            term.apply(&s.typed(b"y".to_vec()));
            assert!(!term.contents().contains("[y] Allow"));
            assert_eq!(
                term.contents().starts_with("earlier\n$"),
                on_alternate_screen,
                "{replies:?}"
            );
        }
    }

    #[test]
    fn a_prompt_over_a_full_screen_program_stands_on_a_blank_screen() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"\x1b[?1049h\x1b[5;1Hprogram text".to_vec()));
        let before = term.state();
        term.apply(&s.request(1, demo_request("demo-key"), 1));
        assert!(term.contents().contains("[y] Allow"));
        assert!(!term.contents().contains("program text"));
        seen(&mut s);
        term.apply(&s.typed(b"y".to_vec()));
        assert_eq!(term.state(), before);
    }

    #[test]
    fn text_a_program_protected_does_not_stand_beside_a_prompt() {
        // SPA (`ESC V`) protects what follows from an erase; on the main
        // screen, a program can leave it on the alternate screen, which the
        // prompt then takes.
        for program in [
            &b"\x1b[?1049h\x1b[5;1H\x1bVframing\x1bW"[..],
            b"\x1b[?1049h\x1b[5;1H\x1bVframing\x1bW\x1b[?1049l$ ",
        ] {
            let mut s = session(24, 80);
            let mut term = OuterTerminal::new();
            term.apply(&s.program_output(program.to_vec()));
            let before = term.state();
            term.apply(&s.request(1, demo_request("demo-key"), 1));
            assert!(term.contents().contains("[y] Allow"));
            assert!(!term.contents().contains("framing"), "{program:?}");
            seen(&mut s);
            term.apply(&s.typed(b"y".to_vec()));
            assert_eq!(term.state(), before, "{program:?}");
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
        // vim or less: on the alternate screen, with a scroll region over
        // rows 2-5.
        let mut screen = b"\x1b[?1049h".to_vec();
        screen.extend((1..=24).flat_map(|row| format!("\x1b[{row};1Hrow {row}").into_bytes()));
        screen.extend_from_slice(b"\x1b[2;5r\x1b[3;1H");
        term.apply(&s.program_output(screen));
        let before = term.state();

        term.apply(&s.request(1, demo_request("demo-key"), 1));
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
            term.apply(&s.request(1, demo_request("demo-key"), 1));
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

        term.apply(&s.request(1, demo_request("demo-key"), 1));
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
        let prompt = terminal_bytes(&s.request(1, demo_request("demo-key"), 1));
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

        term.apply(&s.request(1, demo_request("demo-key"), 1));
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
        term.apply(&s.request(1, demo_request("m"), 1));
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
        term.apply(&s.request(1, demo_request("first"), 1));
        term.apply(&s.request(2, demo_request("second"), 2));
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
        s.request(1, demo_request("first"), 1);
        s.request(2, demo_request("second"), 2);
        seen(&mut s);
        // A resize redraws the prompt in the middle of a paste.
        assert_eq!(s.typed(b"\x1b[200~pasted".to_vec()), []);
        s.resize(made_up_size(30, 90));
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
        s.request(1, demo_request("demo@laptop"), 1);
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
        s.request(1, demo_request("demo@laptop"), 1);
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
        let shown = s.request(1, demo_request("demo@laptop"), 1);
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
        term.apply(&s.request(7, demo_request("m"), 7));
        assert!(term.contents().starts_with("sshure: a request is waiting"));
        seen(&mut s);
        // `y` cannot allow what is not shown, and goes nowhere.
        assert_eq!(s.typed(b"y".to_vec()), []);
        term.apply(&s.resize(made_up_size(24, 80)));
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
        s.request(7, demo_request("m"), 7);
        seen(&mut s);
        let effects = s.typed(b"n".to_vec());
        assert_eq!(refusal(&effects, 7), Some("refused at the prompt"));
    }

    /// The sizes the program's pty is given.
    fn program_sizes(effects: &[Effect]) -> Vec<TerminalSize> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::ResizeProgram(size) => Some(size.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_program_gets_a_size_from_during_prompts_when_it_is_let_go() {
        let mut s = session(24, 80);
        assert_eq!(
            program_sizes(&s.resize(made_up_size(25, 80))),
            [made_up_size(25, 80)]
        );
        s.request(1, demo_request("first"), 1);
        s.request(2, demo_request("second"), 2);
        seen(&mut s);
        assert_eq!(program_sizes(&s.resize(made_up_size(30, 90))), []);
        assert_eq!(program_sizes(&s.resize(made_up_size(28, 100))), []);
        seen(&mut s);
        seen(&mut s);
        // The next prompt keeps the program paused, and the size waits.
        assert_eq!(program_sizes(&s.typed(b"y".to_vec())), []);
        seen(&mut s);
        assert_eq!(
            program_sizes(&s.typed(b"n".to_vec())),
            [made_up_size(28, 100)]
        );
    }

    #[test]
    fn a_resize_that_makes_the_prompt_unfit_keeps_the_program_paused() {
        let mut s = session(24, 80);
        s.request(1, demo_request("m"), 1);
        assert_eq!(s.program_output(b"held".to_vec()), []);
        let effects = s.resize(made_up_size(3, 80));
        assert!(refusal(&effects, 1).is_none());
        assert!(!effects.contains(&Effect::ResumeOutput));
    }

    #[test]
    fn open_requests_are_refused_when_the_program_exits() {
        let mut s = session(24, 80);
        s.request(1, demo_request("a"), 1);
        s.request(2, demo_request("b"), 2);
        let effects = s.end("the wrapped program exited");
        assert_eq!(refusal(&effects, 1), Some("the wrapped program exited"));
        assert_eq!(refusal(&effects, 2), Some("the wrapped program exited"));
    }

    #[test]
    fn ending_during_a_prompt_restores_the_screen_and_shows_held_output() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.program_output(b"before".to_vec()));
        term.apply(&s.request(1, demo_request("first"), 1));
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
        term.apply(&s.request(1, demo_request("first"), 1));
        term.apply(&s.request(2, demo_request("second"), 2));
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
    fn a_key_the_terminal_sends_before_the_next_prompt_is_drawn_does_not_answer_it() {
        let mut s = session(24, 80);
        s.request(1, demo_request("first"), 1);
        s.request(2, demo_request("second"), 2);
        seen(&mut s);
        // The first prompt is withdrawn and the second drawn in its place;
        // a `y` the terminal sends before its reply to that drawing was
        // typed at the first prompt, and goes nowhere.
        s.client_gone(1);
        assert_eq!(s.typed(b"y".to_vec()), []);
        seen(&mut s);
        assert!(
            s.typed(b"y".to_vec())
                .contains(&Effect::Reply(2, Verdict::Allow))
        );
    }

    #[test]
    fn a_waiting_client_that_goes_away_is_never_shown() {
        let mut s = session(24, 80);
        let mut term = OuterTerminal::new();
        term.apply(&s.request(1, demo_request("first"), 1));
        s.request(2, demo_request("second"), 2);
        seen(&mut s);
        assert_eq!(s.client_gone(2), []);
        term.apply(&s.typed(b"y".to_vec()));
        assert!(!term.contents().contains("second"));
        assert_eq!(s.typed(b"y".to_vec()), [Effect::ToProgram(b"y".to_vec())]);
    }
}
