//! A real Claude Code session inside `sshure wrap` signing through
//! `sshure agent`, run by hand (`docs/RUNBOOK.md`, "Check signing from
//! Claude Code").

use std::time::Duration;

mod common;
use common::agents::*;
use common::wait_within;

/// How long a Claude Code session may take to run one command: a bound
/// for the model's replies, not a delay; the wait ends when the prompt
/// appears.
const CLAUDE_DEADLINE: Duration = Duration::from_secs(240);

/// A real Claude Code session inside `sshure wrap` signs through `sshure
/// agent`: the prompt names the key and the command, `y` signs and `n`
/// refuses. Run by hand, since it needs an installed Claude Code and its
/// login (`docs/RUNBOOK.md`, "Check signing from Claude Code"):
/// `SSHURE_CHECK_CLAUDE` is the command that starts it.
#[test]
#[ignore = "needs a logged-in Claude Code, named by SSHURE_CHECK_CLAUDE"]
fn claude_code_signs_through_the_prompt() {
    let claude = std::env::var("SSHURE_CHECK_CLAUDE").expect("SSHURE_CHECK_CLAUDE is not set");
    let home = std::env::var_os("HOME").expect("HOME is not set");
    let agents = Agents::start(&[], &[]);
    agents.add_key_to_backend();
    for (file, answer) in [("allowed.txt", b"y"), ("refused.txt", b"n")] {
        std::fs::write(agents.path(file), "made-up data\n").unwrap();
        let command = format!("ssh-keygen -Y sign -U -f key.pub -n file {file}");
        let script = format!(
            "{claude} -p {} --allowedTools {}; echo finished; read line",
            shell_words::quote(&format!(
                "Run exactly this shell command and nothing else, then reply DONE: {command}"
            )),
            shell_words::quote(&format!("Bash({command})")),
        );
        let mut wrapped = agents.wrap_with_env(&script, &[("HOME", home.clone())]);
        wait_within(
            CLAUDE_DEADLINE,
            "the prompt",
            || {
                wrapped.screen.catch_up();
                wrapped.screen.prompt_is_up()
            },
            || wrapped.contents(),
        );
        let shown = wrapped.contents();
        assert!(shown.contains(COMMENT), "{shown}");
        assert!(shown.contains(&format!("└─ {command}")), "{shown}");
        wrapped.type_keys(answer);
        wait_within(
            CLAUDE_DEADLINE,
            "Claude Code to finish",
            || wrapped.contents().contains("finished"),
            || wrapped.contents(),
        );
        assert_eq!(agents.signed(file), answer == b"y", "{file}");
        finish(wrapped);
    }
    assert!(
        agents.log().contains("refused at the prompt"),
        "{}",
        agents.log()
    );
}
