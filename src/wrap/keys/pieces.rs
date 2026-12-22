//! Cutting the bytes read from the terminal into whole pieces: typed
//! characters, paste markers, the replies the wrapper's queries get, and
//! everything else. No I/O here; `super` decides where each piece goes.

use std::ops::Range;

use crate::wrap::replies::AlternateScreen;

/// Where `input` ends with an unfinished escape sequence that is not a
/// string: its last ESC, if `sequence_end` finds no end after it.
/// `input.len()` if it does not.
pub(super) fn unfinished_start(input: &[u8]) -> usize {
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
/// anything else is the Esc key alone. A read that ends in ESC alone is so
/// most likely the Esc key (as in vim), not the start of a sequence split
/// between reads: it is held, and the next read's first byte says which.
pub(super) fn sequence_end(input: &[u8]) -> Option<usize> {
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

/// What one piece of input from the terminal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Piece {
    /// A typed character.
    Char(char),
    /// A control character, an escape sequence or a string: never an
    /// answer.
    Other,
    /// A bracketed paste marker: `CSI 200 ~` starts a paste, `CSI 201 ~`
    /// ends it.
    PasteMarker { starts: bool },
    /// A Primary Device Attributes reply (`CSI ?` parameters `c`), to the
    /// start query, a prompt's `PROMPT_DRAWN_QUERY` or the program.
    DeviceAttributes,
    /// DECRPM, `CSI ? mode ; Ps $ y`, for mode 1049. The screen is free
    /// when `Ps` is 2 (reset): the terminal has an alternate screen and is
    /// on its main one. 1 (set) means it is on the alternate screen already
    /// (something started the wrapper there), and leaving it after a
    /// prompt would take the program's screen away; 0 (not recognized), 3
    /// and 4 (permanently set or reset) mean it cannot switch.
    AlternateScreenReport(AlternateScreen),
}

/// `input` cut into whole pieces, each with its byte range, by vte's parse.
/// Bytes vte drops without a piece (an overlong CSI) go with the piece
/// after them. A string sequence still open at the end is one last
/// `Piece::Other`: the parse starts afresh with each read, so a string a
/// key began (Alt with `]`, `P`, `X`, `^` or `_` sends the bytes that start
/// one) cannot swallow later keys. A terminal sends a string only as a
/// whole reply to a query.
pub(super) fn pieces_of(input: &[u8]) -> Vec<(Range<usize>, Piece)> {
    let mut found = FoundPieces::default();
    let mut parser = vte::Parser::new();
    for (at, &byte) in input.iter().enumerate() {
        found.end = at + 1;
        parser.advance(&mut found, &[byte]);
    }
    if found.start < input.len() {
        found.pieces.push((found.start..input.len(), Piece::Other));
    }
    found.pieces
}

/// What a whole escape sequence (`sequence_end`) is, as one piece: vte
/// reads `ESC O` and the key after it as two.
pub(super) fn whole_piece(sequence: &[u8]) -> Piece {
    match pieces_of(sequence).as_slice() {
        [(_, piece)] => *piece,
        _ => Piece::Other,
    }
}

/// The pieces vte's parse found so far, and the bytes read after the last.
#[derive(Default)]
struct FoundPieces {
    pieces: Vec<(Range<usize>, Piece)>,
    start: usize,
    end: usize,
}

impl FoundPieces {
    fn found(&mut self, piece: Piece) {
        self.pieces.push((self.start..self.end, piece));
        self.start = self.end;
    }
}

/// Whether `params` has no subparameters (no `:`).
fn plain(params: &vte::Params) -> bool {
    params.iter().all(|param| param.len() == 1)
}

impl vte::Perform for FoundPieces {
    fn print(&mut self, c: char) {
        self.found(Piece::Char(c));
    }

    fn execute(&mut self, _byte: u8) {
        self.found(Piece::Other);
    }

    fn csi_dispatch(&mut self, params: &vte::Params, intermediates: &[u8], _: bool, action: char) {
        let first = params.iter().next();
        // Replies only with plain parameters (digits and `;`): a colon's
        // subparameters make it some other sequence.
        let piece = match (action, intermediates, first) {
            ('~', [], Some([200])) => Piece::PasteMarker { starts: true },
            ('~', [], Some([201])) => Piece::PasteMarker { starts: false },
            ('c', b"?", _) if plain(params) => Piece::DeviceAttributes,
            ('y', b"?$", Some([1049])) if plain(params) && params.len() == 2 => {
                Piece::AlternateScreenReport(if params.iter().nth(1) == Some(&[2]) {
                    AlternateScreen::Free
                } else {
                    AlternateScreen::NotFree
                })
            }
            _ => Piece::Other,
        };
        self.found(piece);
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.found(Piece::Other);
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.found(Piece::Other);
    }

    // A DCS is one piece, from its start to its end (`unhook`).
    fn unhook(&mut self) {
        self.found(Piece::Other);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_ends_at_its_final_byte_or_before_a_byte_that_cannot_go_on() {
        assert_eq!(sequence_end(b"\x1b[1;5Ax"), Some(6));
        assert_eq!(sequence_end(b"\x1bOAx"), Some(3));
        assert_eq!(sequence_end(b"\x1b[1\x03x"), Some(3));
        assert_eq!(sequence_end(b"\x1b[1;"), None);
        assert_eq!(sequence_end(b"\x1bO"), None);
    }
}
