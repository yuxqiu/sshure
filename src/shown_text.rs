//! Text from a request (key comments, command lines) as a person is shown
//! it, in the wrapper's prompt or the askpass window. No I/O here.

/// Replaces characters that would act on the terminal instead of being shown
/// (C0/C1 controls, ESC included), the line and paragraph separators U+2028
/// and U+2029 (General_Category Zl and Zp, Unicode 18.0.0 `UnicodeData.txt`),
/// at which a window may break the line, and the default-ignorable
/// characters ([`default_ignorable`]) but the two emoji need, so every field
/// reads exactly as it is, on one line, as wide as it is measured.
/// Command lines can contain anything their programs were started with.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            ZERO_WIDTH_JOINER | VARIATION_SELECTOR_16 => c,
            '\u{2028}' | '\u{2029}' => '?',
            c if c.is_control() || default_ignorable(c) => '?',
            c => c,
        })
        .collect()
}

/// Joins emoji into one (as in a family emoji); kept by [`sanitize`].
pub const ZERO_WIDTH_JOINER: char = '\u{200D}';
/// Asks for the emoji form of the character before it; kept by
/// [`sanitize`].
pub const VARIATION_SELECTOR_16: char = '\u{FE0F}';

/// Whether `c` has the Default_Ignorable_Code_Point property (Unicode 18.0.0
/// `DerivedCoreProperties.txt`, every range). These are invisible where they
/// are supported, and unicode-width 0.2 gives them no width, but a terminal
/// that does not support one may draw it a column wide (the soft hyphen
/// U+00AD, say), so a row of them could run past the box, wrap and draw over
/// the rows below. They include every Bidi_Control character (Unicode 18.0.0
/// `PropList.txt`), which would reorder the text around them.
fn default_ignorable(c: char) -> bool {
    matches!(c,
        '\u{00AD}'
        | '\u{034F}'
        | '\u{061C}'
        | '\u{115F}'..='\u{1160}'
        | '\u{17B4}'..='\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF0}'..='\u{FFF8}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// One argument as a shell would need it typed: bare when nothing in it is
/// special, else in single quotes, or in double quotes when it contains a
/// single quote and nothing that double quotes would expand.
fn quote(arg: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_./:@=,+%".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_owned()
    } else if !arg.contains('\'') {
        format!("'{arg}'")
    } else if !arg.contains(['"', '$', '`', '\\', '!']) {
        format!("\"{arg}\"")
    } else {
        shell_words::quote(arg).into_owned()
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
/// "…" where it was cut and the `kept` part around it. A text within
/// `limit` is kept whole; with no room even for "…", nothing is kept.
pub fn cut(text: &str, limit: usize, size: impl Fn(char) -> usize, kept: Kept) -> String {
    if text.chars().map(&size).sum::<usize>() <= limit {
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
    let start = taken(&mut text.chars(), start_budget, &size);
    let mut end = taken(&mut text.chars().rev(), end_budget, &size);
    end.reverse();
    start
        .into_iter()
        .chain(std::iter::once('…'))
        .chain(end)
        .collect()
}

/// The first characters of `chars` that fit in `budget`, as `size`
/// measures each.
fn taken(
    chars: &mut dyn Iterator<Item = char>,
    budget: usize,
    size: impl Fn(char) -> usize,
) -> Vec<char> {
    let mut used = 0;
    let mut taken = Vec::new();
    for c in chars {
        if used + size(c) > budget {
            break;
        }
        used += size(c);
        taken.push(c);
    }
    taken
}

#[cfg(test)]
mod tests {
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
        assert!(shortened.len() <= 11, "{shortened}");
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
        assert_eq!(quote("it's $HOME"), "'it'\\''s $HOME'");
    }

    #[test]
    fn controls_separators_and_direction_overrides_are_shown_as_question_marks() {
        assert_eq!(
            sanitize("a\nb\x1b[31m\u{202E}c\u{061C}\u{2028}d\u{2029}"),
            "a?b?[31m?c??d?"
        );
    }

    #[test]
    fn invisible_characters_are_shown_as_question_marks_but_emoji_keep_theirs() {
        // Soft hyphen, word joiner, zero width no-break space, Hangul
        // filler, a tag character, variation selector 15.
        assert_eq!(
            sanitize("a\u{00AD}b\u{2060}c\u{FEFF}d\u{3164}e\u{E0041}f\u{FE0E}"),
            "a?b?c?d?e?f?"
        );
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{2764}\u{FE0F}";
        assert_eq!(sanitize(family), family);
    }
}
