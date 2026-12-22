//! Text from a request (key comments, command lines) as a person is shown
//! it, in the wrapper's prompt or the askpass window. No I/O here.

use unicode_segmentation::UnicodeSegmentation;

/// `text` with every character that does not read as itself written as its
/// escape (`char::escape_default`: `\n`, `\t`, `\r`, else `\u{1b}` and the
/// like), and every backslash as `\\`, so each escape means one thing. A
/// character does not read as itself if it would act on the terminal (C0/C1
/// controls, ESC included), is a line or paragraph separator, U+2028 or
/// U+2029 (General_Category Zl and Zp, Unicode 18.0.0 `UnicodeData.txt`),
/// at which a window may break the line, or is default-ignorable
/// ([`default_ignorable`]) but one of the two emoji need. Every field then
/// reads exactly as it is, on one line, as wide as it is measured. Command
/// lines can contain anything their programs were started with.
pub fn sanitize(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' || !reads_as_itself(c) {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
    }
    shown
}

/// Whether `c` is shown as it is by [`sanitize`].
fn reads_as_itself(c: char) -> bool {
    match c {
        ZERO_WIDTH_JOINER | VARIATION_SELECTOR_16 => true,
        '\u{2028}' | '\u{2029}' => false,
        c => !c.is_control() && !default_ignorable(c),
    }
}

/// Joins emoji into one (as in a family emoji); kept by [`sanitize`].
pub const ZERO_WIDTH_JOINER: char = '\u{200D}';
/// Asks for the emoji form of the character before it; kept by
/// [`sanitize`].
pub const VARIATION_SELECTOR_16: char = '\u{FE0F}';

/// Whether `c` has the Default_Ignorable_Code_Point property, from ICU4X's
/// Unicode data (`icu_properties` 2.4.0, Unicode 18.0.0). These are
/// invisible where they are supported, and unicode-width 0.2 gives them no
/// width, but a terminal that does not support one may draw it a column
/// wide (the soft hyphen U+00AD, say), so a row of them could run past the
/// box, wrap and draw over the rows below. They include every Bidi_Control
/// character (Unicode 18.0.0 `PropList.txt`), which would reorder the text
/// around them.
fn default_ignorable(c: char) -> bool {
    icu_properties::CodePointSetData::new::<icu_properties::props::DefaultIgnorableCodePoint>()
        .contains(c)
}

/// One argument, as [`sanitize`] gave it, as it is shown: bare when nothing
/// in it is special, else in single quotes, or in double quotes when it
/// contains a single quote and nothing a shell expands in double quotes,
/// so it reads as typed. Else it is in single quotes with each single
/// quote written `\'`, in the escapes `sanitize` writes.
fn quote(arg: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_./:@=,+%".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_owned()
    } else if !arg.contains('\'') {
        format!("'{arg}'")
    } else if !arg.contains(['"', '$', '`', '\\', '!']) {
        format!("\"{arg}\"")
    } else {
        format!("'{}'", arg.replace('\'', "\\'"))
    }
}

/// `argv` as one line, each argument quoted as by [`quote`], with the empty
/// arguments it ends in counted instead: `zsh (4087 empty arguments)`. A
/// process that rewrote its command line in place leaves the rest of the
/// old one as null bytes, each read as an empty argument (OpenSSH 10.6p2
/// `openbsd-compat/setproctitle.c` pads with `'\0'`; DECISIONS, "Text from
/// requests"). The count is not quoted, and an argument with `(` is, so it
/// cannot be taken for one.
pub fn command_line(argv: &[String]) -> String {
    let kept = argv
        .iter()
        .rposition(|arg| !arg.is_empty())
        .map_or(0, |last| last + 1);
    let mut words: Vec<String> = argv[..kept].iter().map(|arg| quote(arg)).collect();
    match argv.len() - kept {
        0 => {}
        1 => words.push("(1 empty argument)".to_owned()),
        empty => words.push(format!("({empty} empty arguments)")),
    }
    words.join(" ")
}

/// The part of a text that [`cut`] keeps in view.
#[derive(Clone, Copy)]
pub enum Kept {
    Start,
    End,
    /// Half the room each, so both a program and its last arguments (often
    /// the host) stay in view.
    StartAndEnd,
}

/// `text` cut to at most `limit`, as `size` measures each character, with
/// "…" where it was cut and the `kept` part around it, never inside a unit
/// ([`units`]). A text within `limit` is kept whole; with no room even for
/// "…", nothing is kept. Its backslashes are read as [`sanitize`] writes
/// them, so `text` is built from shown text.
pub fn cut(text: &str, limit: usize, size: impl Fn(char) -> usize, kept: Kept) -> String {
    let unit_size = |unit: &str| unit.chars().map(&size).sum::<usize>();
    if unit_size(text) <= limit {
        return text.to_owned();
    }
    let Some(budget) = limit.checked_sub(size('…')) else {
        return String::new();
    };
    let (start_budget, end_budget) = match kept {
        Kept::Start => (budget, 0),
        Kept::End => (0, budget),
        Kept::StartAndEnd => (budget - budget / 2, budget / 2),
    };
    let units = units(text);
    let start = taken(units.iter().copied(), start_budget, unit_size);
    let mut end = taken(units.iter().rev().copied(), end_budget, unit_size);
    end.reverse();
    format!("{}…{}", start.concat(), end.concat())
}

/// The first of `units` that fit in `budget`, as `size` measures each.
fn taken<'a>(
    units: impl Iterator<Item = &'a str>,
    budget: usize,
    size: impl Fn(&str) -> usize,
) -> Vec<&'a str> {
    let mut used = 0;
    let mut taken = Vec::new();
    for unit in units {
        if used + size(unit) > budget {
            break;
        }
        used += size(unit);
        taken.push(unit);
    }
    taken
}

/// `text` in the pieces that cutting and wrapping never split: each escape
/// [`sanitize`] writes (`\n`, `\\`, `\u{1b}`; [`quote`] adds `\'`), found
/// from its backslash since `sanitize` doubles every other one, and each
/// extended grapheme cluster between them (Unicode Standard Annex #29, by
/// unicode-segmentation): a letter with its combining marks, a flag, emoji
/// joined into one. A backslash that starts no `\u{hex}` is taken with the
/// one character after it, as the other escapes are.
pub fn units(text: &str) -> Vec<&str> {
    let mut units = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        units.extend(rest[..at].graphemes(true));
        let escape = &rest[at..];
        let len = match escape[1..].chars().next() {
            Some('u') => unicode_escape_len(escape).unwrap_or(2),
            Some(c) => 1 + c.len_utf8(),
            None => 1,
        };
        units.push(&escape[..len]);
        rest = &escape[len..];
    }
    units.extend(rest.graphemes(true));
    units
}

/// The length of the `\u{hex}` that `escape` starts with, if it does.
fn unicode_escape_len(escape: &str) -> Option<usize> {
    let digits = escape.strip_prefix("\\u{")?;
    let end = digits.find('}')?;
    (end > 0 && digits[..end].chars().all(|c| c.is_ascii_hexdigit()))
        .then_some("\\u{".len() + end + 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_long_text_keeps_its_start_and_its_end() {
        let bytes = |c: char| c.len_utf8();
        let text = format!("ssh -o SetEnv=X={} demo.example.org", "x".repeat(300));
        let shortened = cut(&text, 40, bytes, Kept::StartAndEnd);
        assert!(shortened.starts_with("ssh -o SetEnv=X=x"), "{shortened}");
        assert!(shortened.ends_with("x demo.example.org"), "{shortened}");
        assert_eq!(shortened.len(), 40);
        assert_eq!(cut("short", 40, bytes, Kept::StartAndEnd), "short");
        // Multi-byte characters are kept whole.
        let shortened = cut(&"é".repeat(30), 11, bytes, Kept::StartAndEnd);
        assert_eq!(shortened, "éé…éé");
    }

    #[test]
    fn the_empty_arguments_a_command_line_ends_in_are_counted() {
        let line =
            |argv: &[&str]| command_line(&argv.iter().map(ToString::to_string).collect::<Vec<_>>());
        let mut padded = vec!["/run/made-up/zsh"];
        padded.extend(std::iter::repeat_n("", 4087));
        assert_eq!(line(&padded), "/run/made-up/zsh (4087 empty arguments)");
        assert_eq!(line(&["bash", "-l", ""]), "bash -l (1 empty argument)");
        // Empty arguments before the last one stay where they are.
        assert_eq!(line(&["printf", "", "x"]), "printf '' x");
        assert_eq!(line(&["", ""]), "(2 empty arguments)");
        assert_eq!(line(&["ssh", "example.org"]), "ssh example.org");
        // An argument that looks like the count is quoted.
        assert_eq!(
            line(&["echo", "(1 empty argument)"]),
            "echo '(1 empty argument)'"
        );
    }

    #[test]
    fn arguments_are_quoted_the_readable_way() {
        assert_eq!(quote("main"), "main");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("git-receive-pack 'x'"), "\"git-receive-pack 'x'\"");
        assert_eq!(quote("it's $HOME"), "'it\\'s $HOME'");
        // A sanitized argument: the escapes stay as they are.
        assert_eq!(
            quote(&sanitize("line one\nline two")),
            "'line one\\nline two'"
        );
        assert_eq!(quote(&sanitize("it's a\\b")), "'it\\'s a\\\\b'");
    }

    #[test]
    fn controls_separators_and_direction_overrides_are_shown_as_escapes() {
        assert_eq!(
            sanitize("a\nb\x1b[31m\u{202E}c\u{061C}\u{2028}d\u{2029}\t\r"),
            r"a\nb\u{1b}[31m\u{202e}c\u{61c}\u{2028}d\u{2029}\t\r"
        );
    }

    #[test]
    fn a_backslash_is_shown_doubled_so_each_escape_means_one_thing() {
        assert_eq!(sanitize(r"a\nb"), r"a\\nb");
        assert_ne!(sanitize(r"a\nb"), sanitize("a\nb"));
    }

    #[test]
    fn invisible_characters_are_shown_as_escapes_but_emoji_keep_theirs() {
        // Soft hyphen, word joiner, zero width no-break space, Hangul
        // filler, a tag character, variation selector 15.
        assert_eq!(
            sanitize("a\u{00AD}b\u{2060}c\u{FEFF}d\u{3164}e\u{E0041}f\u{FE0E}"),
            r"a\u{ad}b\u{2060}c\u{feff}d\u{3164}e\u{e0041}f\u{fe0e}"
        );
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{2764}\u{FE0F}";
        assert_eq!(sanitize(family), family);
    }

    /// The byte offsets at which `text`'s units ([`units`]) end.
    fn unit_ends(text: &str) -> Vec<usize> {
        units(text)
            .iter()
            .scan(0, |end, unit| {
                *end += unit.len();
                Some(*end)
            })
            .collect()
    }

    /// A man, a woman and a girl joined by ZWJ: one grapheme cluster.
    pub(crate) const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";

    #[test]
    fn escapes_and_grapheme_clusters_are_units() {
        let text = format!(
            "{} {FAMILY}\u{1F1EF}\u{1F1F5}e\u{301}",
            sanitize("a\n\\\x1b")
        );
        assert_eq!(
            units(&text),
            [
                "a",
                r"\n",
                r"\\",
                r"\u{1b}",
                " ",
                FAMILY,
                "\u{1F1EF}\u{1F1F5}",
                "e\u{301}"
            ]
        );
    }

    #[test]
    fn a_backslash_without_a_whole_unicode_escape_takes_one_character() {
        assert_eq!(units(r"\u{zz}"), [r"\u", "{", "z", "z", "}"]);
        assert_eq!(units(r"\u{1b x}"), [r"\u", "{", "1", "b", " ", "x", "}"]);
        assert_eq!(units(r"\u{}"), [r"\u", "{", "}"]);
        assert_eq!(units(r"a\u"), ["a", r"\u"]);
    }

    #[test]
    fn a_cut_never_splits_a_unit() {
        let size = |c: char| usize::from(c != '\u{301}');
        let text = format!(
            "{} {FAMILY} \u{1F1EF}\u{1F1F5} e\u{301}",
            sanitize("a\n\x1b")
        );
        for limit in 0..text.chars().count() {
            for kept in [Kept::Start, Kept::End, Kept::StartAndEnd] {
                let cut = cut(&text, limit, size, kept);
                let (start, end) = cut.split_once('…').unwrap_or((&cut, ""));
                assert!(text.starts_with(start) && text.ends_with(end), "{cut:?}");
                assert!(
                    start.is_empty() || unit_ends(&text).contains(&start.len()),
                    "{limit}: {cut:?}"
                );
                assert!(
                    end.is_empty() || unit_ends(&text).contains(&(text.len() - end.len())),
                    "{limit}: {cut:?}"
                );
            }
        }
        // A mark of no width stays with its letter, not after the "…".
        assert_eq!(cut("abc e\u{301}", 3, size, Kept::Start), "ab…");
        assert_eq!(
            cut("abc\u{1F1EF}\u{1F1F5}e\u{301}", 3, size, Kept::End),
            "…e\u{301}"
        );
    }
}
