//! A closed output pipe ends a command-line tool quietly.
//!
//! `tool | head` closes the tool's standard output on purpose. The Rust
//! runtime ignores `SIGPIPE`, so `println!` turns the failed write into a
//! panic. [`quiet_on_closed_pipe`] installs the one panic hook that recognises
//! that failure, by the message `std` gives it, and ends the process with
//! success and no output; every other panic reaches the previous hook
//! unchanged. Every command-line tool of the workspace calls it first thing in
//! `main` (`docs/CLI-STANDARD.md`).

use std::io::ErrorKind;
use std::panic::{PanicHookInfo, set_hook, take_hook};
use std::process::exit;

/// The prefix of the panic message `std` raises when a `print!` fails.
const PRINT_FAILURE_PREFIX: &str = "failed printing to std";

/// How the operating system words `EPIPE` in the message of that panic.
const BROKEN_PIPE_TEXT: &str = "Broken pipe";

/// Exit status of a tool whose reader went away: success, the consumer chose
/// to stop reading.
pub const CLOSED_PIPE_EXIT_STATUS: i32 = 0;

/// Whether `error` is the write failure of a reader that went away.
#[must_use]
pub fn is_closed_pipe(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::BrokenPipe
}

fn is_closed_pipe_panic(info: &PanicHookInfo<'_>) -> bool {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied());
    message.is_some_and(|message| {
        message.starts_with(PRINT_FAILURE_PREFIX) && message.contains(BROKEN_PIPE_TEXT)
    })
}

/// Make a failed `print!`/`println!` on a closed pipe end the process quietly
/// with [`CLOSED_PIPE_EXIT_STATUS`]. Call once, first thing in `main`.
pub fn quiet_on_closed_pipe() {
    let previous = take_hook();
    set_hook(Box::new(move |info| {
        if is_closed_pipe_panic(info) {
            exit(CLOSED_PIPE_EXIT_STATUS);
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_pipe_is_recognised_and_other_errors_are_not() {
        assert!(is_closed_pipe(&std::io::Error::from(ErrorKind::BrokenPipe)));
        assert!(!is_closed_pipe(&std::io::Error::from(ErrorKind::NotFound)));
    }
}
