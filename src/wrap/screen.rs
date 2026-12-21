//! Escape sequences that put the screen model back on the outer terminal
//! after a prompt, and the terminal state sshure draws in.

use libghostty_vt::Terminal;
use libghostty_vt::fmt::{Extras, Format, Formatter};
use libghostty_vt::mode::Mode;
use libghostty_vt::screen::Screen;

/// The resets of `DRAWING_STATE` that leaving the alternate screen undoes:
/// the main screen has its own kitty keyboard flags (`Screen.zig`, line 75)
/// and gets back the cursor saved on entering, with its style, protection
/// and character set (`Screen.zig`, `SavedCursor`; libghostty-vt 1.1.0).
macro_rules! pen_state {
    () => {
        concat!(
            "\x1b[0m",        // SGR: default style
            "\x1b]8;;\x1b\\", // OSC 8: no hyperlink (SGR 0 leaves one open)
            "\x1b[0\"q",      // DECSCA: characters not protected (SGR 0 leaves it)
            "\x1b(B",         // SCS: G0 is ASCII
            "\x0f",           // LS0: G0 is in use
            "\x1b[=0;1u",     // kitty keyboard flags 0
        )
    };
}

/// Puts the outer terminal into the state sshure draws in, without changing
/// what the screen shows: cursor shown, default style, scroll region and
/// margins over the whole screen, positions counted from the screen's
/// corner, autowrap on, replace mode, ASCII character set, output shown at
/// once (no synchronized output) and replies in 7-bit controls; and typed
/// input as plain bytes: no mouse or focus reports, no bracketed paste,
/// kitty keyboard flags 0, no win32-input-mode.
///
/// Where each sequence is defined:
/// - xterm's "Control Sequences" document: DECTCEM, SGR, DECSTBM,
///   DECLRMM, DECOM, DECAWM, IRM, SCS `ESC ( B`, LS0, the mouse, focus and
///   bracketed-paste modes, and S7C1T (`ESC SP F`: the terminal sends its
///   replies with 7-bit controls).
/// - The kitty keyboard protocol: `CSI = flags ; 1 u` sets the current
///   flags without pushing.
/// - win32-input-mode (DEC mode 9001, every key as a Windows key event):
///   the libghostty-vt 1.1.0 `src/terminal/modes.zig` entry cites
///   Microsoft's "Improved keyboard handling in Conpty" spec. Whether
///   Windows Terminal honours it from a remote program is `[unverified]`.
/// - Synchronized output (DEC mode 2026): the "Synchronized Output"
///   terminal extension. A program sets it around a frame, and it would
///   hold back the prompt from the screen until the frame ended. Its older
///   form, `DCS = 1 s` to begin and `DCS = 2 s` to end, is the one st's
///   patch supports (comments on the extension's spec, christianparpart's
///   "Synchronized Output" gist); a terminal that does not know it drops
///   the DCS. libghostty-vt 1.1.0 does not track that form, so a frame a
///   program began with it is not begun again after a prompt.
///
/// S7C1T undoes a program's S8C1T: the prompt's device-attributes reply
/// must come as `ESC [ ? … c` for typed keys to answer it (`keys`).
/// libghostty-vt 1.1.0 does not track S8C1T (it does not honour 8-bit
/// controls, `src/terminal/parse_table.zig` line 261), so the formatter
/// cannot set it back and a program that set it gets 7-bit replies after
/// a prompt. Whether a terminal other than xterm honours S8C1T is
/// `[unverified]`.
///
/// The prompt is drawn after it, so a program's origin mode, scroll region
/// or line-drawing character set cannot move or garble the prompt. The
/// repaint starts with it too: the formatter writes back only the modes
/// that differ from their defaults (libghostty-vt 1.1.0
/// `src/terminal/formatter.zig`, line 419), so every mode sshure changes
/// must be at its default before the formatter runs. It also writes the
/// current kitty keyboard flags back (formatter.zig, line 835).
pub const DRAWING_STATE: &str = concat!(
    "\x1b[?25h", // DECTCEM: cursor shown
    pen_state!(),
    "\x1b[r",         // DECSTBM: scroll region over the whole screen
    "\x1b[?69l",      // DECLRMM off: no left and right margins
    "\x1b[?6l",       // DECOM off: positions count from the screen's corner
    "\x1b[?7h",       // DECAWM on: autowrap
    "\x1b[4l",        // IRM off: replace mode
    "\x1b[?9l",       // X10 mouse reports off
    "\x1b[?1000l",    // mouse button reports off
    "\x1b[?1002l",    // mouse drag reports off
    "\x1b[?1003l",    // mouse motion reports off
    "\x1b[?1004l",    // focus reports off
    "\x1b[?2004l",    // bracketed paste off
    "\x1b[?9001l",    // win32-input-mode off: keys as plain bytes, not Windows key events
    "\x1b[?2026l",    // synchronized output off: the terminal shows what is drawn
    "\x1bP=2s\x1b\\", // the same, in its older DCS form
    "\x1b F",         // S7C1T: replies use 7-bit controls
);

/// Hands the terminal back when the wrapper ends while the program still
/// runs (a stop signal, an error): the program is hung up with the pty and
/// cannot undo its own modes, so the wrapper writes `DRAWING_STATE`, which
/// also moves the cursor home (DECSTBM and DECOM do). Then, if `model` shows
/// the program on the alternate screen, it leaves it with xterm mode 1049,
/// which brings back the cursor saved on entering; on the main screen it
/// moves the cursor back to where the program left it.
pub fn release_from_program(model: &Terminal<'_>) -> Vec<u8> {
    let screen = model
        .active_screen()
        .expect("libghostty-vt reports the active screen");
    let back = if screen == Screen::Alternate {
        // Origin mode is saved with the cursor too, but resetting it would
        // move the cursor home.
        concat!("\x1b[?1049l", pen_state!()).to_owned()
    } else {
        let row = model.cursor_y().expect("libghostty-vt reports the cursor");
        let col = model.cursor_x().expect("libghostty-vt reports the cursor");
        format!("\x1b[{};{}H", row + 1, col + 1)
    };
    format!("{DRAWING_STATE}{back}").into_bytes()
}

/// Reproduces `model`'s screen on the outer terminal, which shows a prompt
/// over the same screen: contents, styles, cursor, modes, scroll region,
/// tab stops, character sets and keyboard modes.
///
/// The formatter separates rows with `\r\n` (formatter.zig, line 1325).
/// After `DRAWING_STATE` the scroll region is the whole screen, so these
/// line feeds cannot scroll a region the program set; the formatter
/// restores the region after the contents. A row that wrapped onto the next
/// is written without a line break, so the terminal wraps it again and it
/// stays one line for selection and rewrapping. The formatter writes the
/// modes before the contents (formatter.zig, line 411), so when the program
/// has turned autowrap off, the terminal would not wrap such a row; then
/// every row ends in a line break and a wrapped row comes back as two lines.
pub fn repaint(model: &Terminal<'_>) -> Vec<u8> {
    let autowrap = model
        .mode(Mode::WRAPAROUND)
        .expect("libghostty-vt reports DECAWM");
    let mut formatter = Formatter::new(model).expect("libghostty-vt makes a formatter");
    formatter
        .set_format(Format::Vt)
        .and_then(|f| f.set_unwrap(autowrap))
        .and_then(|f| f.set_trim(false))
        .and_then(|f| f.set_extras(EXTRAS))
        .expect("libghostty-vt takes the formatter options");
    // Erased from the corner down (ED 0), not with ED 2: at a shell prompt
    // marked with OSC 133, Ghostty first scrolls the screen into scrollback
    // on ED 2 (libghostty-vt 1.1.0 `src/terminal/Terminal.zig`,
    // `eraseDisplay`, `.complete`), which would keep a copy of the prompt.
    let mut out = format!("{DRAWING_STATE}\x1b[H\x1b[J").into_bytes();
    out.extend_from_slice(
        &formatter
            .format_alloc(None)
            .expect("libghostty-vt formats the screen"),
    );
    out
}

/// Everything the formatter can restore except the palette, which would
/// replace the user's colour theme with libghostty-vt's defaults, and the
/// working directory, which no prompt changes.
pub const EXTRAS: Extras = Extras::MODES
    .union(Extras::SCROLLING_REGION)
    .union(Extras::TABSTOPS)
    .union(Extras::KEYBOARD)
    .union(Extras::CURSOR)
    .union(Extras::STYLE)
    .union(Extras::HYPERLINK)
    .union(Extras::PROTECTION)
    .union(Extras::KITTY_KEYBOARD)
    .union(Extras::CHARSETS);

/// A model of a `rows` x `cols` screen. It keeps no scrollback: the repaint
/// uses only the screen. It has no pty write callback, so it answers no
/// queries (device attributes, cursor position); the outer terminal
/// answers them, and the program must get only those answers.
pub fn screen_model(rows: u16, cols: u16) -> Terminal<'static> {
    let mut model = Terminal::new(cols, rows).expect("libghostty-vt makes a terminal");
    model
        .set_scrollback_max_bytes(Some(0))
        .expect("libghostty-vt takes a scrollback limit");
    model
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// What tests compare: `EXTRAS` without the character sets. After
    /// `ESC ( B` libghostty-vt records G0 as ASCII, apart from its UTF-8
    /// default (libghostty-vt 1.1.0 `src/terminal/Screen.zig`, line 239), but
    /// prints both alike (`src/terminal/Terminal.zig`, lines 678, 1009, 1447,
    /// 2286). Tests check character sets by what they print.
    pub(in crate::wrap) const OBSERVED_EXTRAS: Extras = EXTRAS.difference(Extras::CHARSETS);

    /// Everything a program could notice about a terminal: the screen with
    /// its state, which rows wrapped, the cursor and the modes.
    #[derive(Debug, PartialEq)]
    struct Observed {
        screen: String,
        wrapped_rows_joined: String,
        cursor: (u16, u16, bool, bool),
        kitty_keyboard: u8,
        modes: Vec<(u16, bool)>,
    }

    /// `terminal` as libghostty-vt's formatter writes it in `format` with
    /// `extras`: rows that wrapped joined when `unwrap`, trailing blanks
    /// dropped when `trim`.
    pub(in crate::wrap) fn formatted(
        terminal: &Terminal<'_>,
        format: Format,
        extras: Extras,
        unwrap: bool,
        trim: bool,
    ) -> String {
        let mut formatter = Formatter::new(terminal).unwrap();
        formatter
            .set_format(format)
            .and_then(|f| f.set_unwrap(unwrap))
            .and_then(|f| f.set_trim(trim))
            .and_then(|f| f.set_extras(extras))
            .unwrap();
        String::from_utf8(formatter.format_alloc(None).unwrap().to_vec()).unwrap()
    }

    fn observe(t: &Terminal<'_>) -> Observed {
        let modes = [
            Mode::ORIGIN,
            Mode::INSERT,
            Mode::DECCKM,
            Mode::WRAPAROUND,
            Mode::CURSOR_VISIBLE,
            Mode::ALT_SCREEN_SAVE,
            Mode::NORMAL_MOUSE,
            Mode::SGR_MOUSE,
            Mode::BRACKETED_PASTE,
        ];
        Observed {
            screen: formatted(t, Format::Vt, OBSERVED_EXTRAS, false, false),
            wrapped_rows_joined: formatted(t, Format::Vt, OBSERVED_EXTRAS, true, false),
            cursor: (
                t.cursor_x().unwrap(),
                t.cursor_y().unwrap(),
                t.is_cursor_pending_wrap().unwrap(),
                t.is_cursor_visible().unwrap(),
            ),
            kitty_keyboard: t.kitty_keyboard_flags().unwrap().bits(),
            modes: modes
                .iter()
                .map(|m| (m.value(), t.mode(*m).unwrap()))
                .collect(),
        }
    }

    /// Feeds `program` to a model and to two terminals; one of them also
    /// gets a prompt and the repaint. Then both terminals get `then`, more
    /// program output. Returns what can be observed of the terminal that
    /// never saw a prompt, and of the one that did.
    fn run(program: &[u8], then: &[u8]) -> (Observed, Observed) {
        let mut model = screen_model(24, 80);
        let mut untouched = screen_model(24, 80);
        let mut prompted = screen_model(24, 80);
        for t in [&mut model, &mut untouched, &mut prompted] {
            t.vt_write(program);
        }
        prompted.vt_write(DRAWING_STATE.as_bytes());
        prompted.vt_write("\x1b[?25l\x1b[10;20H\x1b[0;1;36m╭─ sshure\x1b[0m".as_bytes());
        prompted.vt_write(&repaint(&model));
        untouched.vt_write(then);
        prompted.vt_write(then);
        (observe(&untouched), observe(&prompted))
    }

    #[track_caller]
    fn assert_restored(program: &[u8], then: &[u8]) {
        let (untouched, prompted) = run(program, then);
        assert_eq!(prompted, untouched);
    }

    #[test]
    fn text_styles_and_wide_characters() {
        assert_restored(
            "hello\r\n\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[48;5;200m bg \x1b[0m\r\n界 wide e\u{301}"
                .as_bytes(),
            b" more",
        );
    }

    #[test]
    fn an_open_hyperlink_is_kept_out_of_the_prompt_and_restored() {
        const OPEN: &str = "\x1b]8;;https://example.org/\x1b\\";
        let (untouched, mut prompted) = run(
            format!("plain {OPEN}linked").as_bytes(),
            b" more\x1b]8;;\x1b\\ after",
        );
        // The repaint reopens the link, and libghostty-vt gives the cells
        // written after it a new implicit link id, so its formatter writes
        // the link again between them. The id only decides which cells a
        // terminal underlines together on hover: the two runs count as one.
        let split = format!("linked{OPEN} more");
        for text in [&mut prompted.screen, &mut prompted.wrapped_rows_joined] {
            *text = text.replace(&split, "linked more");
        }
        assert_eq!(prompted, untouched);
    }

    #[test]
    fn character_protection_is_kept() {
        // DECSED (`CSI ? 2 J`) erases only the characters not protected.
        // The pen is restored; protection on cells already on screen is not
        // (`docs/DECISIONS.md`, "Fixes from review round 15").
        assert_restored(b"\x1b[1\"q", b"B\x1b[0\"qC\x1b[?2J");
    }

    #[test]
    fn a_wrapped_line_stays_one_line() {
        assert_restored("0123456789".repeat(10).as_bytes(), b" tail");
    }

    #[test]
    fn a_scroll_region_is_kept_and_still_scrolls() {
        assert_restored(
            b"top\x1b[2;5r\x1b[2;1Ha\r\nb\r\nc\r\nd\x1b[30;1Hbottom",
            b"\x1b[5;1H\nNEW\r\n\nNEWER",
        );
    }

    #[test]
    fn origin_mode_is_kept() {
        assert_restored(
            b"\x1b[3;10r\x1b[?6h\x1b[2;4Hx",
            b"y\x1b[1;1Hz\x1b[20;1Hclamped",
        );
    }

    #[test]
    fn the_alternate_screen_and_the_main_screen_under_it() {
        assert_restored(b"main text\x1b[?1049h\x1b[Halt text", b"!\x1b[?1049lback");
    }

    #[test]
    fn a_pending_wrap_is_kept() {
        assert_restored("y".repeat(80).as_bytes(), b"Z");
    }

    #[test]
    fn a_full_screen_does_not_scroll() {
        assert_restored("x".repeat(80 * 24).as_bytes(), b"");
    }

    #[test]
    fn the_line_drawing_character_set_is_kept() {
        assert_restored(b"\x1b(0", b"qqqx");
    }

    #[test]
    fn keyboard_and_mouse_modes_are_kept() {
        assert_restored(
            b"\x1b[>5u\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[?25l",
            b"",
        );
    }

    #[test]
    fn insert_mode_is_kept() {
        assert_restored(b"abcdef\x1b[4h", b"\x1b[1;1HXY");
    }

    #[test]
    fn the_saved_cursor_is_kept() {
        assert_restored(b"\x1b[5;5H\x1b7\x1b[1;1H", b"\x1b8S");
    }

    #[test]
    fn the_style_at_the_cursor_is_kept() {
        assert_restored(b"\x1b[4;35munderlined", b" still");
    }

    #[test]
    fn tab_stops_are_kept() {
        assert_restored(b"\x1b[3g\x1b[5G\x1bH\x1b[1G", b"\tT");
    }

    #[test]
    fn blank_cells_keep_their_background() {
        assert_restored(b"\x1b[44m\x1b[2K\x1b[0m", b"");
    }

    #[test]
    fn with_autowrap_off_a_wrapped_line_comes_back_as_two() {
        let long = "0123456789".repeat(10);
        let (untouched, prompted) = run(
            format!("{long}\x1b[?7l").as_bytes(),
            format!("\r\n{long}").as_bytes(),
        );
        assert_ne!(prompted.wrapped_rows_joined, untouched.wrapped_rows_joined);
        assert_eq!(
            Observed {
                wrapped_rows_joined: String::new(),
                ..prompted
            },
            Observed {
                wrapped_rows_joined: String::new(),
                ..untouched
            }
        );
    }
}
