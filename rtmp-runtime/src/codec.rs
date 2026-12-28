//! The session error to an [`io::Error`] for the async adapter.

use std::io;

/// A session's protocol error, as the async adapter reports it
/// ([`io::ErrorKind::InvalidData`]).
pub(crate) fn io_err(e: crate::RtmpError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}
