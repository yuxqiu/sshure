//! The confirmation prompt: how it looks, what a screen too small for it
//! shows, and how it is drawn; its layout for a screen size is
//! [`layout`]. No I/O here.

use std::fmt::Write as _;

use super::keys::{PROMPT_INPUT, REFUSE_KEY};
use super::replies::DrawnQuery;
use super::screen::PromptScreen;
use crate::shown_text::Kept;

mod layout;
mod text;
pub use layout::layout;
use text::fit;

/// How a piece of the prompt looks, in the terminal's own colours (its
/// theme). What says what is asked (the question, the key, "Asked by", a
/// host) is in the default text colour, so a program that changes the
/// palette (OSC 4) cannot hide part of it: only making the default text
/// colour the background's (OSC 10, 11) hides any of it, and that hides
/// all of it. Palette colours only mark the frame, the title and the
/// answer keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Border,
    Title,
    Question,
    Label,
    Emphasis,
    Muted,
    AllowKey,
    RefuseKey,
}

impl Style {
    /// SGR parameters (ECMA-48 8.3.117: 1 bold, 2 faint, 31, 32 and 36
    /// red, green and cyan from the palette). Each starts from a reset (0),
    /// so no style, and none of the program's, leaks into the next, and
    /// every cell has the default background.
    fn sgr(self) -> &'static str {
        match self {
            Style::Plain => "0",
            Style::Question | Style::Emphasis => "0;1",
            Style::Label | Style::Muted => "0;2",
            Style::Border => "0;36",
            Style::Title => "0;1;36",
            Style::AllowKey => "0;1;32",
            Style::RefuseKey => "0;1;31",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub style: Style,
    pub text: String,
}

fn span(style: Style, text: impl Into<String>) -> Span {
    Span {
        style,
        text: text.into(),
    }
}

/// One row of the prompt, at a 0-based screen position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptLine {
    pub row: u16,
    pub col: u16,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// A screen too small for a prompt, by the width its notice is cut to.
pub struct ScreenTooSmall {
    pub cols: u16,
}

/// What a screen too small for a request's prompt shows in its place: one
/// row at the top, cut to leave the screen's last column free, as the box
/// leaves it (`layout::SPARE_COLS`). It names nothing of the request, so it cannot
/// be allowed, only refused.
pub fn notice(screen: ScreenTooSmall) -> Vec<PromptLine> {
    let notice = format!(
        "sshure: a request is waiting; enlarge the window to see it, or press {REFUSE_KEY} to refuse"
    );
    vec![PromptLine {
        row: 0,
        col: 0,
        spans: vec![span(
            Style::Question,
            fit(
                &notice,
                usize::from(screen.cols).saturating_sub(1),
                Kept::Start,
            ),
        )],
    }]
}

/// Draws a prompt laid out as `lines` on `screen`; the only way a prompt
/// reaches the terminal. The terminal is first put in the state the
/// drawing assumes, `PromptScreen::drawing_state` (origin mode off, so
/// absolute cursor moves count from the screen's corner), and the one
/// input form a prompt reads (`PROMPT_INPUT`). Then the cursor is hidden,
/// each line placed with an absolute cursor move, and attributes reset
/// after. Last comes `query`, whose reply lets keys answer.
pub fn draw(screen: PromptScreen, lines: &[PromptLine], query: DrawnQuery) -> Vec<u8> {
    let mut out = format!("{}{PROMPT_INPUT}\x1b[0m\x1b[?25l", screen.drawing_state());
    for line in lines {
        // DECSWL (`ESC # 5`, xterm "Control Sequences"): the row is drawn
        // single width even if the program made it double width or height,
        // which would push the end of the row (the host, the answer keys)
        // off the screen. libghostty-vt 1.1.0 ignores line attributes
        // (`stream.zig` takes only `ESC # 8`), so the repaint cannot give a
        // program's double-width rows back.
        write!(out, "\x1b[{};{}H\x1b#5", line.row + 1, line.col + 1).expect("writing to a String");
        for s in &line.spans {
            write!(out, "\x1b[{}m{}", s.style.sgr(), s.text).expect("writing to a String");
        }
        out.push_str("\x1b[0m");
    }
    out.push_str(&query.into_string());
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::layout::TITLE;
    use super::*;
    use crate::terminal_protocol::ShownRequest;
    use crate::terminal_protocol::tests::made_up_request;
    use crate::wrap::keys::ALLOW_KEY;
    use crate::wrap::replies::{DueReplies, PROMPT_DRAWN_QUERY, Prompts, TerminalKind};
    use unicode_width::UnicodeWidthStr;

    /// `lines` as drawn on a full-screen program's cleared screen.
    fn drawn(lines: &[PromptLine]) -> String {
        let query = DueReplies::start(Prompts::Shown(TerminalKind::Other))
            .0
            .prompt_drawn()
            .0;
        String::from_utf8(draw(PromptScreen::ProgramScreenCleared, lines, query)).unwrap()
    }

    /// The text of `line`, without its styles.
    pub(in crate::wrap::prompt) fn text(line: &PromptLine) -> String {
        line.spans.iter().map(|s| s.text.as_str()).collect()
    }

    pub(in crate::wrap::prompt) fn argv(command: &str) -> Vec<String> {
        shell_words::split(command).unwrap()
    }

    pub(in crate::wrap::prompt) fn request(comment: &str, chain: &[&str]) -> ShownRequest {
        made_up_request(comment, chain.iter().map(|c| argv(c)).collect()).shown()
    }

    pub(in crate::wrap::prompt) fn git_push() -> ShownRequest {
        request(
            "demo@laptop",
            &[
                "git push origin main",
                "ssh git@example.org \"git-receive-pack 'demo/project.git'\"",
            ],
        )
    }

    #[test]
    fn the_notice_leaves_the_last_column_free() {
        for cols in 1..=120 {
            let lines = notice(ScreenTooSmall { cols });
            let width = text(&lines[0]).width();
            assert!(width < usize::from(cols), "{cols} columns: {width}");
        }
    }

    #[test]
    fn every_row_is_drawn_single_width() {
        let lines = layout(&git_push(), 24, 80).unwrap();
        let drawn = drawn(&lines);
        assert_eq!(drawn.matches("H\x1b#5").count(), lines.len(), "{drawn:?}");
    }

    #[test]
    fn the_answer_keys_are_coloured() {
        let drawn = drawn(&layout(&git_push(), 24, 80).unwrap());
        assert!(drawn.contains(&format!("\x1b[{}m[y]", Style::AllowKey.sgr())));
        assert!(drawn.contains(&format!("\x1b[{}m[n]", Style::RefuseKey.sgr())));
        assert_ne!(Style::AllowKey.sgr(), Style::RefuseKey.sgr());
        assert!(drawn.ends_with(PROMPT_DRAWN_QUERY), "{drawn:?}");
    }

    /// Each run of text in the drawn rows, with the SGR parameters it is
    /// drawn with.
    fn styled_runs(drawn: &str) -> Vec<(&str, &str)> {
        drawn
            .split("\x1b#5")
            .skip(1)
            .flat_map(|row| row.split("\x1b[").filter(|s| !s.is_empty()))
            .filter_map(|styled| styled.split_once('m'))
            .filter(|(_, text)| !text.is_empty())
            .collect()
    }

    #[test]
    fn every_run_starts_from_a_reset() {
        // Otherwise the program's colours (a background, reverse video)
        // would carry into the prompt.
        let drawn = drawn(&layout(&git_push(), 24, 80).unwrap());
        for (sgr, text) in styled_runs(&drawn) {
            assert!(sgr == "0" || sgr.starts_with("0;"), "{sgr:?} {text:?}");
        }
    }

    #[test]
    fn only_the_frame_title_and_keys_are_drawn_in_palette_colours() {
        // What is asked is in the default text colour, which a palette
        // change cannot set apart from the rest.
        let request = request("demo@laptop", &["bash", "ssh -A build.example"]);
        let drawn = drawn(&layout(&request, 24, 80).unwrap());
        let decoration = |text: &str| {
            text == TITLE
                || text == format!("[{ALLOW_KEY}]")
                || text == format!("[{REFUSE_KEY}]")
                || text.chars().all(|c| "╭╮╰╯│─ ".contains(c))
        };
        let mut coloured = 0;
        for (sgr, text) in styled_runs(&drawn) {
            if sgr
                .split(';')
                .any(|p| p.starts_with('3') || p.starts_with('4'))
            {
                coloured += 1;
                assert!(decoration(text), "{sgr:?} {text:?}");
            }
        }
        assert!(coloured > 0, "{drawn:?}");
    }
}
