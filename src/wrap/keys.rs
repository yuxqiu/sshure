//! Which typed input answers a prompt. No I/O here.
//!
//! Every read from the terminal passes through [`TerminalInput`], with or
//! without a prompt up: a paste can start before a prompt appears and end
//! during it, and only a type that saw its start knows that the rest is
//! pasted.
//!
//! While a prompt is up the terminal sends input in one known form: the
//! prompt is drawn after `screen::DRAWING_STATE` (no mouse or focus reports,
//! kitty keyboard flags 0) and `PROMPT_INPUT` (bracketed paste on). A typed
//! key then arrives as its plain bytes, or as one escape sequence for keys
//! like the arrows, and pasted text arrives between `CSI 200 ~` and
//! `CSI 201 ~` (xterm "Control Sequences", bracketed paste mode).

/// Turns bracketed paste on while a prompt is up, so a paste can never pass
/// for typed keys. `screen::DRAWING_STATE` turns it back off before the
/// repaint restores the program's setting.
pub const PROMPT_INPUT: &str = "\x1b[?2004h";

/// Sent after every drawing of a prompt: Primary Device Attributes (DA1,
/// `CSI c`, xterm "Control Sequences"), which every terminal answers. A
/// terminal handles what it reads in order, so its reply (`CSI ? … c`)
/// comes after it has taken in the whole prompt. Keys read before the reply
/// were typed before the prompt could be seen, and never answer it.
pub const PROMPT_DRAWN_QUERY: &str = "\x1b[c";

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

/// Where the unfinished end of the last read went.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum UnfinishedWent {
    /// To the program, or there is none: the rest follows it there. This
    /// includes a sequence whose start reached the program before a reply
    /// fell due.
    #[default]
    ToProgram,
    /// Held back while a drawn reply is due, for the program: the read that
    /// finishes it may hold the reply and be dropped, which would leave the
    /// program half a sequence that the next key typed would end. It goes
    /// with the next read that reaches the program.
    HeldBack,
    /// To a prompt, or dropped with its read: the rest is dropped too, so
    /// it never reaches the program as typed text (`OA` of an Up arrow).
    Withheld,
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

/// Reads everything typed or pasted into the terminal, with or without a
/// prompt up. A paste can span many reads, and an escape sequence can be
/// split between two, so both carry over from one read to the next.
#[derive(Default)]
pub struct TerminalInput {
    /// The end of the last read when it stopped inside an escape sequence
    /// other than a string; it is read again in front of the next read.
    unfinished: Vec<u8>,
    /// Where `unfinished` went: the program gets the rest of a sequence
    /// only if it got, or will get, its start.
    unfinished_went: UnfinishedWent,
    paste: Paste,
    /// How many prompts were drawn whose reply to `PROMPT_DRAWN_QUERY` has
    /// not come yet. The terminal answers queries in order, so the next
    /// replies are theirs, and keys answer only after the last.
    drawn_replies_pending: u32,
}

impl TerminalInput {
    /// One read with a prompt up: the answer it gives, if any. The read
    /// never reaches the program, so a paste still going on at its end is
    /// dropped to the end.
    pub fn take_under_prompt(&mut self, read: &[u8]) -> Option<Answer> {
        // What was held back is the prompt's now, like the read.
        let read = self.parse(read);
        self.withhold_unfinished();
        self.paste = if read.in_paste {
            Paste::Dropped
        } else {
            Paste::None
        };
        if self.drawn_replies_pending > 0 {
            return None;
        }
        read.answer
    }

    /// One read with no prompt up: the bytes the program gets (empty when
    /// none). The read goes to the program, unless it belongs
    /// to a paste whose start the program did not get. That paste is
    /// dropped to its end, and the read that ends it is dropped whole, with
    /// any keys typed after the end in the same read. A read holding the
    /// reply to a prompt's `PROMPT_DRAWN_QUERY` that came after the prompt
    /// was taken down is dropped whole too.
    ///
    /// `program_brackets_pastes` is whether the program has bracketed paste
    /// on. When it has not, the terminal marks no pastes for it, so a start
    /// marker (typed by hand, say) begins no paste here; a paste begun under
    /// a prompt is still dropped to its end.
    pub fn take_passing(&mut self, read: &[u8], program_brackets_pastes: bool) -> Vec<u8> {
        let dropped = self.paste == Paste::Dropped;
        let carried = self.unfinished.clone();
        let went = std::mem::take(&mut self.unfinished_went);
        let parsed = self.parse(read);
        let mut bytes = match went {
            UnfinishedWent::ToProgram => read.to_vec(),
            UnfinishedWent::HeldBack => [carried.as_slice(), read].concat(),
            // The bytes that finish the withheld sequence go with it.
            UnfinishedWent::Withheld if parsed.esc_key_before => read.to_vec(),
            UnfinishedWent::Withheld => {
                let input = [carried.as_slice(), read].concat();
                match sequence_end(&input) {
                    Some(end) => read[end.saturating_sub(carried.len())..].to_vec(),
                    None => {
                        self.withhold_unfinished();
                        return Vec::new();
                    }
                }
            }
        };
        let read = parsed;
        let late_reply = read.held_due_reply;
        self.paste = match (read.in_paste, dropped || late_reply) {
            (false, _) => Paste::None,
            (true, true) => Paste::Dropped,
            (true, false) if program_brackets_pastes => Paste::ReachingProgram,
            (true, false) => Paste::None,
        };
        if dropped || late_reply {
            // An Esc key held back while the reply was due is a key of its
            // own, typed before the read that is dropped: it still reaches
            // the program.
            self.withhold_unfinished();
            return if read.esc_key_before && !dropped && went == UnfinishedWent::HeldBack {
                carried
            } else {
                Vec::new()
            };
        }
        // `unfinished` and `bytes` both end where the stream ends. Only a
        // sequence that starts within `bytes` is held back: one whose start
        // an earlier read already gave the program goes on to it.
        if self.drawn_replies_pending > 0
            && !self.unfinished.is_empty()
            && self.unfinished.len() <= bytes.len()
        {
            bytes.truncate(bytes.len() - self.unfinished.len());
            self.unfinished_went = UnfinishedWent::HeldBack;
        }
        bytes
    }

    /// The unfinished end of the read just parsed did not reach the
    /// program, so neither does the rest of its sequence.
    fn withhold_unfinished(&mut self) {
        self.unfinished_went = if self.unfinished.is_empty() {
            UnfinishedWent::ToProgram
        } else {
            UnfinishedWent::Withheld
        };
    }

    /// A prompt is drawn, ending in `PROMPT_DRAWN_QUERY`. True if the
    /// program has the start of a paste the prompt will drop the rest of: it
    /// must then get the end marker (`PASTE_END`), so that it does not take
    /// later keys as pasted.
    #[must_use = "the program may need the paste end marker"]
    pub fn prompt_shown(&mut self) -> bool {
        self.drawn_replies_pending += 1;
        let reaching_program = self.paste == Paste::ReachingProgram;
        if reaching_program {
            self.paste = Paste::Dropped;
        }
        reaching_program
    }

    /// What one read holds. A read holding a paste marker never answers; otherwise it
    /// answers only when it is exactly one key, `y`/`Y` or `n`/`N`. A paste
    /// that the terminal did not mark (it began before bracketed paste was
    /// on) arrives as one longer read, so it does not answer either.
    ///
    /// The replies to `PROMPT_DRAWN_QUERY` it holds are counted off those
    /// still due.
    ///
    /// A string sequence (OSC, DCS, SOS, PM, APC) ends with its read. A
    /// terminal sends one only as a whole reply to a query, but Alt with `]`,
    /// `P`, `X`, `^` or `_` sends the bytes that start one; carried over, it
    /// would swallow every later key until a string terminator.
    fn parse(&mut self, read: &[u8]) -> ParsedRead {
        let mut carried = std::mem::take(&mut self.unfinished);
        // A read that ended in ESC alone was most likely the Esc key (as in
        // vim), not the start of a sequence split between reads: kept only
        // when the next read's first byte goes on with a sequence that
        // `sequence_end` reads as unfinished, so the next key is read alone.
        let continues = |&first: &u8| sequence_end(&[0x1b, first]).is_none();
        let esc_key_before = carried == [0x1b] && !read.first().is_some_and(continues);
        if esc_key_before {
            carried.clear();
        }
        let input = [carried.as_slice(), read].concat();
        let (complete, unfinished) = input.split_at(unfinished_start(&input));
        let mut keys = ReadKeys {
            in_paste: self.paste != Paste::None,
            ..ReadKeys::default()
        };
        vte::Parser::new().advance(&mut keys, complete);
        self.unfinished = unfinished.to_vec();
        let answer = match keys.typed.as_slice() {
            _ if keys.held_paste_marker => None,
            // A key started at the end of the read: more than one key.
            _ if !self.unfinished.is_empty() => None,
            [Key::Char(c)] if c.eq_ignore_ascii_case(&ALLOW_KEY) => Some(Answer::Yes),
            [Key::Char(c)] if c.eq_ignore_ascii_case(&REFUSE_KEY) => Some(Answer::No),
            _ => None,
        };
        let held_due_reply = self.drawn_replies_pending > 0 && keys.drawn_replies > 0;
        self.drawn_replies_pending = self
            .drawn_replies_pending
            .saturating_sub(keys.drawn_replies);
        ParsedRead {
            answer,
            in_paste: keys.in_paste,
            held_due_reply,
            esc_key_before,
        }
    }
}

/// One read from the terminal, parsed.
struct ParsedRead {
    /// The answer it gives as typed keys, if any.
    answer: Option<Answer>,
    /// It ends inside a paste.
    in_paste: bool,
    /// It holds a reply to `PROMPT_DRAWN_QUERY` that was still due; `answer`
    /// counts only the keys after the last reply.
    held_due_reply: bool,
    /// The read before it ended in an Esc key, carried to this read and
    /// let go as a key of its own (not parsed with this read).
    esc_key_before: bool,
}

/// Where `input` ends with an unfinished escape sequence that is not a
/// string: its last ESC, if `sequence_end` finds no end after it.
/// `input.len()` if it does not.
fn unfinished_start(input: &[u8]) -> usize {
    input
        .iter()
        .rposition(|&b| b == 0x1b)
        .filter(|&esc| sequence_end(&input[esc..]).is_none())
        .unwrap_or(input.len())
}

/// Where the escape sequence at the start of `input` ends (the index after
/// its last byte), or `None` if `input` ends first: `ESC [` then parameter
/// and intermediate bytes (0x20 to 0x3F) up to a final byte (0x40 to 0x7E,
/// ECMA-48 5.4), a byte outside those ending it before that byte; SS3
/// (`ESC O`) and one more byte, as keypad keys in application mode and
/// some function keys send it (xterm "Control Sequences", PC-Style
/// Function Keys), such as `ESC O y` for keypad 9; an ESC followed by
/// anything else is the Esc key alone.
fn sequence_end(input: &[u8]) -> Option<usize> {
    match input {
        [0x1b, b'[', rest @ ..] => {
            let end = rest.iter().position(|b| !(0x20..=0x3f).contains(b))?;
            let ends_with_final = (0x40..=0x7e).contains(&rest[end]);
            Some(2 + end + usize::from(ends_with_final))
        }
        [0x1b, b'O', _, ..] => Some(3),
        [0x1b, b'O'] | [0x1b] => None,
        _ => Some(1),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Key {
    Char(char),
    /// A control character or an escape sequence: never an answer.
    Other,
}

/// The keys one read held outside pastes.
#[derive(Default)]
struct ReadKeys {
    typed: Vec<Key>,
    in_paste: bool,
    /// It held a paste marker, which keeps the read from answering, keys
    /// after a reply to `PROMPT_DRAWN_QUERY` included.
    held_paste_marker: bool,
    drawn_replies: u32,
}

impl ReadKeys {
    fn key(&mut self, key: Key) {
        if !self.in_paste {
            self.typed.push(key);
        }
    }
}

impl vte::Perform for ReadKeys {
    fn print(&mut self, c: char) {
        self.key(Key::Char(c));
    }

    fn execute(&mut self, _byte: u8) {
        self.key(Key::Other);
    }

    fn csi_dispatch(&mut self, params: &vte::Params, intermediates: &[u8], _: bool, action: char) {
        let paste_marker = match (action, intermediates, params.iter().next()) {
            ('~', [], Some([200])) => Some(true),
            ('~', [], Some([201])) => Some(false),
            _ => None,
        };
        match paste_marker {
            Some(starts) => {
                self.in_paste = starts;
                self.held_paste_marker = true;
            }
            // A Primary Device Attributes reply (`CSI ?` parameters `c`):
            // keys before it were typed before the terminal had the drawing
            // it answers, and only those after it count.
            None if action == 'c' && intermediates == b"?" => {
                self.drawn_replies += 1;
                self.typed.clear();
            }
            None => self.key(Key::Other),
        }
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.key(Key::Other);
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.key(Key::Other);
    }

    fn hook(&mut self, _: &vte::Params, _: &[u8], _: bool, _: char) {
        self.key(Key::Other);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The answers `reads` give under a prompt the terminal has shown.
    fn answers(reads: &[&[u8]]) -> Vec<Option<Answer>> {
        let mut keys = TerminalInput::default();
        reads
            .iter()
            .map(|read| keys.take_under_prompt(read))
            .collect()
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
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_under_prompt(b"y"), None);
        assert_eq!(keys.take_under_prompt(DRAWN_REPLY), None);
        assert_eq!(keys.take_under_prompt(b"y"), Some(Answer::Yes));
        // Each drawing waits for its own reply.
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_under_prompt(b"n"), None);
        assert_eq!(keys.take_under_prompt(DRAWN_REPLY), None);
        assert_eq!(keys.take_under_prompt(b"n"), Some(Answer::No));
        // A key after the reply in the same read answers; one before it
        // does not.
        assert!(!keys.prompt_shown());
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()),
            Some(Answer::Yes)
        );
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_under_prompt(&[b"y", DRAWN_REPLY].concat()), None);
    }

    #[test]
    fn keys_wait_for_the_reply_to_the_latest_drawing() {
        // A prompt is drawn and, before the terminal replies, taken down and
        // another drawn: the first reply is for the drawing that is gone.
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()), None);
        assert_eq!(keys.take_under_prompt(b"y"), None);
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, b"y"].concat()),
            Some(Answer::Yes)
        );
        // Both replies in one read: keys after the second answer.
        assert!(!keys.prompt_shown());
        assert!(!keys.prompt_shown());
        assert_eq!(
            keys.take_under_prompt(&[DRAWN_REPLY, DRAWN_REPLY, b"n"].concat()),
            Some(Answer::No)
        );
    }

    #[test]
    fn a_reply_that_comes_after_the_prompt_went_away_is_not_typed() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        // A program's own query gets its reply.
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), DRAWN_REPLY.to_vec());
        // Every late reply is dropped, one per drawing.
        assert!(!keys.prompt_shown());
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), DRAWN_REPLY.to_vec());
    }

    #[test]
    fn a_paste_marker_keeps_its_read_from_answering_after_a_reply() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        let read = [b"\x1b[201~", DRAWN_REPLY, b"y"].concat();
        assert_eq!(keys.take_under_prompt(&read), None);
        // The reply counted: a key typed now answers.
        assert_eq!(keys.take_under_prompt(b"y"), Some(Answer::Yes));
    }

    #[test]
    fn a_paste_that_starts_in_a_dropped_late_reply_is_dropped_to_its_end() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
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
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        let (start, end) = DRAWN_REPLY.split_at(7);
        assert_eq!(keys.take_passing(start, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(end, false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(b"y", false), b"y".to_vec());
    }

    #[test]
    fn the_rest_of_a_sequence_whose_start_a_prompt_took_never_reaches_the_program() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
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
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        let late_reply_and_start = [DRAWN_REPLY, b"\x1b[1"].concat();
        assert_eq!(
            keys.take_passing(&late_reply_and_start, false),
            Vec::<u8>::new()
        );
        assert_eq!(keys.take_passing(b";5Ax", false), b"x".to_vec());
    }

    #[test]
    fn a_sequence_ends_at_its_final_byte_or_before_a_byte_that_cannot_go_on() {
        assert_eq!(sequence_end(b"\x1b[1;5Ax"), Some(6));
        assert_eq!(sequence_end(b"\x1bOAx"), Some(3));
        assert_eq!(sequence_end(b"\x1b[1\x03x"), Some(3));
        assert_eq!(sequence_end(b"\x1b[1;"), None);
        assert_eq!(sequence_end(b"\x1bO"), None);
    }

    #[test]
    fn a_read_ending_inside_a_sequence_does_not_answer() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), Vec::<u8>::new());
        assert_eq!(keys.take_under_prompt(b"y\x1b["), None);
    }

    #[test]
    fn an_esc_key_held_back_survives_the_late_reply_after_it() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_passing(b"\x1b", false), Vec::<u8>::new());
        assert_eq!(keys.take_passing(DRAWN_REPLY, false), b"\x1b".to_vec());
        assert_eq!(keys.take_passing(b"y", false), b"y".to_vec());
    }

    #[test]
    fn a_sequence_held_back_reaches_the_program_whole() {
        let mut keys = TerminalInput::default();
        assert!(!keys.prompt_shown());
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
        let mut keys = TerminalInput::default();
        assert_eq!(keys.take_passing(b"\x1b[", false), b"\x1b[".to_vec());
        assert!(!keys.prompt_shown());
        assert_eq!(keys.take_passing(b"1", false), b"1".to_vec());
        assert_eq!(keys.take_passing(b";5A", false), b";5A".to_vec());
    }

    #[test]
    fn without_bracketed_paste_a_start_marker_begins_no_paste() {
        let mut keys = TerminalInput::default();
        assert_eq!(
            keys.take_passing(b"\x1b[200~", false),
            b"\x1b[200~".to_vec()
        );
        assert!(
            !keys.prompt_shown(),
            "a paste was taken to reach the program"
        );
        let mut keys = TerminalInput::default();
        assert_eq!(keys.take_passing(b"\x1b[200~", true), b"\x1b[200~".to_vec());
        assert!(keys.prompt_shown());
    }
}
