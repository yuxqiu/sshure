//! The confirmation prompt: what it says, how it is laid out for a screen
//! size, and how it is drawn. No I/O here.

use std::fmt::Write as _;

use super::keys::{ALLOW_KEY, PROMPT_INPUT, REFUSE_KEY};
use super::replies::DrawnQuery;
use super::screen::PromptScreen;
use crate::terminal_protocol::{
    Action, CHAIN_LABEL, KEY_LABEL, KeyIdentity, READER_LABEL, ShownCaller, ShownRequest, Subject,
};

mod text;
use crate::shown_text::Kept;
use text::{columns, fit, wrap};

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
/// leaves it (`SPARE_COLS`). It names nothing of the request, so it cannot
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

const TITLE: &str = "sshure";
/// The label column: the longer label and two spaces. The labels are
/// ASCII, so their length in bytes is their width.
const LABEL_WIDTH: usize = if KEY_LABEL.len() > CHAIN_LABEL.len() {
    KEY_LABEL.len()
} else {
    CHAIN_LABEL.len()
} + 2;
const _: () = assert!(
    KEY_LABEL.is_ascii()
        && READER_LABEL.is_ascii()
        && READER_LABEL.len() <= LABEL_WIDTH - 2
        && CHAIN_LABEL.is_ascii()
);

/// The labelled rows that say what `action` is about: the key (comment,
/// algorithm and fingerprint) or the smartcard reader; none for removing
/// every key or locking the agent. The fingerprint and the reader wrap
/// rather than being cut: they tell apart keys with the same comment.
fn subject_rows(action: &Action<KeyIdentity>, value_width: usize) -> Vec<Vec<Span>> {
    let Some(subject) = action.subject() else {
        return Vec::new();
    };
    let (first, rest) = match subject {
        Subject::Key(key) => (
            key_row(key, value_width),
            drawn_rows(&key.name.fingerprint, value_width),
        ),
        Subject::Reader(provider) => {
            let mut rows = drawn_rows(provider, value_width).into_iter();
            let first = rows.next().expect("wrap gives a row");
            (vec![span(Style::Plain, first)], rows.collect())
        }
    };
    std::iter::once(labelled(subject.label(), first))
        .chain(
            rest.into_iter()
                .map(|row| labelled("", vec![span(Style::Plain, row)])),
        )
        .collect()
}

/// `text` wrapped to `width` columns (`wrap`), without the spaces at each
/// break, which may run past the width.
fn drawn_rows(text: &str, width: usize) -> Vec<String> {
    wrap(text, width)
        .into_iter()
        .map(|row| row.trim_end().to_owned())
        .collect()
}

/// The columns beside the label column, in a text column `text_width` wide.
fn value_width(text_width: usize) -> usize {
    text_width - LABEL_WIDTH
}

/// Between the two answer keys, at least: one column more where that
/// centres their row exactly (`Row::AnswerKeys`).
const ANSWER_GAP: usize = 6;
/// Between the key's comment and its algorithm.
const KEY_GAP: &str = "  ";
/// Drawn before each process after the first, under its parent.
const BRANCH: &str = "└─ ";
/// Blank cells around the box, so it stands apart from the screen behind.
const MARGIN: usize = 1;
/// Blank cells between the border and the text, left and right.
const PADDING: usize = 2;
/// Columns of the screen the widest box leaves free: the last column, which
/// the box never uses (so drawing it never makes the terminal wrap or
/// scroll), and one more, so that the widest box has one free column on
/// each side. Being even, it keeps the columns left over beside any box
/// even when the box's text leaves an even number free in the text column
/// ([`evened`], `Content::framed`).
const SPARE_COLS: usize = 2;
const _: () = assert!(SPARE_COLS.is_multiple_of(2), "the box is centred exactly");
/// Columns the box adds around its text: margin, border and padding on
/// both sides, plus `SPARE_COLS`.
const FRAME_COLS: usize = 2 * (MARGIN + 1 + PADDING) + SPARE_COLS;

/// `width`, or one column more where that leaves `room - width` even, so
/// that what is `width` wide can be placed in `room` with as many columns
/// on its left as on its right. `width` is at most `room`.
fn evened(width: usize, room: usize) -> usize {
    width + (room - width) % 2
}

/// The columns the answer keys take with the narrowest gap.
fn answer_keys_width() -> usize {
    spans_width(&answer_keys(ANSWER_GAP))
}

/// The row of answer keys, with `gap` columns between the two.
fn answer_keys(gap: usize) -> Vec<Span> {
    vec![
        span(Style::AllowKey, format!("[{ALLOW_KEY}]")),
        span(Style::Plain, format!(" Allow{}", " ".repeat(gap))),
        span(Style::RefuseKey, format!("[{REFUSE_KEY}]")),
        span(Style::Plain, " Refuse"),
    ]
}

/// One line of "Asked by" (a process, or a host a forwarded agent carried
/// the request through), ready to be laid out at a width.
struct ChainEntry {
    /// Columns before the text: indentation and the branch.
    prefix: String,
    text: String,
    style: Style,
}

impl ChainEntry {
    fn width(&self, value_width: usize) -> usize {
        value_width - columns(&self.prefix)
    }

    /// Its text wrapped to the width it gets, unshortened.
    fn text_rows(&self, value_width: usize) -> Vec<String> {
        wrap(&self.text, self.width(value_width))
    }

    /// Its rows, at most `max_rows` of them. When cut, the last row shows the
    /// text's end after "…" (or its start and end, if it is the only row), so a
    /// padded argument cannot push the host out of view.
    fn rows(&self, value_width: usize, max_rows: usize) -> Vec<Vec<Span>> {
        let width = self.width(value_width);
        let mut text_rows = self.text_rows(value_width);
        if text_rows.len() > max_rows {
            let rest = text_rows.split_off(max_rows - 1).concat();
            let rest = rest.trim_end();
            // The rows above show the start; with none, the row shows both.
            text_rows.push(if text_rows.is_empty() {
                fit(rest, width, Kept::StartAndEnd)
            } else {
                fit(rest, width, Kept::End)
            });
        }
        let continuation = " ".repeat(columns(&self.prefix));
        text_rows
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let prefix = if i == 0 { &self.prefix } else { &continuation };
                vec![
                    span(Style::Muted, prefix.clone()),
                    span(self.style, text.trim_end()),
                ]
            })
            .collect()
    }
}

fn chain_entries(request: &ShownRequest, value_width: usize) -> Vec<ChainEntry> {
    request
        .callers()
        .into_iter()
        .enumerate()
        .map(|(depth, caller)| {
            // Each level indents one branch further, but indentation never
            // takes more than a third of the width.
            let indent = columns(BRANCH)
                .saturating_mul(depth.saturating_sub(1))
                .min(value_width / 3);
            let prefix = if depth == 0 {
                String::new()
            } else {
                format!("{}{BRANCH}", " ".repeat(indent))
            };
            let (text, style) = match caller {
                ShownCaller::CommandLine(text) => (text, Style::Plain),
                ShownCaller::Missing(text) => (text.to_owned(), Style::Muted),
                ShownCaller::Forwarded(text) => (text, Style::Emphasis),
            };
            ChainEntry {
                prefix,
                text,
                style,
            }
        })
        .collect()
}

/// The chain's rows within `budget` rows, or `None` if it cannot fit.
/// Every entry shown gets one row; spare rows go to wrapping, from the last
/// entry back: the process that asked (for a forwarded request, the host it
/// came from), then the entries before it. If not every entry gets a row,
/// the first and as many of the last as fit are shown, with "⋯ N more"
/// between.
fn chain_rows(entries: &[ChainEntry], value_width: usize, budget: usize) -> Option<Vec<Vec<Span>>> {
    /// One entry of the chain as shown.
    enum Shown<'a> {
        Entry(&'a ChainEntry),
        /// The row standing for the processes left out.
        Folded,
    }
    let shown: Vec<Shown> = if entries.len() <= budget {
        entries.iter().map(Shown::Entry).collect()
    } else if budget >= 3 {
        let last = &entries[entries.len() - (budget - 2)..];
        [Shown::Entry(&entries[0]), Shown::Folded]
            .into_iter()
            .chain(last.iter().map(Shown::Entry))
            .collect()
    } else {
        return None;
    };
    let hidden = entries.len() + 1 - shown.len();

    let mut allotted: Vec<usize> = vec![1; shown.len()];
    let mut spare = budget - shown.len();
    for (i, entry) in shown.iter().enumerate().rev() {
        let Shown::Entry(entry) = entry else {
            continue;
        };
        let needed = entry.text_rows(value_width).len();
        let extra = (needed - 1).min(spare);
        allotted[i] += extra;
        spare -= extra;
    }

    let mut rows = Vec::new();
    for (entry, max_rows) in shown.iter().zip(allotted) {
        match entry {
            Shown::Entry(entry) => rows.extend(entry.rows(value_width, max_rows)),
            Shown::Folded => rows.push(vec![
                span(Style::Muted, BRANCH),
                span(Style::Muted, format!("⋯ {hidden} more")),
            ]),
        }
    }
    Some(rows)
}

/// The fewest columns of the comment worth showing beside the algorithm, a
/// design choice: fewer show too little of the comment to recognise it.
/// With less room the row shows the comment alone, since it says more than
/// the algorithm.
const KEY_ROW_MIN_COMMENT: usize = 8;

/// The key's comment and algorithm on one row, the comment cut first.
fn key_row(key: &KeyIdentity, value_width: usize) -> Vec<Span> {
    let algorithm = key.name.algorithm.clone();
    let (comment, style) = if key.comment.is_empty() {
        ("(no comment)".to_owned(), Style::Muted)
    } else {
        (key.comment.clone(), Style::Emphasis)
    };
    // Both fit when the algorithm, a gap and at least
    // `KEY_ROW_MIN_COMMENT` columns of the comment (or all of a shorter one)
    // do.
    let comment_shown = columns(&comment).min(KEY_ROW_MIN_COMMENT);
    if value_width < columns(&algorithm) + columns(KEY_GAP) + comment_shown {
        // Too narrow for both: the comment says more than the algorithm.
        return vec![span(style, fit(&comment, value_width, Kept::Start))];
    }
    let comment_width = value_width - columns(&algorithm) - columns(KEY_GAP);
    vec![
        span(style, fit(&comment, comment_width, Kept::Start)),
        span(Style::Plain, KEY_GAP),
        span(Style::Muted, algorithm),
    ]
}

fn labelled(label: &str, mut value: Vec<Span>) -> Vec<Span> {
    let mut row = vec![span(Style::Label, format!("{label:LABEL_WIDTH$}"))];
    row.append(&mut value);
    row
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| columns(&s.text)).sum()
}

/// Lays out the prompt for `request`, centred on a screen of `rows` x
/// `cols`. Long command lines wrap. When the screen is short, the blank
/// rows go first, then the chain is shortened (see [`chain_rows`]).
pub fn layout(
    request: &ShownRequest,
    rows: u16,
    cols: u16,
) -> Result<Vec<PromptLine>, ScreenTooSmall> {
    let too_small = ScreenTooSmall { cols };
    let (screen_rows, screen_cols) = (usize::from(rows), usize::from(cols));

    // Everything is laid out in the widest text column the screen allows;
    // the box is then framed as wide as its widest row, or one column
    // wider (`Content::framed`).
    let text_width = screen_cols.saturating_sub(FRAME_COLS);
    // The answer keys are the one row every prompt has, so no narrower
    // text column can hold one. Being wider than the label column, the
    // minimum also keeps `value_width` (and the widths taken from it) from
    // going below zero (`the_narrowest_text_column_holds_the_labels`).
    if text_width < answer_keys_width() {
        return Err(too_small);
    }
    let value_width = value_width(text_width);
    let entries = chain_entries(request, value_width);

    let subject = subject_rows(&request.action, value_width);
    let content = |chain: Vec<Vec<Span>>, roomy: bool| Content {
        question: request.action.question(),
        text_width,
        subject: &subject,
        chain,
        roomy,
    };
    // The rows everything but the chain takes, as drawn.
    let rows_around_chain =
        |roomy: bool| content(Vec::new(), roomy).framed().map(|lines| lines.len());
    let full_chain: usize = entries.iter().map(|c| c.text_rows(value_width).len()).sum();
    let roomy = screen_rows >= rows_around_chain(true).ok_or(too_small)? + full_chain;
    let budget = if roomy {
        full_chain
    } else {
        full_chain.min(screen_rows.saturating_sub(rows_around_chain(false).ok_or(too_small)?))
    };
    let chain = chain_rows(&entries, value_width, budget).ok_or(too_small)?;

    let lines = content(chain, roomy).framed().ok_or(too_small)?;
    let box_width = spans_width(&lines[0]);

    if lines.len() > screen_rows {
        return Err(too_small);
    }
    let top_row = (screen_rows - lines.len()) / 2;
    // Centred: the columns left over are even (`Content::framed`), at
    // least `SPARE_COLS`, so the box never reaches the last column.
    let left = (screen_cols - box_width) / 2;
    Ok(lines
        .into_iter()
        .enumerate()
        .map(|(i, spans)| PromptLine {
            row: u16::try_from(top_row + i).expect("bounded by rows"),
            col: u16::try_from(left).expect("bounded by cols"),
            spans,
        })
        .collect())
}

/// A row of the box's text column.
enum Row {
    /// Text from the column's left edge.
    Text(Vec<Span>),
    /// The answer keys, centred in the column: as many columns on their
    /// left as on their right, the gap between them one column wider
    /// where that makes the columns around them even ([`evened`]).
    AnswerKeys,
}

impl Row {
    fn width(&self) -> usize {
        match self {
            Row::Text(spans) => spans_width(spans),
            Row::AnswerKeys => answer_keys_width(),
        }
    }

    /// Its spans as placed in the box's text column, `box_text_width` wide.
    fn placed(self, box_text_width: usize) -> Vec<Span> {
        match self {
            Row::Text(spans) => spans,
            Row::AnswerKeys => {
                let width = evened(answer_keys_width(), box_text_width);
                let keys = answer_keys(ANSWER_GAP + width - answer_keys_width());
                std::iter::once(span(Style::Plain, " ".repeat((box_text_width - width) / 2)))
                    .chain(keys)
                    .collect()
            }
        }
    }
}

/// What the box holds, before it is framed.
struct Content<'a> {
    question: &'static str,
    text_width: usize,
    subject: &'a [Vec<Span>],
    chain: Vec<Vec<Span>>,
    /// Whether there is room for a blank row after the question, the
    /// subject (when there is one) and the chain.
    roomy: bool,
}

impl Content<'_> {
    fn rows(self) -> Vec<Row> {
        let blank = || self.roomy.then(|| Row::Text(Vec::new()));
        let mut rows: Vec<Row> = drawn_rows(self.question, self.text_width)
            .into_iter()
            .map(|line| Row::Text(vec![span(Style::Question, line)]))
            .collect();
        rows.extend(blank());
        if !self.subject.is_empty() {
            rows.extend(self.subject.iter().cloned().map(Row::Text));
            rows.extend(blank());
        }
        for (i, row) in self.chain.into_iter().enumerate() {
            rows.push(Row::Text(labelled(
                if i == 0 { CHAIN_LABEL } else { "" },
                row,
            )));
        }
        rows.extend(blank());
        rows.push(Row::AnswerKeys);
        rows
    }

    /// The rows framed as wide as the widest of them, or one column wider
    /// where that leaves the text column an odd number of columns
    /// ([`evened`]): the screen then has an even number beside the box,
    /// which is centred exactly (`SPARE_COLS`).
    /// `None` unless every row fits the text column. Every row is cut or
    /// wrapped to that width; one that is not is refused here rather than
    /// drawn, since the frame pads each row to the box by subtraction.
    fn framed(self) -> Option<Vec<Vec<Span>>> {
        let (text_width, roomy) = (self.text_width, self.roomy);
        let rows = self.rows();
        let widest = rows.iter().map(Row::width).max().expect("not empty");
        (widest <= text_width).then(|| frame(rows, evened(widest, text_width), roomy))
    }
}

/// `content` in a box whose text column is `box_text_width` wide: border,
/// title and padding, with margins around it.
/// When `roomy`, a padding row inside each border and a margin row outside.
fn frame(content: Vec<Row>, box_text_width: usize, roomy: bool) -> Vec<Vec<Span>> {
    let inner_width = box_text_width + 2 * PADDING;
    let margin = span(Style::Plain, " ".repeat(MARGIN));
    let framed = |inside: Vec<Span>| -> Vec<Span> {
        let pad = inner_width - PADDING - spans_width(&inside);
        let mut row = vec![
            margin.clone(),
            span(Style::Border, "│"),
            span(Style::Plain, " ".repeat(PADDING)),
        ];
        row.extend(inside);
        row.push(span(Style::Plain, " ".repeat(pad)));
        row.push(span(Style::Border, "│"));
        row.push(margin.clone());
        row
    };
    let title = format!("─ {TITLE} ");
    let top = vec![
        margin.clone(),
        span(Style::Border, "╭─ "),
        span(Style::Title, TITLE),
        span(
            Style::Border,
            format!(" {}╮", "─".repeat(inner_width - columns(&title))),
        ),
        margin.clone(),
    ];
    let bottom = vec![
        margin.clone(),
        span(Style::Border, format!("╰{}╯", "─".repeat(inner_width))),
        margin.clone(),
    ];
    let box_width = inner_width + 2 + 2 * MARGIN;
    let margin_row = vec![span(Style::Plain, " ".repeat(box_width))];

    let mut lines = Vec::new();
    if roomy {
        lines.push(margin_row.clone());
    }
    lines.push(top);
    if roomy {
        lines.push(framed(Vec::new()));
    }
    lines.extend(
        content
            .into_iter()
            .map(|row| framed(row.placed(box_text_width))),
    );
    if roomy {
        lines.push(framed(Vec::new()));
    }
    lines.push(bottom);
    if roomy {
        lines.push(margin_row);
    }

    lines
}

/// Draws a prompt laid out as `lines` on `screen`; the only way a prompt
/// reaches the terminal. The terminal is first put in the state the
/// drawing assumes, `PromptScreen::drawing_state` (origin mode off, so
/// absolute cursor moves count from the screen's corner), and the one
/// input form a prompt reads (`PROMPT_INPUT`). Then the cursor is hidden,
/// each line placed with an absolute cursor move, and attributes reset
/// after. Last comes `query`, whose reply lets keys answer.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the query is taken, so that each drawing sends the one `DueReplies::prompt_drawn` counted"
)]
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
    out.push_str(query.as_str());
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_protocol::tests::{made_up_key, made_up_request};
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
    fn text(line: &PromptLine) -> String {
        line.spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn argv(command: &str) -> Vec<String> {
        shell_words::split(command).unwrap()
    }

    fn request(comment: &str, chain: &[&str]) -> ShownRequest {
        made_up_request(comment, chain.iter().map(|c| argv(c)).collect()).shown()
    }

    /// The rows of a `rows` x `cols` screen that `request`'s prompt
    /// covers, with the screen around the box drawn as `·`, so both
    /// margins show.
    fn picture(request: &ShownRequest, rows: u16, cols: u16) -> String {
        let lines = layout(request, rows, cols).unwrap();
        let mut screen = vec!["·".repeat(usize::from(cols)); usize::from(rows)];
        for line in &lines {
            let row = &mut screen[usize::from(line.row)];
            let before: String = row.chars().take(usize::from(line.col)).collect();
            let drawn = text(line);
            let after: String = row
                .chars()
                .skip(usize::from(line.col) + drawn.chars().count())
                .collect();
            *row = format!("{before}{drawn}{after}");
        }
        let covered: Vec<&str> = lines
            .iter()
            .map(|line| screen[usize::from(line.row)].as_str())
            .collect();
        covered.join("\n")
    }

    fn git_push() -> ShownRequest {
        request(
            "demo@laptop",
            &[
                "git push origin main",
                "ssh git@example.org \"git-receive-pack 'demo/project.git'\"",
            ],
        )
    }

    fn deploy() -> ShownRequest {
        request(
            "",
            &[
                "make deploy",
                "sh -c 'rsync -az build/ deploy@example.org:/srv/www/demo/'",
                "rsync -az build/ deploy@example.org:/srv/www/demo/",
                "ssh -l deploy example.org rsync --server -logDtprze.iLsfxCIvu . /srv/www/demo/",
            ],
        )
    }

    #[test]
    fn on_a_roomy_screen_every_field_shows_in_full() {
        let expected = [
            "·                                                                              ·",
            "· ╭─ sshure ─────────────────────────────────────────────────────────────────╮ ·",
            "· │                                                                          │ ·",
            "· │  Allow use of SSH key?                                                   │ ·",
            "· │                                                                          │ ·",
            "· │  Key       demo@laptop  ED25519                                          │ ·",
            "· │            SHA256:3f9aQm1x0pVd2Lr8u7Kc41eZbN6yTqWj5sHgFo0c41e            │ ·",
            "· │                                                                          │ ·",
            "· │  Asked by  git push origin main                                          │ ·",
            "· │            └─ ssh git@example.org \"git-receive-pack 'demo/project.git'\"  │ ·",
            "· │                                                                          │ ·",
            "· │                        [y] Allow       [n] Refuse                        │ ·",
            "· │                                                                          │ ·",
            "· ╰──────────────────────────────────────────────────────────────────────────╯ ·",
            "·                                                                              ·",
        ];
        assert_eq!(picture(&git_push(), 24, 80), expected.join("\n"));
    }

    #[test]
    fn on_a_small_screen_long_fields_wrap_and_blank_rows_go() {
        let expected = [
            "· ╭─ sshure ───────────────────────────────────╮ ·",
            "· │  Allow use of SSH key?                     │ ·",
            "· │  Key       demo@laptop  ED25519            │ ·",
            "· │            SHA256:3f9aQm1x0pVd2Lr8u7Kc41e  │ ·",
            "· │            ZbN6yTqWj5sHgFo0c41e            │ ·",
            "· │  Asked by  git push origin main            │ ·",
            "· │            └─ ssh git@example.org          │ ·",
            "· │               \"git-receive-pack            │ ·",
            "· │               'demo/project.git'\"          │ ·",
            "· │         [y] Allow       [n] Refuse         │ ·",
            "· ╰────────────────────────────────────────────╯ ·",
        ];
        assert_eq!(picture(&git_push(), 12, 50), expected.join("\n"));
    }

    #[test]
    fn when_the_chain_does_not_fit_its_middle_is_folded() {
        let shown = picture(&deploy(), 11, 41);
        assert!(shown.contains("Asked by  make deploy"), "{shown}");
        assert!(shown.contains("⋯ 2 more"), "{shown}");
        assert!(shown.contains("└─ ssh -l"), "{shown}");
        assert!(!shown.contains("sh -c"), "{shown}");
    }

    #[test]
    fn spare_rows_go_first_to_the_host_a_forwarded_request_came_from() {
        use crate::terminal_protocol::{HostKey, KeyName};
        let mut request = made_up_request("demo@laptop", vec![argv("ssh -A devbox")]);
        let host = |fingerprint: &str| {
            HostKey::Known(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: fingerprint.to_owned(),
            })
        };
        request.forwarded_from = vec![host("SHA256:made-up-near"), host("SHA256:made-up-far")];
        // An 11-row screen leaves the chain four rows: one per entry, and
        // the spare one to the last, though both hosts need more.
        let shown = picture(&request.shown(), 11, 45);
        let row_of = |text: &str| {
            shown
                .lines()
                .position(|row| row.contains(text))
                .unwrap_or_else(|| panic!("{text} not shown:\n{shown}"))
        };
        assert_eq!(
            row_of("ssh -A devbox") + 1,
            row_of("└─ forwarded"),
            "{shown}"
        );
        assert_eq!(row_of("└─ forwarded"), row_of("de-up-near"), "{shown}");
        assert_eq!(
            row_of("└─ forwarded") + 1,
            row_of("└─ a program on"),
            "{shown}"
        );
        assert_eq!(
            row_of("└─ a program on") + 1,
            row_of("SHA256:made-up-far"),
            "{shown}"
        );
    }

    #[test]
    fn a_forwarded_request_shows_the_host_it_came_from_last() {
        let mut forwarded = made_up_request("demo@laptop", vec![argv("ssh -A devbox")]);
        forwarded.forwarded_from = vec![crate::terminal_protocol::HostKey::Known(
            crate::terminal_protocol::KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up".to_owned(),
            },
        )];
        let shown = picture(&forwarded.shown(), 12, 80);
        assert!(shown.contains("Asked by  ssh -A devbox"), "{shown}");
        assert!(
            shown.contains("└─ a program on the host with key ED25519 SHA256:made-up"),
            "{shown}"
        );
    }

    #[test]
    fn a_padded_command_line_still_shows_its_host() {
        let padded = format!("ssh -o SetEnv=X={} demo.example.org", "x".repeat(300));
        let shown = picture(&request("demo@laptop", &["sh", &padded]), 12, 50);
        assert!(shown.contains("demo.example.org"), "{shown}");
        assert!(shown.contains("└─ ssh -o"), "{shown}");
        assert!(shown.contains("…xxx"), "{shown}");
    }

    /// A process above the caller whose command line is huge is cut to the
    /// rows left once the caller is shown in full; one padded with empty
    /// arguments (Lig's) takes one row for its count.
    #[test]
    fn a_huge_command_line_above_the_caller_never_crowds_it_out() {
        let caller = "ssh-keygen -Y sign -n git -f /tmp/made-up-key -U /tmp/made-up-buffer";
        let mut padded = vec!["/run/made-up/zsh".to_owned()];
        padded.extend(vec![String::new(); 4087]);
        let long = format!("sh -c {}", "x".repeat(20_000));
        for above in [padded, argv(&long)] {
            let chain = vec![argv("zsh"), above, argv("made-up-step"), argv(caller)];
            let request = made_up_request("demo@laptop", chain).shown();
            let shown = picture(&request, 24, 60);
            // The chain's rows joined, so wrapped command lines read as one:
            // rows wrap at spaces, which the join puts back.
            let joined = shown
                .replace(['│', '·'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let shown_caller = joined
                .split("└─ ")
                .last()
                .and_then(|rest| rest.split(" [y]").next())
                .unwrap();
            assert!(shown_caller.starts_with(caller), "{shown}");
            assert!(!shown_caller.contains('…'), "{shown}");
            assert!(joined.contains("made-up-step"), "{shown}");
        }
        // The padded command line counts its empty arguments in one row.
        let mut padded = vec!["/run/made-up/zsh".to_owned()];
        padded.extend(vec![String::new(); 4087]);
        let chain = vec![argv("zsh"), padded, argv(caller)];
        let shown = picture(&made_up_request("demo@laptop", chain).shown(), 24, 80);
        assert!(
            shown
                .lines()
                .any(|row| row.contains("/run/made-up/zsh (4087 empty arguments)")),
            "{shown}"
        );
    }

    #[test]
    fn the_process_that_asked_gets_spare_rows_first() {
        // 12 rows: 7 around the chain (the fingerprint takes 2 at this
        // width), so 5 for the chain: one per process and one more for ssh.
        let shown = picture(&deploy(), 12, 60);
        let ssh_rows = shown
            .lines()
            .skip_while(|l| !l.contains("└─ ssh"))
            .take_while(|l| !l.contains("[y]"))
            .count();
        assert_eq!(ssh_rows, 2, "{shown}");
    }

    /// On every screen up to `max_rows` x `max_cols`, `request`'s prompt is
    /// refused or drawn inside it as a box of equal rows, with the last
    /// column free (no wrap, no scroll), centred: as many columns on its
    /// left as on its right.
    fn assert_fits_or_is_refused(request: &ShownRequest, max_rows: u16, max_cols: u16) {
        for rows in 1..=max_rows {
            for cols in 1..=max_cols {
                let Ok(lines) = layout(request, rows, cols) else {
                    continue;
                };
                let width = columns(&text(&lines[0]));
                for line in &lines {
                    assert!(line.row < rows, "{rows}x{cols}");
                    // No narrower than unicode-width measures the string,
                    // as a terminal may draw it.
                    assert!(text(line).width() <= width, "{rows}x{cols}");
                    assert_eq!(columns(&text(line)), width, "{rows}x{cols}");
                    assert!(usize::from(line.col) + width < usize::from(cols));
                    let left = usize::from(line.col);
                    let right = usize::from(cols) - left - width;
                    assert_eq!(left, right, "{rows}x{cols}");
                    // The answer keys are centred inside the frame too.
                    if let [_, inside, _] = text(line).split('│').collect::<Vec<_>>()[..]
                        && inside.contains("[y]")
                    {
                        let before = inside.len() - inside.trim_start().len();
                        let after = inside.len() - inside.trim_end().len();
                        assert_eq!(before, after, "{rows}x{cols}: {inside:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_size_either_fits_inside_the_screen_or_is_refused() {
        for request in [
            git_push(),
            deploy(),
            request("", &[]),
            // Emoji with a variation selector (U+FE0F), a keycap and a
            // joined sequence: their width as a string differs from the sum
            // of their characters.
            request(
                &"\u{2764}\u{FE0F}".repeat(30),
                &[
                    "git commit -m '\u{2714}\u{FE0F} 1\u{FE0F}\u{20E3} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}'",
                ],
            ),
            // A word followed by a run of spaces inside quotes: the spaces
            // must not be carried past the row's width.
            request(
                "k",
                &[&format!(
                    "sh -c 'echo {}{}'",
                    "a".repeat(40),
                    " ".repeat(30)
                )],
            ),
            // A comment of zero-width characters only.
            request("\u{200B}\u{200B}", &["git push"]),
            // Grapheme clusters wider than any row: emoji joined by
            // U+200D, a run of Hangul leading jamo, an emoji with a run of
            // skin-tone modifiers.
            request(
                "k",
                &[
                    &format!("echo {}", vec!["\u{1F468}"; 60].join("\u{200D}")),
                    &format!("echo {}", "\u{1100}".repeat(150)),
                    &format!("echo \u{1F44D}{}", "\u{1F3FD}".repeat(80)),
                ],
            ),
        ] {
            // A refusal must mean a small screen, not a layout that failed.
            assert!(layout(&request, 40, 120).is_ok(), "{request:?}");
            assert_fits_or_is_refused(&request, 40, 120);
        }
    }

    #[test]
    fn the_narrowest_text_column_holds_the_labels() {
        assert!(answer_keys_width() > LABEL_WIDTH);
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
    fn every_action_fits_the_smallest_screen() {
        for action in [
            Action::Sign(made_up_key("k")),
            Action::Remove(made_up_key("k")),
            Action::RemoveAll,
            Action::RemoveSmartcard {
                provider: "/opt/Made Up Reader/lib/made-up-pkcs11.so".to_owned(),
            },
            Action::Lock,
        ] {
            let mut request = made_up_request("k", vec![argv("git push")]);
            request.action = action;
            let request = request.shown();
            assert!(layout(&request, 24, 35).is_ok(), "{request:?}");
            assert_fits_or_is_refused(&request, 24, 60);
        }
    }

    #[test]
    fn the_smallest_screens_that_hold_a_prompt() {
        let r = request("k", &["git push"]);
        assert!(layout(&r, 24, 35).is_ok());
        assert_eq!(layout(&r, 24, 34), Err(ScreenTooSmall { cols: 34 }));
        // Question, key, fingerprint (4 rows at this width), one command,
        // answer keys, two borders.
        assert!(layout(&r, 10, 35).is_ok());
        assert_eq!(layout(&r, 9, 35), Err(ScreenTooSmall { cols: 35 }));
    }

    #[test]
    fn a_shown_request_puts_no_control_or_bidi_character_on_the_screen() {
        let mut request = made_up_request(
            "a\x1b[2Jb\u{202E}c",
            vec![vec!["echo".to_owned(), "\x07\u{2066}".to_owned()]],
        );
        let Action::Sign(key) = &mut request.action else {
            unreachable!("a made-up request signs")
        };
        key.name.fingerprint = "SHA256:x\u{9b}y".to_owned();
        let shown = picture(&request.shown(), 24, 80);
        assert!(shown.contains(r"a\u{1b}[2Jb\u{202e}c"), "{shown}");
        assert!(shown.contains(r"SHA256:x\u{9b}y"), "{shown}");
        assert!(shown.contains(r"echo '\u{7}\u{2066}'"), "{shown}");
        assert!(!shown.chars().any(|c| c.is_control() && c != '\n'));
    }

    #[test]
    fn each_action_asks_its_own_question() {
        let asking = |action: Action<KeyIdentity>| {
            let mut request = made_up_request("demo@laptop", vec![argv("ssh-add -D")]);
            request.action = action;
            picture(&request.shown(), 24, 80)
        };
        let remove = asking(Action::Remove(made_up_key("demo@laptop")));
        assert!(
            remove.contains("Remove this SSH key from the agent?"),
            "{remove}"
        );
        assert!(remove.contains("Key       demo@laptop"), "{remove}");
        let all = asking(Action::RemoveAll);
        assert!(
            all.contains("Remove every SSH key from the agent?"),
            "{all}"
        );
        assert!(!all.contains("Key "), "{all}");
        assert!(all.contains("Asked by  ssh-add -D"), "{all}");
        let reader = asking(Action::RemoveSmartcard {
            provider: "/usr/lib/made-up-pkcs11.so".to_owned(),
        });
        assert!(
            reader.contains("Reader    /usr/lib/made-up-pkcs11.so"),
            "{reader}"
        );
        let lock = asking(Action::Lock);
        assert!(lock.contains("Lock the SSH agent?"), "{lock}");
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
