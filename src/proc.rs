//! Splitting `/proc/<pid>/cmdline` into arguments, one way for every
//! caller. Each caller reads the file itself, with its own rule for a
//! process that is gone: the agent shows a caller gone as an empty
//! command line, and `shell-init` takes its own shell gone as an error.

/// The arguments in the contents of `/proc/<pid>/cmdline`: each one ends in
/// a null byte, and an empty argument is one too (proc_pid_cmdline(5),
/// man-pages 6.20). A process that rewrote its command line may leave the
/// last null byte out. A zombie's file is empty (same page).
pub fn arguments(cmdline: &[u8]) -> Vec<&[u8]> {
    if cmdline.is_empty() {
        return Vec::new();
    }
    cmdline
        .strip_suffix(b"\0")
        .unwrap_or(cmdline)
        .split(|&byte| byte == 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_split_at_null_bytes_and_empty_ones_kept() {
        let arguments = |cmdline: &'static [u8]| arguments(cmdline);
        assert_eq!(
            arguments(b"ssh\0git@example.org\0git-receive-pack 'demo.git'\0"),
            [
                &b"ssh"[..],
                b"git@example.org",
                b"git-receive-pack 'demo.git'"
            ]
        );
        assert_eq!(arguments(b"bash\0-l\0\0"), [&b"bash"[..], b"-l", b""]);
        assert_eq!(arguments(b"a\0\0b\0"), [&b"a"[..], b"", b"b"]);
        assert_eq!(
            arguments(b"title set by the process"),
            [&b"title set by the process"[..]]
        );
        assert_eq!(arguments(b""), Vec::<&[u8]>::new());
    }
}
