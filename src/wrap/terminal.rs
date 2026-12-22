//! The outer terminal: its size, and raw mode while the wrapper runs.

use std::num::NonZeroU16;
use std::os::fd::BorrowedFd;

use anyhow::Context;
use portable_pty::PtySize;
use rustix::termios::{self, OptionalActions, Termios};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TerminalSize {
    pub(super) rows: NonZeroU16,
    pub(super) cols: NonZeroU16,
    pixel_width: u16,
    pixel_height: u16,
}

impl TerminalSize {
    /// The terminal's size, or `None` if it has no rows or no columns.
    pub(super) fn read(fd: BorrowedFd<'_>) -> anyhow::Result<Option<Self>> {
        let size = termios::tcgetwinsize(fd).context("reading the terminal size")?;
        let (Some(rows), Some(cols)) = (NonZeroU16::new(size.ws_row), NonZeroU16::new(size.ws_col))
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            rows,
            cols,
            pixel_width: size.ws_xpixel,
            pixel_height: size.ws_ypixel,
        }))
    }

    /// The same size, for the program's pty.
    pub(super) fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows.get(),
            cols: self.cols.get(),
            pixel_width: self.pixel_width,
            pixel_height: self.pixel_height,
        }
    }
}

/// The outer terminal in raw mode, entered in two steps; its settings are
/// restored when dropped.
pub(super) struct RawMode<'fd> {
    fd: BorrowedFd<'fd>,
    saved: Termios,
}

impl<'fd> RawMode<'fd> {
    /// Raw input: keys typed from now on are neither echoed nor turned into
    /// signals, and wait for the wrapper to read them. Output is still
    /// processed (a `\n` also returns the cursor), for a notice printed
    /// before the program starts.
    pub(super) fn enter_input(fd: BorrowedFd<'fd>) -> anyhow::Result<Self> {
        let saved = termios::tcgetattr(fd).context("reading terminal settings")?;
        let mut raw = saved.clone();
        raw.make_raw();
        raw.output_modes = saved.output_modes;
        termios::tcsetattr(fd, OptionalActions::Now, &raw).context("entering raw mode")?;
        Ok(Self { fd, saved })
    }

    /// Raw output as well, for the program's output, which its own pty
    /// has processed already.
    pub(super) fn enter_output(&self) -> anyhow::Result<()> {
        let mut raw = self.saved.clone();
        raw.make_raw();
        termios::tcsetattr(self.fd, OptionalActions::Now, &raw).context("entering raw mode")
    }
}

impl Drop for RawMode<'_> {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(self.fd, OptionalActions::Now, &self.saved);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A terminal of `rows` x `cols` cells, with no size in pixels.
    pub(in crate::wrap) fn made_up_size(rows: u16, cols: u16) -> TerminalSize {
        TerminalSize {
            rows: NonZeroU16::new(rows).unwrap(),
            cols: NonZeroU16::new(cols).unwrap(),
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}
