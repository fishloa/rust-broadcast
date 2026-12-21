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
    ///
    /// **Every** error a failed write returns must carry the input it was
    /// offered and how far it got as a [`WriteProgress`] payload (readable
    /// with [`write_progress`]): the whole-packet bytes the device accepted
    /// before the failure, and the bytes the call was given. A torn-packet
    /// timeout, a short write, an I/O error mid-burst all count: a host
    /// reports the packets that did not reach the module by sequence, and it
    /// cannot do that from an error that only says `0` or loses the count.
    fn write(&mut self, ts: &[u8]) -> io::Result<()>;

    /// Read descrambled TS into `buf` (sized to a multiple of [`TS_PACKET_SIZE`]);
    /// returns the byte count. `Ok(0)` means none available (non-blocking).
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Wait up to `timeout` for descrambled TS to become readable; `Ok(true)` if
    /// readable.
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
}

/// Payload of a [`io::ErrorKind::WouldBlock`] error a [`CiDataDevice::write`]
/// returns when the device buffer filled before all of the TS was accepted.
/// Read the progress back with [`partial_write_progress`] (or
/// [`write_progress`], which reads it from any write error).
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

/// What a [`CiDataDevice::write`] error says about the input it was given:
/// how many bytes the device accepted before it failed, and how many bytes
/// the failed call was offered. Carried as the payload of the returned
/// `io::Error` on **every** write error, the whole packet count included
/// (not only on a [`PartialWrite`]), so a host can report the packets that
/// did not reach the module exactly.
///
/// Read it with [`write_progress`] (or [`partial_write_progress`] for the
/// buffer-full case alone).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{cause} ({} of {} bytes accepted)", .written, .requested)]
pub struct WriteProgress {
    /// Whole-packet bytes the device accepted before the error, always a
    /// whole number of [`TS_PACKET_SIZE`]-byte packets.
    pub written: usize,
    /// Bytes the failed `write` call was offered.
    pub requested: usize,
    /// The device, for the error message.
    pub device: String,
    /// What went wrong.
    pub cause: String,
}

/// Find a payload of type `T` inside an `io::Error`, **wherever a device
/// wrapped it**: the error's own payload first, then down the
/// [`Error::source`](std::error::Error::source) chain, descending into any
/// `io::Error` met on the way (an `io::Error` does not expose its payload as
/// a source, only through [`io::Error::get_ref`]). A device that adds its own
/// context (the Linux adapter's [`DeviceOpError`](crate::DeviceOpError)) keeps
/// the [`WriteProgress`] / [`PartialWrite`] payload as the *source* of its
/// wrapper error, so searching only the top `get_ref()` level never finds it
/// (#5117).
fn find_payload<T: std::error::Error + 'static>(err: &io::Error) -> Option<&T> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = err
        .get_ref()
        .map(|inner| inner as &(dyn std::error::Error + 'static));
    while let Some(e) = current {
        if let Some(p) = e.downcast_ref::<T>() {
            return Some(p);
        }
        if let Some(inner_io) = e.downcast_ref::<io::Error>()
            && let Some(p) = find_payload::<T>(inner_io)
        {
            return Some(p);
        }
        current = e.source();
    }
    None
}

/// The whole-packet byte count a [`CiDataDevice::write`] error accepted before
/// the device filled, or `None` when `err` carries no [`PartialWrite`] (a
/// buffer-full error), however the device wrapped it. [`write_progress`] reads
/// the progress from any write error.
#[must_use]
pub fn partial_write_progress(err: &io::Error) -> Option<usize> {
    find_payload::<PartialWrite>(err).map(|p| p.written)
}

/// The progress a [`CiDataDevice::write`] error carries structurally: the
/// whole-packet bytes the device accepted before the error, and the bytes
/// the failed call was offered. Every error a [`CiDataDevice::write`] must
/// return carries a [`WriteProgress`] (a [`PartialWrite`] for the
/// buffer-full case is read too); the payload is found wherever the device
/// wrapped it (a [`DeviceOpError`](crate::DeviceOpError) wrapper keeps it as
/// its source). `None` for an error that carries none (an unaligned-buffer
/// rejection, or a foreign device that predates `WriteProgress`: treat it as
/// nothing accepted).
#[must_use]
pub fn write_progress(err: &io::Error) -> Option<(usize, usize)> {
    if let Some(p) = find_payload::<WriteProgress>(err) {
        return Some((p.written, p.requested));
    }
    if let Some(p) = find_payload::<PartialWrite>(err) {
        return Some((p.written, p.requested));
    }
    None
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
    write_and_drain_progress(ci, kept, out, max_stalled_writes)
        .map(|_| ())
        .map_err(|(e, _)| e)
}

/// [`write_and_drain`], returning how many bytes of `kept` the device
/// accepted before a failure: `kept.len()` on `Ok`, and on `Err(e)` the
/// bytes accepted (a whole number of packets), so a caller can report the
/// failed call's packets lost exactly.
pub(crate) fn write_and_drain_progress<C: CiDataDevice>(
    ci: &mut C,
    kept: &[u8],
    out: &mut Vec<u8>,
    max_stalled_writes: u32,
) -> Result<usize, (io::Error, usize)> {
    let mut pending: &[u8] = kept;
    let mut stalled = 0;
    while !pending.is_empty() {
        match ci.write(pending) {
            Ok(()) => break,
            Err(e) => {
                // Every write error carries its progress structurally: an
                // error a device returned without it (a foreign implementation
                // that predates `WriteProgress`) moved nothing.
                let moved = write_progress(&e).map_or(0, |(written, _)| written);
                let moved = moved.min(pending.len()) / TS_PACKET_SIZE * TS_PACKET_SIZE;
                pending = &pending[moved..];
                stalled = if moved == 0 { stalled + 1 } else { 0 };
                if stalled > max_stalled_writes {
                    let accepted = kept.len() - pending.len();
                    return Err((e, accepted));
                }
                if let Err(e) = drain_into(ci, out) {
                    let accepted = kept.len() - pending.len();
                    return Err((e, accepted));
                }
            }
        }
    }
    match drain_into(ci, out) {
        Ok(()) => Ok(kept.len()),
        Err(e) => Err((e, kept.len())),
    }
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
