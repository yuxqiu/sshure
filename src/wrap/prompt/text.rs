//! Text as the prompt lays it out: cut or wrapped to a width.

use unicode_width::UnicodeWidthChar;

use crate::shown_text::{Kept, VARIATION_SELECTOR_16, ZERO_WIDTH_JOINER, cut, units};

/// The columns `c` takes; a character with no width (a control) takes
/// none. Every measure of prompt text goes through here.
///
/// The two invisible characters shown text keeps for emoji
/// ([`sanitize`](crate::shown_text::sanitize)) count one column each,
/// though unicode-width 0.2 gives them none, so a row is never narrower
/// than a terminal draws it and its end (the host of a command line)
/// cannot be pushed off the screen by a run of them:
/// - VARIATION SELECTOR-16 (U+FE0F) asks for the emoji form of the
///   character before it, which terminals may draw two columns wide where
///   the character alone is one (unicode-width measures "❤️" as 2 as a
///   string, 1 + 0 by character, `lib.rs`).
/// - A ZERO WIDTH JOINER (U+200D) that a terminal does not support may be
///   drawn a column wide, as any default-ignorable character may.
///
/// A terminal that draws them narrower moves that row's right border in.
pub(super) fn char_columns(c: char) -> usize {
    match c {
        ZERO_WIDTH_JOINER | VARIATION_SELECTOR_16 => 1,
        c => c.width().unwrap_or(0),
    }
}

/// The columns `text` takes, counted one character at a time
/// ([`char_columns`]). Every string in the prompt is measured this way, as
/// [`fit`] and [`wrap`] cut it, so its rows always agree in width.
pub(super) fn columns(text: &str) -> usize {
    text.chars().map(char_columns).sum()
}

/// The `kept` part of `text` in at most `width` columns, with "…" where it
/// was cut.
pub(super) fn fit(text: &str, width: usize, kept: Kept) -> String {
    cut(text, width, char_columns, kept)
}

/// Splits `text` into rows of at most `width` columns, breaking after a
/// space when the row has one and anywhere otherwise, but not inside a
/// unit ([`units`]: an escape or a grapheme cluster) unless the unit alone
/// is wider than a row: a grapheme cluster has no length limit (emoji
/// joined by U+200D, Unicode Standard Annex #29 rule GB11), and one that
/// could not be split would keep the prompt from ever fitting. Spaces at a
/// break stay at the end of the row (and are not drawn), so the rows joined
/// give back `text`.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row: Vec<&str> = Vec::new();
    let mut row_width = 0;
    // The row ends in spaces past the width, which only a break may follow:
    // anything after them, even a unit of no width, would keep them from
    // being trimmed.
    let mut spilled = false;
    let pieces = units(text).into_iter().flat_map(|unit| {
        if columns(unit) <= width {
            vec![unit]
        } else {
            unit.char_indices()
                .map(|(at, c)| &unit[at..at + c.len_utf8()])
                .collect()
        }
    });
    for unit in pieces {
        let w = columns(unit);
        if unit == " " && row_width + w > width {
            row.push(unit);
            spilled = true;
            continue;
        }
        if (row_width + w > width || spilled) && !row.is_empty() {
            spilled = false;
            // Break after the row's last space: right here if the row ends
            // in spaces (which may run past the width), else before its
            // last word, which is carried to the next row.
            let carried = match row.iter().rposition(|u| *u == " ") {
                Some(i) if i > 0 && i + 1 < row.len() => row.split_off(i + 1),
                _ => Vec::new(),
            };
            rows.push(std::mem::replace(&mut row, carried).concat());
            row_width = row.iter().map(|u| columns(u)).sum();
        }
        row.push(unit);
        row_width += w;
    }
    rows.push(row.concat());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shown_text::tests::FAMILY;

    #[test]
    fn a_cut_text_stays_within_its_width() {
        let text = "deploy@example.org";
        for width in 0..=columns(text) {
            for kept in [Kept::Start, Kept::End, Kept::StartAndEnd] {
                let cut = fit(text, width, kept);
                assert!(columns(&cut) <= width, "{width}: {cut:?}");
            }
        }
    }

    #[test]
    fn wrapping_breaks_after_spaces_and_keeps_every_character() {
        let text = "rsync -az build/ deploy@example.org:/srv/www/demo/";
        let rows = wrap(text, 20);
        assert_eq!(rows.concat(), text);
        assert_eq!(rows[0], "rsync -az build/ ");
        assert!(rows.iter().all(|r| super::columns(r.trim_end()) <= 20));
    }

    #[test]
    fn a_character_of_no_width_after_spaces_past_the_width_starts_a_row() {
        for text in [
            format!("a{}\u{301}", " ".repeat(30)),
            format!("a{}\u{301} b", " ".repeat(30)),
        ] {
            let rows = wrap(&text, 5);
            assert_eq!(rows.concat(), text);
            assert!(
                rows.iter().all(|r| super::columns(r.trim_end()) <= 5),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn wrapping_never_splits_an_escape_or_a_grapheme_cluster() {
        let whole = [r"\n", r"\u{1b}", FAMILY, "\u{1F1EF}\u{1F1F5}", "e\u{301}"];
        let text = format!(
            "{} {FAMILY} \u{1F1EF}\u{1F1F5} e\u{301}",
            crate::shown_text::sanitize("git commit -m line one\nline two\x1b[2J")
        );
        // The byte ranges strictly inside each piece that must stay whole.
        let inside: Vec<std::ops::Range<usize>> = whole
            .iter()
            .map(|piece| {
                let at = text.find(piece).unwrap();
                at + 1..at + piece.len()
            })
            .collect();
        // Every row is at least as wide as the widest piece: one wider than
        // the row is split (`a_unit_wider_than_a_row_is_split_so_every_row_fits`).
        let widest = whole.iter().map(|piece| columns(piece)).max().unwrap();
        for width in widest..=columns(&text) {
            let rows = wrap(&text, width);
            assert_eq!(rows.concat(), text);
            let mut end = 0;
            for row in &rows {
                end += row.len();
                assert!(
                    !inside.iter().any(|r| r.contains(&end)),
                    "{width}: {rows:?}"
                );
            }
        }
    }

    #[test]
    fn a_unit_wider_than_a_row_is_split_so_every_row_fits() {
        let joined = vec!["\u{1F468}"; 60].join("\u{200D}");
        let rows = wrap(&joined, 20);
        assert_eq!(rows.concat(), joined);
        assert!(rows.iter().all(|r| columns(r) <= 20), "{rows:?}");
    }
}
