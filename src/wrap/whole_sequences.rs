//! Cuts the program's output so that the terminal only ever receives whole
//! escape sequences and whole characters.
//!
//! The wrapper draws its prompt between two writes of program output. If the
//! last write ended inside an escape sequence (a read from the pty can stop
//! anywhere), the prompt's own bytes would land inside that sequence. Holding
//! back the unfinished tail until the rest arrives means every gap between
//! writes is a safe place to draw.

/// Records whether the byte just parsed finished a character or a sequence.
#[derive(Default)]
struct BoundaryFlag {
    finished: bool,
    /// An escape sequence has started (at an ESC) and not yet ended. vte
    /// keeps its own state private, and it runs C0 controls met inside a
    /// CSI or escape sequence without ending it (vte 0.15.0 `src/lib.rs`,
    /// `advance_csi_entry` and the states after it), so `execute` alone does
    /// not say a sequence is finished.
    in_sequence: bool,
}

impl BoundaryFlag {
    fn sequence_ended(&mut self) {
        self.finished = true;
        self.in_sequence = false;
    }
}

impl vte::Perform for BoundaryFlag {
    fn print(&mut self, _c: char) {
        self.sequence_ended();
    }
    fn execute(&mut self, byte: u8) {
        // CAN and SUB cancel any sequence; other controls finish only
        // themselves.
        if matches!(byte, CANCEL | SUBSTITUTE) || !self.in_sequence {
            self.sequence_ended();
        }
    }
    fn csi_dispatch(&mut self, _: &vte::Params, _: &[u8], _: bool, _: char) {
        self.sequence_ended();
    }
    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.sequence_ended();
    }
    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.sequence_ended();
    }
    // `hook` and `put` are left out on purpose: they happen inside a DCS
    // string, which is only finished at `unhook`.
    fn unhook(&mut self) {
        self.sequence_ended();
    }
}

/// The most program output held back while it ends inside a sequence. A bound
/// on the wrapper's memory against a program that opens a string and never
/// ends it (`printf '\e]'; cat /dev/zero`), not a limit terminals set: it is
/// 16 times the 1 MiB that libghostty-vt 1.1.0 keeps of a DCS string
/// (`src/terminal/dcs.zig`, `max_bytes`), to leave room for inline images
/// sent as one OSC.
const MAX_HELD_BYTES: usize = 16 * 1024 * 1024;

/// CAN, which ends any escape sequence or string where it stands (ECMA-48
/// 8.3.6; vte 0.15.0 and libghostty-vt 1.1.0 `parse_table.zig`, "anywhere").
const CANCEL: u8 = 0x18;

/// SUB, which ends any escape sequence or string as CAN does (vte 0.15.0
/// `src/lib.rs`, libghostty-vt 1.1.0 `parse_table.zig`, "anywhere").
const SUBSTITUTE: u8 = 0x1a;

/// Splits a byte stream at the end of its last finished character or escape
/// sequence. A sequence the parser drops without dispatching (an overlong
/// CSI) is released with the next character or sequence that finishes. A
/// sequence still open past `MAX_HELD_BYTES` is released with CAN after it,
/// which ends it in the terminal; the program's later bytes of it then show
/// as text.
#[derive(Default)]
pub struct WholeSequences {
    parser: vte::Parser,
    boundary: BoundaryFlag,
    unfinished: Vec<u8>,
}

impl WholeSequences {
    /// Takes the next bytes of the stream and returns everything up to the
    /// last point where nothing was left unfinished. The rest is kept and
    /// returned by a later call once it is finished.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.unfinished.extend_from_slice(bytes);
        let already_parsed = self.unfinished.len() - bytes.len();
        let mut end_of_whole = 0;
        for (offset, &byte) in bytes.iter().enumerate() {
            // One byte at a time: `advance` on a longer slice can consume a
            // trailing partial UTF-8 character together with finished ones.
            self.parser.advance(&mut self.boundary, &[byte]);
            if byte == 0x1b {
                self.boundary.in_sequence = true;
            }
            // An OSC or DCS ended by ESC is dispatched at the ESC, which also
            // starts the next escape sequence (the `\` of ST, or any other),
            // so no sequence is finished there.
            let finished = std::mem::take(&mut self.boundary.finished);
            if finished && byte != 0x1b {
                end_of_whole = already_parsed + offset + 1;
            }
        }
        if self.unfinished.len() - end_of_whole > MAX_HELD_BYTES {
            self.parser.advance(&mut self.boundary, &[CANCEL]);
            self.boundary = BoundaryFlag::default();
            let mut released = std::mem::take(&mut self.unfinished);
            released.push(CANCEL);
            return released;
        }
        let tail = self.unfinished.split_off(end_of_whole);
        std::mem::replace(&mut self.unfinished, tail)
    }
}

#[cfg(test)]
mod tests {
    use super::{CANCEL, MAX_HELD_BYTES, WholeSequences};

    #[test]
    fn a_string_that_never_ends_is_cancelled_past_the_limit() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"ok\x1b]0;"), b"ok");
        let filler = vec![b'x'; MAX_HELD_BYTES / 2];
        assert_eq!(split.push(&filler), b"");
        let released = split.push(&filler);
        assert_eq!(released.len(), 4 + 2 * filler.len() + 1);
        assert!(released.starts_with(b"\x1b]0;x"));
        assert_eq!(released.last(), Some(&CANCEL));
        // The cancelled string is over: what follows is released at once.
        assert_eq!(split.push(b"x\x1b[31m"), b"x\x1b[31m");
    }

    #[test]
    fn a_string_ended_by_esc_holds_the_sequence_that_esc_starts() {
        let mut split = WholeSequences::default();
        // vte ends the title at the ESC of `ESC [`; the CSI is unfinished.
        assert_eq!(split.push(b"\x1b]0;title\x1b[3"), b"");
        assert_eq!(split.push(b"1mred"), b"\x1b]0;title\x1b[31mred");
    }

    #[test]
    fn plain_text_passes_through() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"hello\r\n"), b"hello\r\n");
    }

    #[test]
    fn a_csi_split_across_reads_is_released_whole() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"ab\x1b[3"), b"ab");
        assert_eq!(split.push(b"1mc"), b"\x1b[31mc");
    }

    #[test]
    fn a_utf8_character_split_across_reads_is_released_whole() {
        let mut split = WholeSequences::default();
        let e_acute = "é".as_bytes();
        assert_eq!(split.push(&[b'x', e_acute[0]]), b"x");
        assert_eq!(split.push(&e_acute[1..]), e_acute);
    }

    #[test]
    fn an_osc_is_held_until_its_terminator() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"\x1b]0;tit"), b"");
        assert_eq!(split.push(b"le\x07"), b"\x1b]0;title\x07");
    }

    #[test]
    fn a_dcs_is_held_until_its_end() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"\x1bPq#0"), b"");
        assert_eq!(split.push(b"\x1b\\z"), b"\x1bPq#0\x1b\\z");
    }

    #[test]
    fn a_string_terminator_split_after_its_esc_is_held() {
        let mut split = WholeSequences::default();
        assert_eq!(split.push(b"\x1b]0;title\x1b"), b"");
        assert_eq!(split.push(b"\\"), b"\x1b]0;title\x1b\\");
    }

    #[test]
    fn a_control_character_inside_a_csi_does_not_finish_it() {
        let mut split = WholeSequences::default();
        // vte, like xterm, runs a C0 control met inside a CSI and goes on
        // with the CSI.
        assert_eq!(split.push(b"a\x1b[3"), b"a");
        assert_eq!(split.push(b"\n"), b"");
        assert_eq!(split.push(b"1mb"), b"\x1b[3\n1mb");
    }
}
