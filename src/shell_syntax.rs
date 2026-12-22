//! The shell languages sshure prints code in, and quoting a word for
//! each: `sshure shell-init`'s line and the agent's announcement.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

/// The language of the code printed: POSIX sh (bash and zsh read it too),
/// or fish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Syntax {
    #[value(alias = "bash", alias = "zsh")]
    Sh,
    Fish,
}

/// `word` in single quotes, where `syntax` takes it as it is. POSIX sh
/// gives no character in single quotes a meaning, so a quote ends the
/// quoting and is written `\'` (POSIX.1-2017 XCU 2.2.2); fish reads `\'`
/// and `\\` in them as a quote and a backslash (fish 4.0 `doc_src/language.rst`,
/// "Quotes").
pub(crate) fn quoted(word: &OsStr, syntax: Syntax) -> Vec<u8> {
    let mut quoted = vec![b'\''];
    for &byte in word.as_bytes() {
        match (syntax, byte) {
            (Syntax::Sh, b'\'') => quoted.extend_from_slice(b"'\\''"),
            (Syntax::Fish, b'\'' | b'\\') => quoted.extend_from_slice(&[b'\\', byte]),
            _ => quoted.push(byte),
        }
    }
    quoted.push(b'\'');
    quoted
}
