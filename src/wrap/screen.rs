//! Where a prompt is drawn and how it is taken down again, the terminal
//! state sshure draws in, and handing the terminal back when the wrapper
//! ends.

use libghostty_vt::Terminal;
use libghostty_vt::fmt::{Extras, Format, Formatter};
use libghostty_vt::mode::{Kind, Mode};
use libghostty_vt::screen::Screen;

use super::replies::AlternateScreen;

/// The resets of `full_drawing_state` that leaving the alternate screen undoes:
/// the main screen has its own kitty keyboard flags (`Screen.zig`, line 75)
/// and gets back the cursor saved on entering, with its style, protection
/// and character set (`Screen.zig`, `SavedCursor`; libghostty-vt 1.1.0).
const PEN_STATE: &str = concat!(
    "\x1b[0m",        // SGR: default style
    "\x1b]8;;\x1b\\", // OSC 8: no hyperlink (SGR 0 leaves one open)
    // DECSCA 1 then 0: the screen's protection is DEC's, so an erase clears
    // characters a program protected with SPA (`ESC V`) too (xterm 413
    // `util.c` `do_erase_display`; libghostty-vt 1.1.0 `Terminal.zig`
    // `setProtectedMode`, `eraseDisplay`); then characters are not
    // protected (SGR 0 leaves it).
    "\x1b[1\"q",
    "\x1b[0\"q",
    "\x1b(B",     // SCS: G0 is ASCII
    "\x0f",       // LS0: G0 is in use
    "\x1b[=0;1u", // kitty keyboard flags 0
);

/// The modes sshure draws in, and whether each is on. Leaving the
/// alternate screen sets each back as the program had it (`take_down`).
/// The bindings name no constant for win32-input-mode, which
/// libghostty-vt 1.1.0 tracks (`src/terminal/modes.zig`).
const DRAWING_MODES: [(Mode, bool); 13] = [
    (Mode::CURSOR_VISIBLE, true),     // DECTCEM: cursor shown
    (Mode::LEFT_RIGHT_MARGIN, false), // DECLRMM off: no left and right margins
    (Mode::ORIGIN, false),            // DECOM off: positions count from the screen's corner
    (Mode::WRAPAROUND, true),         // DECAWM on: autowrap
    (Mode::INSERT, false),            // IRM off: replace mode
    (Mode::X10_MOUSE, false),         // X10 mouse reports off
    (Mode::NORMAL_MOUSE, false),      // mouse button reports off
    (Mode::BUTTON_MOUSE, false),      // mouse drag reports off
    (Mode::ANY_MOUSE, false),         // mouse motion reports off
    (Mode::FOCUS_EVENT, false),       // focus reports off
    (Mode::BRACKETED_PASTE, false),   // bracketed paste off
    // win32-input-mode off: keys as plain bytes, not Windows key events
    (Mode::new(9001, Kind::Dec), false),
    // synchronized output off: the terminal shows what is drawn
    (Mode::SYNC_OUTPUT, false),
];

/// The sequence that sets `mode` on or off.
fn set_mode(mode: Mode, on: bool) -> String {
    let private = if mode.kind() == Kind::Dec { "?" } else { "" };
    let set = if on { 'h' } else { 'l' };
    format!("\x1b[{private}{}{set}", mode.value())
}

/// `full_drawing_state` without the top and bottom margins (DECSTBM),
/// which a prompt on the alternate screen leaves as the program set them:
/// the two screens share one scroll region (libghostty-vt 1.1.0 keeps one
/// `scrolling_region` per `Terminal`), and the bindings cannot read it to
/// set it back. The prompt does not need them: it is drawn with absolute
/// moves and origin mode off, on rows it never writes to the end of, so
/// nothing scrolls. Turning DECLRMM off resets the left and right margins
/// (`stream_terminal.zig`, `enable_left_and_right_margin`), so a program
/// that has them on is not given this (`PromptScreen::for_program`).
fn drawing_modes() -> String {
    let modes: String = DRAWING_MODES
        .iter()
        .map(|&(mode, on)| set_mode(mode, on))
        .collect();
    // After the modes: synchronized output off in its older DCS form.
    format!("{PEN_STATE}{modes}\x1bP=2s\x1b\\")
}

/// Puts the outer terminal into the state sshure draws in, without changing
/// what the screen shows: cursor shown, default style, scroll region and
/// margins over the whole screen, positions counted from the screen's
/// corner, autowrap on, replace mode, ASCII character set, output shown at
/// once (no synchronized output), and characters protected the DEC way
/// (none are), so an erase clears every one; and typed
/// input as plain bytes: no mouse or focus reports, no bracketed paste,
/// kitty keyboard flags 0, no win32-input-mode.
///
/// Where each sequence is defined:
/// - xterm's "Control Sequences" document: DECTCEM, SGR, DECSTBM,
///   DECLRMM, DECOM, DECAWM, IRM, SCS `ESC ( B`, LS0, the mouse, focus and
///   bracketed-paste modes, and DECSCA.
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
/// A prompt drawn on the program's screen is drawn after it, so a
/// program's origin mode, scroll region or line-drawing character set
/// cannot move or garble the prompt (on the alternate screen,
/// `drawing_modes` does the same without the scroll region). The repaint
/// starts with it too: the formatter writes back only the modes that
/// differ from their defaults (libghostty-vt 1.1.0
/// `src/terminal/formatter.zig`, line 419), so every mode sshure changes
/// must be at its default before the formatter runs. It also writes the
/// current kitty keyboard flags back (formatter.zig, line 835).
fn full_drawing_state() -> String {
    // DECSTBM: scroll region over the whole screen.
    format!("\x1b[r{}", drawing_modes())
}

/// Erases the screen, written after the drawing state (whose pen and
/// protection the erase uses): CUP home, then ED 0 from the corner down.
/// Not ED 2: at a shell prompt marked with OSC 133, Ghostty first scrolls
/// the screen into scrollback on ED 2 (libghostty-vt 1.1.0
/// `src/terminal/Terminal.zig`, `eraseDisplay`, `.complete`), which would
/// keep a copy of the prompt.
const ERASE: &str = "\x1b[H\x1b[J";

/// `full_drawing_state`, then the screen erased.
fn cleared_screen() -> String {
    format!("{}{ERASE}", full_drawing_state())
}

/// Where a prompt is drawn, which decides how it is taken down. Either
/// way the prompt stands on a blank screen: nothing the program drew is
/// shown beside it, so all a person sees while deciding comes from
/// sshure, not text a program placed around the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptScreen {
    /// The program is on the main screen and the terminal's alternate
    /// screen is free: the prompt goes on the
    /// alternate screen (xterm mode 1049, which saves the cursor as DECSC
    /// does and clears the alternate screen). Leaving it gives the main
    /// screen back as the terminal has it, the text from before the
    /// wrapper started, images and scrollback included, which the model
    /// does not have.
    Alternate,
    /// The program's own screen is cleared and the prompt drawn on it,
    /// and the model is repainted after (`repaint`). For a program on the
    /// alternate screen, which it drew whole after the wrapper started,
    /// and for one on the main screen of a terminal whose alternate
    /// screen is not free. There the repaint replaces the text from before
    /// the wrapper with the model's empty rows (the model does not have
    /// it), so the clear loses nothing more.
    ProgramScreenCleared,
}

impl PromptScreen {
    /// Where a prompt over the program `model` shows goes, on a terminal
    /// whose alternate screen is free (it has one and is not on it) or
    /// not (the Linux console has none, console_codes(4)). A program with
    /// left and right margins (DECLRMM) has its screen repainted, which
    /// sets them back: the drawing state on the alternate screen resets
    /// them (`drawing_modes`).
    pub fn for_program(model: &Terminal<'_>, alternate_screen: AlternateScreen) -> Self {
        let screen = model
            .active_screen()
            .expect("libghostty-vt reports the active screen");
        let left_right_margins = model
            .mode(Mode::LEFT_RIGHT_MARGIN)
            .expect("libghostty-vt reports DECLRMM");
        match screen {
            Screen::Primary if alternate_screen == AlternateScreen::Free && !left_right_margins => {
                PromptScreen::Alternate
            }
            Screen::Primary | Screen::Alternate => PromptScreen::ProgramScreenCleared,
        }
    }

    /// Written before the prompt: the screen it goes on and the state it
    /// is drawn in.
    pub fn drawing_state(self) -> String {
        match self {
            // Entering clears the alternate screen, but as an erase, which
            // spares characters a program protected there with SPA
            // (libghostty-vt 1.1.0 `src/terminal/Terminal.zig`,
            // `switchScreenMode`: 1049 calls `eraseDisplay(.complete,
            // false)`); the erase after the drawing state does not.
            PromptScreen::Alternate => format!("\x1b[?1049h{}{ERASE}", drawing_modes()),
            PromptScreen::ProgramScreenCleared => cleared_screen(),
        }
    }

    /// Takes the prompt down and gives the terminal back as `model` has
    /// the program's screen and state. Leaving the alternate screen comes
    /// last: setting origin mode moves the cursor, and leaving puts back
    /// the cursor saved on entering, with its style, protection, pending
    /// wrap, origin mode and character set (libghostty-vt 1.1.0
    /// `Screen.zig`, `SavedCursor`), and the main screen's own kitty
    /// keyboard flags. A hyperlink the program left open is not reopened,
    /// and a cursor the program saved itself (DECSC) is the one saved on
    /// entering.
    pub fn take_down(self, model: &Terminal<'_>) -> Vec<u8> {
        match self {
            PromptScreen::Alternate => {
                // Every reset before every set: resetting any of the four
                // mouse modes turns mouse reports off whichever is on
                // (libghostty-vt 1.1.0 `src/terminal/stream_terminal.zig`,
                // `mouse_event_x10` to `mouse_event_any`), so a reset after
                // a set would undo it. The model keeps each mode's own bit,
                // not which one is in effect, so with more than one on the
                // last in `DRAWING_MODES` is set last and takes effect,
                // whichever the program set last.
                let modes = DRAWING_MODES.map(|(mode, _)| {
                    let on = model.mode(mode).expect("libghostty-vt reports its modes");
                    (mode, on)
                });
                let (set, reset): (Vec<_>, Vec<_>) = modes.iter().partition(|(_, on)| *on);
                let mut out: String = reset
                    .iter()
                    .chain(&set)
                    .map(|&&(m, on)| set_mode(m, on))
                    .collect();
                out.push_str("\x1b[?1049l");
                out.into_bytes()
            }
            PromptScreen::ProgramScreenCleared => repaint(model),
        }
    }
}

/// Hands the terminal back when the wrapper ends while the program still
/// runs (a stop signal, an error): the program is hung up with the pty and
/// cannot undo its own modes, so the wrapper writes `full_drawing_state`, which
/// also moves the cursor home (DECSTBM and DECOM do). If `model` shows the
/// program on the alternate screen, it then leaves it with xterm mode
/// 1049, which brings back the cursor saved on entering. On the main
/// screen the model's rows need not be the terminal's (the text from
/// before the wrapper is not in it), so the cursor is saved (DECSC) before
/// and restored (DECRC) after. Both restores bring back the cursor's
/// style and character set, and origin mode, which is harmless with the
/// scroll region over the whole screen; the pen is reset after.
pub fn release_from_program(model: &Terminal<'_>) -> Vec<u8> {
    let screen = model
        .active_screen()
        .expect("libghostty-vt reports the active screen");
    let release = if screen == Screen::Alternate {
        format!("{}\x1b[?1049l", full_drawing_state())
    } else {
        format!("\x1b7{}\x1b8", full_drawing_state())
    };
    format!("{release}{PEN_STATE}").into_bytes()
}

/// Reproduces `model`'s screen on the outer terminal, which shows a prompt
/// over the same screen: contents and the state `EXTRAS` names (styles,
/// cursor, modes, scroll region, character sets, kitty keyboard flags).
///
/// The formatter separates rows with `\r\n` (formatter.zig, line 1325).
/// After `full_drawing_state` the scroll region is the whole screen, so these
/// line feeds cannot scroll a region the program set; the formatter
/// restores the region after the contents. A row that wrapped onto the next
/// is written without a line break, so the terminal wraps it again and it
/// stays one line for selection and rewrapping. The formatter writes the
/// modes before the contents (formatter.zig, line 411), so when the program
/// has turned autowrap off, the terminal would not wrap such a row; then
/// every row ends in a line break and a wrapped row comes back as two lines.
fn repaint(model: &Terminal<'_>) -> Vec<u8> {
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
    let mut out = cleared_screen().into_bytes();
    let formatted = formatter
        .format_alloc(None)
        .expect("libghostty-vt formats the screen");
    // With the program on the alternate screen the formatter writes
    // `CSI ? 1049 h` among the modes, before the text. The terminal is on
    // that screen already, and setting 1049 there saves the cursor again
    // (libghostty-vt 1.1.0 `src/terminal/Terminal.zig`, `switchScreenMode`:
    // "1049 unconditionally saves the cursor on enabling"), over the one
    // the program saved; so it is left out.
    const ENTER_1049: &[u8] = b"\x1b[?1049h";
    match formatted
        .windows(ENTER_1049.len())
        .position(|w| w == ENTER_1049)
    {
        Some(at) => {
            out.extend_from_slice(&formatted[..at]);
            out.extend_from_slice(&formatted[at + ENTER_1049.len()..]);
        }
        None => out.extend_from_slice(&formatted),
    }
    out
}

/// What the repaint restores: exactly the state the prompt's drawing
/// changes (`full_drawing_state`). Left out: the palette, which would
/// replace the user's colour theme with libghostty-vt's defaults; the
/// working directory; tab stops, which the formatter writes by clearing
/// every stop and setting the model's (libghostty-vt 1.1.0
/// `src/terminal/formatter.zig`, line 450), so stops the terminal had
/// before the wrapper started would be lost; and modifyOtherKeys
/// (`Extras::KEYBOARD`, line 513). No prompt changes any of these.
const EXTRAS: Extras = Extras::MODES
    .union(Extras::SCROLLING_REGION)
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

    /// The terminal state, besides the screen's contents, that a prompt
    /// must leave as it found it, as tests compare it: everything a
    /// program could notice (modes, scroll region, tab stops, keyboard
    /// modes, cursor and pen, the open hyperlink, protection, kitty
    /// keyboard flags). The palette is the user's and the working directory
    /// no prompt changes. Character sets are left out: after `ESC ( B`
    /// libghostty-vt records G0 as ASCII, apart from its UTF-8 default
    /// (libghostty-vt 1.1.0 `src/terminal/Screen.zig`, line 239), but
    /// prints both alike (`src/terminal/Terminal.zig`, lines 678, 1009,
    /// 1447, 2286); tests check character sets by what they print.
    pub(in crate::wrap) const OBSERVED_EXTRAS: Extras = Extras::MODES
        .union(Extras::SCROLLING_REGION)
        .union(Extras::TABSTOPS)
        .union(Extras::KEYBOARD)
        .union(Extras::CURSOR)
        .union(Extras::STYLE)
        .union(Extras::HYPERLINK)
        .union(Extras::PROTECTION)
        .union(Extras::KITTY_KEYBOARD);

    /// Everything a program could notice about a terminal: the screen with
    /// its state, which rows wrapped, the cursor, the modes and the mouse
    /// reports it would get.
    #[derive(Debug, PartialEq)]
    struct Observed {
        screen: String,
        wrapped_rows_joined: String,
        cursor: (u16, u16, bool, bool),
        kitty_keyboard: u8,
        modes: Vec<(u16, bool)>,
        mouse_reports: Vec<u8>,
    }

    /// What `t` sends for a left click and then a move of the mouse,
    /// encoded as its mouse reporting now says (none when it is off).
    fn mouse_reports(t: &Terminal<'_>) -> Vec<u8> {
        use libghostty_vt::mouse::{Action, Button, Encoder, EncoderSize, Event, Position};
        let mut encoder = Encoder::new().unwrap();
        encoder
            .set_options_from_terminal(t)
            .set_size(EncoderSize {
                screen_width: 800,
                screen_height: 480,
                cell_width: 10,
                cell_height: 20,
                ..EncoderSize::default()
            })
            .unwrap();
        let mut reports = Vec::new();
        for (action, button, x) in [
            (Action::Press, Some(Button::Left), 15.0),
            (Action::Motion, None, 55.0),
        ] {
            let mut event = Event::new().unwrap();
            event
                .set_action(action)
                .set_button(button)
                .set_position(Position { x, y: 25.0 });
            encoder.encode_to_vec(&event, &mut reports).unwrap();
        }
        reports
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
            mouse_reports: mouse_reports(t),
        }
    }

    /// Feeds `program` to a model and to two terminals, which first show
    /// `earlier`, text from before the wrapper started that the model
    /// does not get. One terminal also gets a prompt, put up and taken
    /// down as `PromptScreen` says for a terminal whose alternate screen is
    /// `alternate_screen` (the model terminals have one either way).
    /// Then both terminals get `then`, more program output. Returns what
    /// can be observed of the terminal that never saw a prompt, and of the
    /// one that did.
    fn run_after(
        earlier: &[u8],
        program: &[u8],
        then: &[u8],
        alternate_screen: AlternateScreen,
    ) -> (Observed, Observed) {
        let mut model = screen_model(24, 80);
        let mut untouched = screen_model(24, 80);
        let mut prompted = screen_model(24, 80);
        for t in [&mut untouched, &mut prompted] {
            t.vt_write(earlier);
        }
        for t in [&mut model, &mut untouched, &mut prompted] {
            t.vt_write(program);
        }
        let screen = PromptScreen::for_program(&model, alternate_screen);
        prompted.vt_write(screen.drawing_state().as_bytes());
        prompted.vt_write("\x1b[?25l\x1b[10;20H\x1b[0;1;36m╭─ sshure\x1b[0m".as_bytes());
        prompted.vt_write(&screen.take_down(&model));
        untouched.vt_write(then);
        prompted.vt_write(then);
        (observe(&untouched), observe(&prompted))
    }

    fn run(program: &[u8], then: &[u8]) -> (Observed, Observed) {
        run_after(b"", program, then, AlternateScreen::Free)
    }

    /// Checks that a prompt leaves no trace, over `program` on the main
    /// screen (a prompt on the alternate screen) and on the alternate
    /// screen (a prompt drawn over it and repainted).
    #[track_caller]
    fn assert_restored(program: &[u8], then: &[u8]) {
        for screen in [&b""[..], b"\x1b[?1049h"] {
            let (untouched, prompted) = run(&[screen, program].concat(), then);
            assert_eq!(prompted, untouched, "{screen:?}");
        }
    }

    #[test]
    fn text_from_before_the_wrapper_comes_back_with_the_main_screen() {
        let (untouched, prompted) = run_after(
            b"login banner\r\nlast login\r\n",
            b"\x1b[1;32m$\x1b[0m ls",
            b" -l",
            AlternateScreen::Free,
        );
        assert!(untouched.screen.contains("login banner"));
        assert_eq!(prompted, untouched);
    }

    #[test]
    fn handing_the_terminal_back_sends_nothing_the_linux_console_would_print() {
        // S7C1T (`ESC SP F`): the console prints the `F` (`replies::queried`).
        for program in [&b""[..], b"\x1b[?1049h"] {
            let mut model = screen_model(24, 80);
            model.vt_write(program);
            let released = release_from_program(&model);
            let s7c1t = b"\x1b F";
            assert!(
                !released.windows(s7c1t.len()).any(|w| w == s7c1t),
                "{program:?}"
            );
        }
    }

    #[test]
    fn without_an_alternate_screen_the_prompt_over_the_main_screen_is_painted_over() {
        let program = b"\x1b[1;32m$\x1b[0m ls\x1b[3;10r\x1b[?6h\x1b[2;4Hx";
        let (untouched, prompted) = run_after(b"", program, b"y\r\nz", AlternateScreen::NotFree);
        assert_eq!(prompted, untouched);
        // The model has no text from before the wrapper to paint back.
        let (_, prompted) = run_after(b"login banner\r\n", program, b"", AlternateScreen::NotFree);
        assert!(!prompted.screen.contains("login banner"));
    }

    #[test]
    fn left_and_right_margins_are_kept() {
        // Text from column 35 wraps at the right margin, to the left one.
        assert_restored(b"\x1b[?69h\x1b[10;40s", b"\x1b[1;35H0123456789");
    }

    #[test]
    fn a_program_on_the_main_screen_keeps_its_scroll_region_and_origin_mode() {
        assert_restored(
            b"top\x1b[3;10r\x1b[?6h\x1b[2;4Hx",
            b"y\x1b[1;1Hz\x1b[20;1Hclamped\x1b[8;1H\n\n\nscrolled",
        );
    }

    #[test]
    fn the_prompt_on_the_alternate_screen_leaves_the_programs_modes() {
        assert_restored(
            b"\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?25l\x1b[4h\x1b[?7l\x1b[?1004h\x1b[>5u",
            b"",
        );
    }

    #[test]
    fn a_programs_mouse_reports_come_back() {
        for program in [
            &b"\x1b[?9h"[..],
            b"\x1b[?1000h",
            b"\x1b[?1002h\x1b[?1006h",
            b"\x1b[?1000h\x1b[?1002h",
            b"\x1b[?1003h\x1b[?1006h",
        ] {
            let (untouched, prompted) = run(program, b"");
            assert!(!untouched.mouse_reports.is_empty(), "{program:?}");
            assert_eq!(prompted, untouched, "{program:?}");
        }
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
    fn an_open_hyperlink_is_kept_out_of_the_prompt_and_restored_over_a_full_screen_program() {
        const OPEN: &str = "\x1b]8;;https://example.org/\x1b\\";
        // On the main screen the link is not reopened
        // (`PromptScreen::take_down`).
        let (untouched, mut prompted) = run(
            format!("\x1b[?1049hplain {OPEN}linked").as_bytes(),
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
        // (`docs/DECISIONS.md`, "The screen model and the repaint").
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
    fn the_saved_cursor_of_a_full_screen_program_is_kept() {
        // On the main screen it becomes the cursor at the prompt
        // (`PromptScreen::take_down`).
        assert_restored(b"\x1b[?1049h\x1b[5;5H\x1b7\x1b[1;1H", b"\x1b8S");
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
    fn on_the_main_screen_a_wrapped_line_comes_back_whole_with_autowrap_off() {
        let long = "0123456789".repeat(10);
        let (untouched, prompted) = run(
            format!("{long}\x1b[?7l").as_bytes(),
            format!("\r\n{long}").as_bytes(),
        );
        assert_eq!(prompted, untouched);
    }

    #[test]
    fn over_a_full_screen_program_with_autowrap_off_a_wrapped_line_comes_back_as_two() {
        let long = "0123456789".repeat(10);
        let (untouched, prompted) = run(
            format!("\x1b[?1049h{long}\x1b[?7l").as_bytes(),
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
