//! The CI **TS data-plane** device: [`CiDataDevice`].
//!
//! Separate-CI hardware (CXD2099-class CI bridges — a PCIe/USB CI card with no
//! integrated demod) exposes two devices. The **control plane** is the CA device
//! ([`CaDevice`](crate::device::CaDevice), `caM`): the EN 50221 APDU exchange
//! (resource manager, sessions, `ca_pmt`). The **data plane** is `ciM`: the host
//! **writes** the scrambled Transport Stream into it and **reads** the
//! descrambled TS back out. This module abstracts the data plane the same way
//! [`CaDevice`](crate::device::CaDevice) abstracts the control plane, so the
//! host-fed descramble path can be driven by a real device (`linux` feature) or
//! an in-memory mock.
//!
//! All TS I/O is in whole 188-byte packets ([`TS_PACKET_SIZE`]); a non-aligned
//! buffer is rejected with [`io::ErrorKind::InvalidInput`].

use std::io;
use std::time::Duration;

/// MPEG-2 TS packet length (ISO/IEC 13818-1): 188 bytes.
use mpeg_ts::ts::TS_PACKET_SIZE;

/// The TS data-plane device of a separate-CI module (`/dev/dvb/adapterN/ciM`).
///
/// The host pushes scrambled TS in with [`write`](Self::write) and pulls the
/// descrambled TS out with [`read`](Self::read). Implementations:
/// [`MockCiDataDevice`] (in-memory, for tests + differential harness) and, with
/// the `linux` feature, a device over `/dev/dvb/.../ci`.
pub trait CiDataDevice {
    /// Write scrambled TS to the module. `ts` must be a whole number of
    /// [`TS_PACKET_SIZE`]-byte packets.
    ///
    /// An implementation must never leave a packet half written. When the
    /// device cannot take all of `ts` (its buffer is full) it returns an
    /// [`io::ErrorKind::WouldBlock`] error carrying a [`PartialWrite`] — read
    /// it with [`partial_write_progress`] — whose `written` is the number of
    /// whole-packet bytes the device did accept, so the caller can resume
    /// after them (see [`CaDescrambler::feed_ts`](crate::descrambler::CaDescrambler::feed_ts),
    /// which drains the device and retries the unsent tail).
    fn write(&mut self, ts: &[u8]) -> io::Result<()>;

    /// Read descrambled TS into `buf` (sized to a multiple of [`TS_PACKET_SIZE`]);
    /// returns the byte count. `Ok(0)` means none available (non-blocking).
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Wait up to `timeout` for descrambled TS to become readable; `Ok(true)` if
    /// readable.
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
}

/// Payload of the [`io::ErrorKind::WouldBlock`] error a [`CiDataDevice::write`]
/// returns when the device buffer filled before all of the TS was accepted.
/// Read it back with [`partial_write_progress`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{device}: device buffer full, {written} of {requested} bytes ({} packets) written", .written / TS_PACKET_SIZE)]
pub struct PartialWrite {
    /// Bytes the device accepted — always a whole number of
    /// [`TS_PACKET_SIZE`]-byte packets (never a torn packet).
    pub written: usize,
    /// Bytes the caller asked to write.
    pub requested: usize,
    /// The device, for the error message.
    pub device: String,
}

/// The whole-packet byte count a [`CiDataDevice::write`] error accepted before
/// the device filled, or `None` when `err` is not a [`PartialWrite`].
#[must_use]
pub fn partial_write_progress(err: &io::Error) -> Option<usize> {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<PartialWrite>())
        .map(|p| p.written)
}

/// Whole packets drained from the data device per `read` call: a batch
/// buffer size, not a wire value.
const READ_BATCH_PACKETS: usize = 32;

/// Write `kept` to the device, draining descrambled output into `out`.
/// Shared by [`CaDescrambler`](crate::descrambler::CaDescrambler) and
/// [`SlotMuxIo`](crate::slot_mux::SlotMuxIo).
///
/// A full device buffer is not fatal: the device reports the whole packets it
/// took ([`PartialWrite`]), and draining the descrambled output is what makes
/// room, so drain and retry the unsent tail. Give up only after
/// `max_stalled_writes` consecutive rounds that moved nothing.
pub(crate) fn write_and_drain<C: CiDataDevice>(
    ci: &mut C,
    kept: &[u8],
    out: &mut Vec<u8>,
    max_stalled_writes: u32,
) -> io::Result<()> {
    let mut pending: &[u8] = kept;
    let mut stalled = 0;
    while !pending.is_empty() {
        match ci.write(pending) {
            Ok(()) => break,
            Err(e) => {
                let Some(written) = partial_write_progress(&e) else {
                    return Err(e);
                };
                let written = written.min(pending.len()) / TS_PACKET_SIZE * TS_PACKET_SIZE;
                pending = &pending[written..];
                stalled = if written == 0 { stalled + 1 } else { 0 };
                if stalled > max_stalled_writes {
                    return Err(e);
                }
                drain_into(ci, out)?;
            }
        }
    }
    drain_into(ci, out)
}

/// Read everything the module has descrambled so far into `out`.
pub(crate) fn drain_into<C: CiDataDevice>(ci: &mut C, out: &mut Vec<u8>) -> io::Result<()> {
    let mut buf = [0u8; READ_BATCH_PACKETS * TS_PACKET_SIZE];
    loop {
        let n = ci.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Reject a buffer that is not a whole number of TS packets.
fn check_aligned(len: usize, what: &'static str) -> io::Result<()> {
    if len.is_multiple_of(TS_PACKET_SIZE) {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, what))
    }
}

/// In-memory [`CiDataDevice`] for tests and the differential harness.
///
/// - `descrambled` is a scripted queue of TS the "module" returns; each
///   [`read`](CiDataDevice::read) pops one entry (the "scripted descramble").
/// - every byte the host writes is recorded in `written`, so a test (or a
///   byte-exact comparison against an external reference) can assert the exact
///   scrambled TS that was pushed in.
#[derive(Debug, Default)]
pub struct MockCiDataDevice {
    /// Scripted descrambled-TS the module returns to the host (FIFO).
    pub descrambled: std::collections::VecDeque<Vec<u8>>,
    /// Scrambled TS the host wrote, in order.
    pub written: Vec<Vec<u8>>,
}

impl MockCiDataDevice {
    /// New mock returning the given descrambled-TS script.
    #[must_use]
    pub fn new(descrambled: impl IntoIterator<Item = Vec<u8>>) -> Self {
        Self {
            descrambled: descrambled.into_iter().collect(),
            written: Vec::new(),
        }
    }

    /// All scrambled TS the host wrote, concatenated.
    #[must_use]
    pub fn written_ts(&self) -> Vec<u8> {
        self.written.iter().flatten().copied().collect()
    }
}

impl CiDataDevice for MockCiDataDevice {
    fn write(&mut self, ts: &[u8]) -> io::Result<()> {
        check_aligned(ts.len(), "write not a multiple of 188 bytes")?;
        self.written.push(ts.to_vec());
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check_aligned(buf.len(), "read buffer not a multiple of 188 bytes")?;
        match self.descrambled.pop_front() {
            Some(ts) => {
                let n = ts.len().min(buf.len());
                buf[..n].copy_from_slice(&ts[..n]);
                Ok(n)
            }
            None => Ok(0),
        }
    }

    fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
        Ok(!self.descrambled.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_write_displays_progress_in_bytes_and_packets() {
        let e = PartialWrite {
            written: 376,
            requested: 564,
            device: "/dev/dvb/adapter0/sec0".to_string(),
        };
        assert_eq!(
            e.to_string(),
            "/dev/dvb/adapter0/sec0: device buffer full, 376 of 564 bytes (2 packets) written"
        );
        assert!(std::error::Error::source(&e).is_none());
    }

    fn packet(fill: u8) -> Vec<u8> {
        let mut p = vec![fill; TS_PACKET_SIZE];
        p[0] = 0x47; // sync byte
        p
    }

    #[test]
    fn mock_records_writes_and_replays_descrambled() {
        let mut dev = MockCiDataDevice::new([packet(0xAA), packet(0xBB)]);
        dev.write(&packet(0x11)).unwrap();
        dev.write(&packet(0x22)).unwrap();

        let mut buf = [0u8; TS_PACKET_SIZE];
        assert!(dev.poll(Duration::ZERO).unwrap());
        assert_eq!(dev.read(&mut buf).unwrap(), TS_PACKET_SIZE);
        assert_eq!(buf[1], 0xAA);
        assert_eq!(dev.read(&mut buf).unwrap(), TS_PACKET_SIZE);
        assert_eq!(buf[1], 0xBB);
        assert_eq!(dev.read(&mut buf).unwrap(), 0); // drained
        assert!(!dev.poll(Duration::ZERO).unwrap());

        assert_eq!(dev.written_ts().len(), 2 * TS_PACKET_SIZE);
    }

    #[test]
    fn partial_write_display_names_device_and_progress() {
        let err = PartialWrite {
            written: 188,
            requested: 376,
            device: "ci0".to_string(),
        };
        let text = err.to_string();
        assert!(text.contains("ci0"), "{text}");
        assert!(text.contains("188 of 376"), "{text}");
        assert!(text.contains("1 packets"), "{text}");
    }

    #[test]
    fn rejects_unaligned_io() {
        let mut dev = MockCiDataDevice::new([]);
        assert_eq!(
            dev.write(&[0x47; 100]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let mut buf = [0u8; 100];
        assert_eq!(
            dev.read(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
