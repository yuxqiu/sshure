//! Which typed input answers a prompt. No I/O here.
//!
//! Every read from the terminal passes through [`TerminalInput`], with or
//! without a prompt up: a paste can start before a prompt appears and end
//! during it, and only a type that saw its start knows that the rest is
//! pasted.
//!
//! It also takes the terminal's replies to the queries the wrapper sends
//! (`replies`: the start query from `DueReplies::start`, whether the
//! terminal's alternate screen is free, and each prompt's
//! `PROMPT_DRAWN_QUERY`), and counts them off in `replies::DueReplies`;
//! the program never gets them.
//!
//! While a prompt is up the terminal sends input in one known form: the
//! prompt is drawn after `screen::PromptScreen::drawing_state` (no mouse or
//! focus reports, kitty keyboard flags 0) and `PROMPT_INPUT` (bracketed
//! paste on). A typed key then arrives as its plain bytes, or as one escape
//! sequence for keys like the arrows, and pasted text arrives between
//! `CSI 200 ~` and `CSI 201 ~` (xterm "Control Sequences", bracketed paste
//! mode).

use std::ops::Range;

use super::replies::{AlternateScreen, DrawnQuery, DueReplies, DueReply};

mod pieces;
use pieces::{Piece, pieces_of, sequence_end, unfinished_start, whole_piece};

/// Turns bracketed paste on while a prompt is up, so a paste can never pass
/// for typed keys. Taking the prompt down sets the program's setting back
/// (`screen::PromptScreen::take_down`).
pub const PROMPT_INPUT: &str = "\x1b[?2004h";

/// The end marker of a bracketed paste (xterm "Control Sequences").
pub const PASTE_END: &[u8] = b"\x1b[201~";

/// The key that allows a request; the prompt shows it, and it answers in
/// either case.
pub const ALLOW_KEY: char = 'y';
/// The key that refuses a request, as `ALLOW_KEY`.
pub const REFUSE_KEY: char = 'n';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}

/// The end of the last read when it stopped inside an escape sequence
/// other than a string (`sequence_end`). It is read again in front of the
/// next read, which finishes it or holds it again.
struct Held {
    bytes: Vec<u8>,
    route: HeldRoute,
}

/// Where a held sequence goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldRoute {
    /// Its bytes so far reached the program, which gets the rest with no
    /// prompt up, whatever else the read that has it holds. A read with no
    /// reply due goes to the program at once, open end included: the
    /// program puts a key split between reads together itself, and an Esc
    /// key alone reaches it without waiting for the next key.
    Sent,
    /// Held back for the program while a reply is due: the read that
    /// finishes it may hold that reply and be dropped. The program gets it
    /// whole with no prompt up.
    Program,
    /// Its start went nowhere (to a prompt, or with a dropped read), so its
    /// rest does too: never `OA` of an Up arrow as typed text.
    Nowhere,
}

/// A paste in progress, and whether its start reached the program.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Paste {
    #[default]
    None,
    /// The program has its start and gets the rest.
    ReachingProgram,
    /// The program does not have its start (a prompt dropped it, or the
    /// program was sent its end): the rest is dropped too, so pasted text
    /// never reaches the program as typed keys, `\r` and all.
    Dropped,
}

/// What the wrapper is doing when a read comes.
#[derive(Clone, Copy)]
enum Taking {
    /// No prompt is up. `program_brackets_pastes` is whether the program
    /// has bracketed paste on.
    Passing { program_brackets_pastes: bool },
    /// A prompt is up (the read may answer it) or the program is gone:
    /// the read never reaches the program.
    Withheld,
}

/// Reads everything typed or pasted into the terminal, with or without a
/// prompt up. A paste can span many reads, and an escape sequence can be
/// split between two, so both carry over from one read to the next.
///
/// Each take counts the terminal's replies off `replies`, the replies it
/// owes the wrapper: keys answer a prompt only once no prompt's reply is
/// due. In a terminal without prompts everything read is the program's.
#[derive(Default)]
pub struct TerminalInput {
    held: Option<Held>,
    paste: Paste,
}

impl TerminalInput {
    /// One read after the program is gone: its replies are counted off,
    /// and the rest, which nothing is left to take, is dropped.
    pub fn take_after_end(&mut self, replies: &mut DueReplies, read: &[u8]) {
        self.take(replies, read, Taking::Withheld);
    }

    /// One read with a prompt up: the answer it gives, if any. The read
    /// never reaches the program, so a paste still going on at its end is
    /// dropped to the end.
    pub fn take_under_prompt(&mut self, replies: &mut DueReplies, read: &[u8]) -> Option<Answer> {
        let (_, read) = self.take(replies, read, Taking::Withheld);
        // Keys answer only once no prompt's reply is due.
        (!replies.prompt_reply_due())
            .then(|| read.answer())
            .flatten()
    }

    /// One read with no prompt up: the bytes the program gets (empty when
    /// none). The read goes to the program, unless it belongs to a paste
    /// whose start the program did not get. That paste is dropped to its
    /// end, and the read that ends it is dropped whole, with any keys typed
    /// after the end in the same read. A read holding the reply to a
    /// prompt's `PROMPT_DRAWN_QUERY` that came after the prompt was taken
    /// down is dropped whole too. The replies to the start query never
    /// reach the program; the rest of their read goes on.
    ///
    /// `program_brackets_pastes` is whether the program has bracketed paste
    /// on. When it has not, the terminal marks no pastes for it, so a start
    /// marker (typed by hand, say) begins no paste here; a paste begun under
    /// a prompt is still dropped to its end.
    pub fn take_passing(
        &mut self,
        replies: &mut DueReplies,
        read: &[u8],
        program_brackets_pastes: bool,
    ) -> Vec<u8> {
        let (to_program, _) = self.take(
            replies,
            read,
            Taking::Passing {
                program_brackets_pastes,
            },
        );
        to_program
    }

    /// A prompt is drawn: the reply to its query is now due
    /// (`DueReplies::prompt_drawn`), and a paste reaching the program
    /// cannot go on through it. When the program has the start of one, it
    /// must get the end marker (`PASTE_END`), so that it does not take
    /// later keys as pasted; the rest of the paste, a sequence held open in
    /// it included, goes nowhere.
    #[must_use = "the prompt needs its query, and the program may need the paste end marker"]
    pub fn prompt_drawn(&mut self, replies: &mut DueReplies) -> PromptDrawn {
        let paste_end_to_program = self.paste == Paste::ReachingProgram;
        if paste_end_to_program {
            self.paste = Paste::Dropped;
            if let Some(held) = &mut self.held {
                held.route = HeldRoute::Nowhere;
            }
        }
        let (query, alternate_screen) = replies.prompt_drawn();
        PromptDrawn {
            query,
            alternate_screen,
            paste_end_to_program,
        }
    }

    /// Takes one read: cuts it into whole pieces, counting off the replies
    /// among them (`Read::cut`), and sends each piece where `Routes` says.
    /// Returns what the program gets (nothing unless `taking` is
    /// `Passing`) and the cut read; `replies` holds the replies still due.
    fn take(&mut self, replies: &mut DueReplies, read: &[u8], taking: Taking) -> (Vec<u8>, Read) {
        let paste_dropped = self.paste == Paste::Dropped;
        let read = Read::cut(self.held.take(), read, self.paste != Paste::None, replies);
        let routes = Routes::for_read(taking, paste_dropped || read.has_prompt_drawn_reply());
        let mut to_program = Vec::new();
        for piece in &read.pieces {
            to_program.extend_from_slice(routes.to_program(piece, &read));
        }
        // A paste going on at the end goes on to the program only if its
        // start did; without bracketed paste on in the program the terminal
        // marks no pastes for it, so a start marker begins none.
        self.paste = match taking {
            _ if !read.in_paste_at_end => Paste::None,
            Taking::Passing {
                program_brackets_pastes,
            } if routes == Routes::ToProgram => {
                if program_brackets_pastes {
                    Paste::ReachingProgram
                } else {
                    Paste::None
                }
            }
            _ => Paste::Dropped,
        };
        self.held = routes
            .hold(&read, replies.any_due())
            .map(|(held, sent_now)| {
                to_program.extend_from_slice(sent_now);
                held
            });
        (to_program, read)
    }
}

/// What drawing a prompt gives (`TerminalInput::prompt_drawn`).
pub struct PromptDrawn {
    /// The query the prompt's drawing ends in, whose reply is now due.
    pub query: DrawnQuery,
    /// Whether the terminal's alternate screen is free for the prompt.
    pub alternate_screen: AlternateScreen,
    /// The program has the start of a paste, and must get `PASTE_END`.
    pub paste_end_to_program: bool,
}

/// Where the pieces of one read go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Routes {
    /// A prompt is up, or the program is gone: nothing reaches the program.
    Nowhere,
    /// No prompt is up, but the read is dropped (a paste the program did
    /// not get the start of, or a late reply): only the rest of a sequence
    /// whose start went to the program reaches it.
    HeldOnly,
    /// No prompt is up: the read goes to the program.
    ToProgram,
}

impl Routes {
    /// The routes of a read taken while `taking`, `dropped` or not.
    fn for_read(taking: Taking, dropped: bool) -> Self {
        match taking {
            Taking::Passing { .. } if dropped => Routes::HeldOnly,
            Taking::Passing { .. } => Routes::ToProgram,
            Taking::Withheld => Routes::Nowhere,
        }
    }

    /// Where a sequence in this read goes, given the bytes held from the
    /// read before (`carried`) when it is the sequence they began: where
    /// they went, unless nothing reaches the program now; a sequence
    /// beginning here goes to the program only when the read does.
    fn sequence_route(self, carried: Option<Carried>) -> HeldRoute {
        match (carried, self) {
            (_, Routes::Nowhere) => HeldRoute::Nowhere,
            (Some(carried), _) => carried.route,
            (None, Routes::ToProgram) => HeldRoute::Program,
            (None, Routes::HeldOnly) => HeldRoute::Nowhere,
        }
    }

    /// The bytes of `piece` the program gets. A reply to the wrapper's own
    /// query goes nowhere; any other piece goes by `sequence_route`, less
    /// the held bytes already sent.
    fn to_program<'a>(self, piece: &ReadPiece, read: &'a Read) -> &'a [u8] {
        let carried = read.carried_sequence(piece);
        let range = match (self.sequence_route(carried), carried) {
            _ if piece.reply.is_some() => 0..0,
            (HeldRoute::Sent, Some(carried)) => carried.len..piece.range.end,
            (HeldRoute::Program, _) => piece.range.clone(),
            _ => 0..0,
        };
        &read.bytes[range]
    }

    /// The escape sequence still open at the end of `read`, held for the
    /// next read, and the bytes of it the program gets now. With no reply
    /// due (`reply_due`) a sequence for the program goes to it at once.
    fn hold(self, read: &Read, reply_due: bool) -> Option<(Held, &[u8])> {
        let open = &read.bytes[read.unfinished_at..];
        if open.is_empty() {
            return None;
        }
        // The sequence the held bytes began goes on, or one begins here.
        let carried = read.carried.filter(|_| read.unfinished_at == 0);
        let route = self.sequence_route(carried);
        let sent_now = match (route, carried) {
            (HeldRoute::Sent, Some(carried)) => &read.bytes[carried.len..],
            _ => &[][..],
        };
        let (route, sent_now) = if route == HeldRoute::Program && !reply_due {
            (HeldRoute::Sent, open)
        } else {
            (route, sent_now)
        };
        let held = Held {
            bytes: open.to_vec(),
            route,
        };
        Some((held, sent_now))
    }
}

/// One read with the bytes held from the read before in front, cut into
/// whole pieces.
struct Read {
    bytes: Vec<u8>,
    /// The bytes held from the read before, at the front of `bytes`.
    carried: Option<Carried>,
    /// Every byte of `bytes` before `unfinished_at`, in order.
    pieces: Vec<ReadPiece>,
    /// Where an escape sequence still open at the end begins
    /// (`bytes.len()` with none).
    unfinished_at: usize,
    /// It ends inside a paste.
    in_paste_at_end: bool,
}

/// The bytes a read carries in front from the read before.
#[derive(Clone, Copy)]
struct Carried {
    /// How many there are.
    len: usize,
    /// Where they went.
    route: HeldRoute,
}

/// One piece of a read.
struct ReadPiece {
    piece: Piece,
    range: Range<usize>,
    /// It is pasted text (between paste markers).
    pasted: bool,
    /// The reply to one of the wrapper's queries it is, if it is one.
    reply: Option<OwnReply>,
}

/// A reply to one of the wrapper's own queries, counted off `DueReplies`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnReply {
    /// A reply to the start query: its DA1 reply, or the mode 1049 report
    /// it asked for.
    StartQuery,
    /// The DA1 reply to a prompt's `PROMPT_DRAWN_QUERY`.
    PromptDrawn,
}

impl Read {
    /// Puts `held` in front of `read` and cuts the whole into pieces. The
    /// sequence `held` began, once `read` finishes it, is one piece; a
    /// string sequence (OSC, DCS, SOS, PM, APC) ends with its read
    /// (`pieces_of`); an escape sequence still open at the end is left
    /// over. `in_paste` is whether a paste is going on before it. The
    /// replies to the wrapper's queries among the pieces are counted off
    /// `replies` in order.
    fn cut(held: Option<Held>, read: &[u8], mut in_paste: bool, replies: &mut DueReplies) -> Self {
        let (held_bytes, carried) = match held {
            Some(held) => {
                let carried = Carried {
                    len: held.bytes.len(),
                    route: held.route,
                };
                (held.bytes, Some(carried))
            }
            None => (Vec::new(), None),
        };
        let bytes = [held_bytes.as_slice(), read].concat();
        let held_end = match carried {
            Some(_) => sequence_end(&bytes),
            None => Some(0),
        };
        let mut pieces = Vec::new();
        let unfinished_at = match held_end {
            // The held sequence goes on past this read too.
            None => 0,
            Some(held_end) => {
                let unfinished_at = held_end + unfinished_start(&bytes[held_end..]);
                let held_piece =
                    (held_end > 0).then(|| (0..held_end, whole_piece(&bytes[..held_end])));
                let read_pieces = pieces_of(&bytes[held_end..unfinished_at])
                    .into_iter()
                    .map(|(range, piece)| (held_end + range.start..held_end + range.end, piece));
                for (range, piece) in held_piece.into_iter().chain(read_pieces) {
                    if let Piece::PasteMarker { starts } = piece {
                        in_paste = starts;
                    }
                    let reply = match piece {
                        Piece::DeviceAttributes => {
                            replies.device_attributes_reply().map(|reply| match reply {
                                DueReply::PromptDrawn => OwnReply::PromptDrawn,
                                DueReply::Start { .. } => OwnReply::StartQuery,
                            })
                        }
                        Piece::AlternateScreenReport(report) => replies
                            .alternate_screen_report(report)
                            .then_some(OwnReply::StartQuery),
                        _ => None,
                    };
                    pieces.push(ReadPiece {
                        piece,
                        pasted: in_paste && !matches!(piece, Piece::PasteMarker { .. }),
                        reply,
                        range,
                    });
                }
                unfinished_at
            }
        };
        Read {
            bytes,
            carried,
            pieces,
            unfinished_at,
            in_paste_at_end: in_paste,
        }
    }

    /// Whether it holds the reply to a prompt's `PROMPT_DRAWN_QUERY`.
    fn has_prompt_drawn_reply(&self) -> bool {
        self.pieces
            .iter()
            .any(|piece| piece.reply == Some(OwnReply::PromptDrawn))
    }

    /// The bytes held from the read before, if `piece` is the sequence
    /// they began (it starts among them).
    fn carried_sequence(&self, piece: &ReadPiece) -> Option<Carried> {
        self.carried
            .filter(|carried| piece.range.start < carried.len)
    }

    /// The answer this read gives at a prompt whose reply is no longer
    /// due. A read holding a paste marker never answers; otherwise it
    /// answers only when its typed keys after its last Primary Device
    /// Attributes reply (keys before it were typed before the terminal had
    /// the drawing it answers) are exactly one, `y`/`Y` or `n`/`N`, and no
    /// key starts at its end. A paste that the terminal did not mark (it
    /// began before bracketed paste was on) arrives as one longer read, so
    /// it does not answer either.
    fn answer(&self) -> Option<Answer> {
        if self.unfinished_at < self.bytes.len() {
            return None;
        }
        let mut typed = Vec::new();
        for piece in &self.pieces {
            match piece.piece {
                Piece::PasteMarker { .. } => return None,
                Piece::DeviceAttributes => typed.clear(),
                // An Esc key alone at the end of the read before is that
                // read's key, not one of this read's.
                _ if piece.reply.is_some()
                    || piece.pasted
                    || self
                        .carried_sequence(piece)
                        .is_some_and(|carried| piece.range.end <= carried.len) => {}
                key => typed.push(key),
            }
        }
        match typed.as_slice() {
            [Piece::Char(c)] if c.eq_ignore_ascii_case(&ALLOW_KEY) => Some(Answer::Yes),
            [Piece::Char(c)] if c.eq_ignore_ascii_case(&REFUSE_KEY) => Some(Answer::No),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::wrap::replies::{Prompts, TerminalKind};

    /// What a terminal with an alternate screen sends back for
    /// the start query (libghostty-vt's answer for 1049, then xterm's DA1).
    pub(in crate::wrap) const START_REPLIES: &[u8] = b"\x1b[?1049;2$y\x1b[?64;1;2;6;9;15;18;21;22c";

    /// A terminal's input with the replies it owes, as `Session` holds
    /// them.
    struct Input {
        input: TerminalInput,
        replies: DueReplies,
    }

    impl Input {
        fn new(prompts: Prompts) -> Self {
            Self {
                input: TerminalInput::default(),
                replies: DueReplies::start(prompts).0,
            }
        }

        fn take_passing(&mut self, read: &[u8], program_brackets_pastes: bool) -> Vec<u8> {
            self.input
                .take_passing(&mut self.replies, read, program_brackets_pastes)
        }

        fn take_under_prompt(&mut self, read: &[u8]) -> Option<Answer> {
            self.input.take_under_prompt(&mut self.replies, read)
        }

        fn take_after_end(&mut self, read: &[u8]) {
            self.input.take_after_end(&mut self.replies, read);
        }

        fn reply_due(&self) -> bool {
            self.replies.any_due()
        }

        /// A prompt is drawn, as `Session` draws one.
        fn prompt_shown(&mut self) -> PromptDrawn {
            self.input.prompt_drawn(&mut self.replies)
        }

        /// A prompt is drawn with no paste reaching the program, which
        /// the tests that are not about pastes all have.
        fn draw_prompt(&mut self) {
            assert!(!self.prompt_shown().paste_end_to_program);
        }
    }

    /// The input of a terminal that was just sent the start query.
    fn queried_input() -> Input {
        Input::new(Prompts::Shown(TerminalKind::Other))
    }

    /// The input of a terminal that has answered the start query.
    fn started_input() -> Input {
        let mut input = queried_input();
        assert_eq!(input.take_passing(START_REPLIES, false), Vec::<u8>::new());
        input
    }

    /// The answers `reads` give under a prompt the terminal has shown.
    fn answers(reads: &[&[u8]]) -> Vec<Option<Answer>> {
        let mut keys = started_input();
        reads
            .iter()
            .map(|read| keys.take_under_prompt(read))
            .collect()
    }

    /// Whether a terminal that sends `reads` after the start query has an
    /// alternate screen, and what of them the program gets.
    fn after_start(reads: &[&[u8]]) -> (bool, Vec<u8>) {
        let mut input = queried_input();
        let to_program = reads
            .iter()
            .flat_map(|read| input.take_passing(read, false))
            .collect();
        (
            input.prompt_shown().alternate_screen == AlternateScreen::Free,
            to_program,
        )
    }

    #[test]
    fn the_start_replies_say_whether_the_alternate_screen_is_free() {
        const DA1: &[u8] = DRAWN_REPLY;
        for (report, free) in [
            (&b"\x1b[?1049;1$y"[..], false),
            (b"\x1b[?1049;2$y", true),
            (b"\x1b[?1049;0$y", false),
            (b"\x1b[?1049;3$y", false),
            (b"\x1b[?1049;4$y", false),
            (b"", false),
        ] {
            assert_eq!(
                after_start(&[report, DA1]),
                (free, Vec::new()),
                "{report:?}"
            );
            assert_eq!(
                after_start(&[&[report, DA1].concat()]),
                (free, Vec::new()),
                "{report:?}"
            );
        }
        // Taken to have one until the DA1 reply comes.
        assert_eq!(after_start(&[b"\x1b[?1049;0$y"]), (true, Vec::new()));
        // Split between reads.
        assert_eq!(
            after_start(&[b"\x1b[?1049;", b"0$y\x1b[?6", b"4c"]),
            (false, Vec::new())
        );
        // Keys typed around the replies are the program's, in reads of
        // their own or in the replies' reads.
        assert_eq!(
            after_start(&[b"a", START_REPLIES, b"b"]),
            (true, b"ab".to_vec())
        );
        assert_eq!(
            after_start(&[b"a\x1b[?1049;2$yb\x1b[?6", b"2cls\r"]),
            (true, b"abls\r".to_vec())
        );
        // A program's own reply after the start's DA1 reply, in its read,
        // reaches it.
        assert_eq!(
            after_start(&[&[START_REPLIES, DA1].concat()]),
            (true, DA1.to_vec())
        );
    }

    #[test]
    fn only_the_start_replies_are_kept_from_the_program() {
        for (sequence, is_reply) in [
            (&b"\x1b[?62;22c"[..], true),
            (b"\x1b[?c", true),
            (b"\x1b[?1049;2$y", true),
            (b"\x1b[?1049;0$y", true),
            (b"\x1b[c", false),
            (b"\x1b[>1;10;0c", false),
            (b"\x1b[?1048;2$y", false),
            (b"\x1b[1049;2$y", false),
            (b"\x1b[?1;2R", false),
            (b"\x1b[?62:1c", false),
            (b"\x1b[?1049$y", false),
            (b"\x1b[?1049;2:1$y", false),
        ] {
            let to_program = queried_input().take_passing(sequence, false);
            assert_eq!(to_program.is_empty(), is_reply, "{sequence:?}");
        }
    }

    #[test]
    fn after_the_start_replies_a_programs_own_mode_report_reaches_it() {
        let mut input = started_input();
        assert_eq!(
            input.take_passing(b"\x1b[?1049;1$y", false),
            b"\x1b[?1049;1$y".to_vec()
        );
        assert_eq!(input.take_passing(DRAWN_REPLY, false), DRAWN_REPLY.to_vec());
        assert!(input.prompt_shown().alternate_screen == AlternateScreen::Free);
        // In the start replies' own read too.
        let own_report = b"\x1b[?1049;1$y";
        assert_eq!(
            after_start(&[&[START_REPLIES, own_report].concat()]),
            (true, own_report.to_vec())
        );
    }

    #[test]
    fn a_prompt_drawn_before_the_start_replies_waits_for_its_own() {
        let mut input = queried_input();
        input.draw_prompt();
        assert_eq!(input.take_under_prompt(START_REPLIES), None);
        assert_eq!(input.take_under_prompt(b"y"), None);
        assert_eq!(input.take_under_prompt(DRAWN_REPLY), None);
        assert_eq!(input.take_under_prompt(b"y"), Some(Answer::Yes));
    }

    #[test]
    fn after_the_end_reads_count_off_the_replies_due() {
        let mut input = queried_input();
        assert!(input.reply_due());
        input.take_after_end(b"typed");
        assert!(input.reply_due());
        input.take_after_end(&[b"x", START_REPLIES, b"y"].concat());
        assert!(!input.reply_due());
        let shown = input.prompt_shown();
        assert!(input.reply_due(), "{}", shown.query.as_str());
        input.take_after_end(b"\x1b[?62;22c");
        assert!(!input.reply_due());
        assert!(!Input::new(Prompts::Never).reply_due());
    }

    #[test]
    fn a_single_y_or_n_answers() {
        assert_eq!(answers(&[b"y"]), [Some(Answer::Yes)]);
        assert_eq!(answers(&[b"Y"]), [Some(Answer::Yes)]);
        assert_eq!(answers(&[b"n"]), [Some(Answer::No)]);
        assert_eq!(answers(&[b"N"]), [Some(Answer::No)]);
    }

    #[test]
    fn other_keys_and_longer_reads_do_not_answer() {
        assert_eq!(
            answers(&[b"x", b"yes", b"\r", b"\x1b[A", b"\x03"]),
            [None; 5]
        );
        // A kitty-encoded `y`, sent before the flags were reset.
        assert_eq!(answers(&[b"\x1b[121u"]), [None]);
    }

    #[test]
    fn a_paste_never_answers() {
        assert_eq!(answers(&[b"\x1b[200~y\x1b[201~"]), [None]);
        assert_eq!(
            answers(&[b"\x1b[200~", b"y", b"\x1b[201~", b"y"]),
            [None, None, None, Some(Answer::Yes)]
        );
        // A read holding a paste marker never answers, even with a key
        // after the paste's end: a terminal that let a marker through inside
        // pasted text would otherwise make the text after it count as typed.
        assert_eq!(answers(&[b"\x1b[200~y\x1b[201~n"]), [None]);
        assert_eq!(answers(&[b"\x1b[201~y"]), [None]);
    }

    #[test]
    fn a_paste_marker_split_between_reads_still_counts() {
        assert_eq!(
            answers(&[b"\x1b[20", b"0~", b"y", b"\x1b[201", b"~", b"n"]),
            [None, None, None, None, None, Some(Answer::No)]
        );
    }

    #[test]
    fn a_key_that_starts_a_string_sequence_leaves_the_next_key_typed() {
        // Alt-] and Alt-P, Alt-X, Alt-^, Alt-_ send ESC and that character.
        for alt in [b"\x1b]", b"\x1bP", b"\x1bX", b"\x1b^", b"\x1b_"] {
            assert_eq!(answers(&[alt, b"y"]), [None, Some(Answer::Yes)], "{alt:?}");
        }
        // A whole reply to a query, in one read, is not a key.
        assert_eq!(
            answers(&[b"\x1b]11;rgb:0/0/0\x1b\\", b"n"]),
            [None, Some(Answer::No)]
        );
    }

    #[test]
    fn the_esc_key_before_an_answer_does_not_swallow_it() {
        assert_eq!(answers(&[b"\x1b", b"y"]), [None, Some(Answer::Yes)]);
        // A sequence split after its ESC still counts as one key.
        assert_eq!(
            answers(&[b"\x1b", b"[A", b"n"]),
            [None, None, Some(Answer::No)]
        );
    }

    #[test]
    fn a_keypad_key_split_between_reads_is_not_an_answer() {
        // Keypad 9 in application keypad mode sends ESC O y.
        assert_eq!(
            answers(&[b"\x1bO", b"y", b"y"]),
            [None, None, Some(Answer::Yes)]
        );
        assert_eq!(
            answers(&[b"\x1b", b"O", b"y", b"y"]),
            [None, None, None, Some(Answer::Yes)]
        );
    }

    /// A Primary Device Attributes reply, as xterm sends it.
    pub(in crate::wrap) const DRAWN_REPLY: &[u8] = b"\x1b[?64;1;2;6;9;15;18;21;22c";

    #[test]
    fn keys_answer_only_after_the_terminal_shows_the_prompt() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_under_prompt(b"y"), None);
        assert_eq!(keys.take_under_prompt(DRAWN_REPLY), None);
        assert_eq!(keys.take_under_prompt(b"y"), Some(Answer::Yes));
        // Each drawing waits for its own reply.
        keys.draw_prompt();
        assert_eq!(keys.take_under_prompt(b"n"), None);
        assert_eq!(keys.take_under_prompt(DRAWN_REPLY), None);
        assert_eq!(keys.take_under_prompt(b"n"), Some(Answer::No));
        // A key after the reply in the same read answers; one before it
        // does not.
        keys.draw_prompt();
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()),
            Some(Answer::Yes)
        );
        keys.draw_prompt();
        assert_eq!(keys.take_under_prompt(&[b"y", DRAWN_REPLY].concat()), None);
    }

    #[test]
    fn keys_wait_for_the_reply_to_the_latest_drawing() {
        // A prompt is drawn and, before the terminal replies, taken down and
        // another drawn: the first reply is for the drawing that is gone.
        let mut keys = started_input();
        keys.draw_prompt();
        keys.draw_prompt();
        assert_eq!(keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()), None);
        assert_eq!(keys.take_under_prompt(b"y"), None);
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()),
            Some(Answer::Yes)
        );
        // Both replies in one read: keys after the second answer.
        keys.draw_prompt();
        keys.draw_prompt();
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, DRAWN_REPLY, b"n"].concat()),
            Some(Answer::No)
        );
    }

    #[test]
    fn a_reply_that_comes_after_the_prompt_went_away_is_not_typed() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        // A program's own query gets its reply.
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), DRAWN_REPLY.to_vec());
        // Every late reply is dropped, one per drawing.
        keys.draw_prompt();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), DRAWN_REPLY.to_vec());
    }

    #[test]
    fn a_paste_marker_keeps_its_read_from_answering_after_a_reply() {
        let mut keys = started_input();
        keys.draw_prompt();
        let read = [b"\x1b[201~", DRAWN_REPLY, b"y"].concat();
        assert_eq!(keys.take_under_prompt(&read), None);
        // The reply counted: a key typed now answers.
        assert_eq!(keys.take_under_prompt(b"y"), Some(Answer::Yes));
    }

    #[test]
    fn a_paste_that_starts_in_a_dropped_late_reply_is_dropped_to_its_end() {
        let mut keys = started_input();
        keys.draw_prompt();
        let read = [DRAWN_REPLY, b"\x1b[200~echo a\r"].concat();
        assert_eq!(keys.take_passing(&read, true), Vec::<u8>::new());
        assert_eq!(
            keys.take_passing(b"rm x\r\x1b[201~", true),
            Vec::<u8>::new()
        );
        assert_eq!(keys.take_passing(b"ls", true), b"ls".to_vec());
    }

    #[test]
    fn a_late_reply_split_between_reads_leaves_the_program_no_half_sequence() {
        let mut keys = started_input();
        keys.draw_prompt();
        let (start, end) = DRAWN_REPLY.split_at(7);
        assert_eq!(keys.take_passing(start, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(end, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(b"y", false), b"y".to_vec());
    }

    #[test]
    fn the_rest_of_a_sequence_whose_start_a_prompt_took_never_reaches_the_program() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        // `n` answers, and an Up arrow (`ESC O A`) starts in the same read.
        assert_eq!(keys.take_under_prompt(b"n\x1bO"), None);
        assert_eq!(keys.take_passing(b"Ax", false), b"x".to_vec());
        // Split over three reads, the start under the prompt.
        assert_eq!(keys.take_under_prompt(b"\x1b["), None);
        assert_eq!(keys.take_passing(b"1;", false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(b"5Ax", false), b"x".to_vec());
    }

    #[test]
    fn the_rest_of_a_sequence_whose_start_was_dropped_never_reaches_the_program() {
        let mut keys = started_input();
        keys.draw_prompt();
        let late_reply_and_start = [DRAWN_REPLY, b"\x1b[1"].concat();
        assert_eq!(
            keys.take_passing(&late_reply_and_start, false),
            Vec::<u8>::new()
        );
        assert_eq!(keys.take_passing(b";5Ax", false), b"x".to_vec());
    }

    #[test]
    fn a_late_reply_does_not_take_the_rest_of_a_sequence_the_program_began() {
        let mut keys = started_input();
        // Ctrl-Up split between reads, its start given to the program
        // before a prompt went up and was taken down unseen.
        assert_eq!(keys.take_passing(b"\x1b[1", false), b"\x1b[1".to_vec());
        keys.draw_prompt();
        let late = [b";5A", DRAWN_REPLY].concat();
        assert_eq!(keys.take_passing(&late, false), b";5A".to_vec());
        assert_eq!(keys.take_passing(b"x", false), b"x".to_vec());
    }

    #[test]
    fn a_read_ending_inside_a_sequence_does_not_answer() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_under_prompt(b"y\x1b["), None);
    }

    #[test]
    fn an_esc_key_held_back_survives_the_late_reply_after_it() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(b"\x1b", false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), b"\x1b".to_vec());
        assert_eq!(keys.take_passing(b"y", false), b"y".to_vec());
    }

    #[test]
    fn a_sequence_held_back_reaches_the_program_whole() {
        let mut keys = started_input();
        keys.draw_prompt();
        assert_eq!(keys.take_passing(b"ab\x1b[1", false), b"ab".to_vec());
        assert_eq!(keys.take_passing(b";5A", false), b"\x1b[1;5A".to_vec());
        // An Esc key held back still reaches the program.
        assert_eq!(keys.take_passing(b"\x1b", false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(b"y", false), b"\x1by".to_vec());
        // With no reply due, nothing is held back.
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(b"\x1b[1", false), b"\x1b[1".to_vec());
    }

    #[test]
    fn a_sequence_whose_start_reached_the_program_is_not_sent_again() {
        let mut keys = started_input();
        assert_eq!(keys.take_passing(b"\x1b[", false), b"\x1b[".to_vec());
        keys.draw_prompt();
        assert_eq!(keys.take_passing(b"1", false), b"1".to_vec());
        assert_eq!(keys.take_passing(b";5A", false), b";5A".to_vec());
    }

    #[test]
    fn without_bracketed_paste_a_start_marker_begins_no_paste() {
        let mut keys = started_input();
        assert_eq!(
            keys.take_passing(b"\x1b[200~", false),
            b"\x1b[200~".to_vec()
        );
        assert!(
            !keys.prompt_shown().paste_end_to_program,
            "a paste was taken to reach the program"
        );
        let mut keys = started_input();
        assert_eq!(keys.take_passing(b"\x1b[200~", true), b"\x1b[200~".to_vec());
        assert!(keys.prompt_shown().paste_end_to_program);
    }
}
