//! #5115 decision 3: a [`CiDataDevice::write`] error carries the input it
//! was offered and how far the device got as a [`WriteProgress`] payload on
//! every error, not only `PartialWrite`, and `SlotMuxIo::feed_packet`
//! reports the packets that did not reach the module lost by write sequence
//! (so their quarantine drains) with `written`/`requested` on
//! `SlotMuxError::DataWrite` and in the payload.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::device::MockCaDevice;
use dvb_ci_runtime::driver::{Driver, DriverBounds};
use dvb_ci_runtime::slot_mux::{
    CiSlotMux, HolderId, QuarantineTimeout, ServiceKey, SlotMuxError, SlotMuxIo, SourceId,
    WriteOutcome,
};
use dvb_ci_runtime::{CiDataDevice, WriteProgress, partial_write_progress, write_progress};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const SHARED: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);
const SRC: SourceId = SourceId::new(1);

fn ca_descriptor(ca_system_id: u16, pid: Pid) -> [u8; 6] {
    [
        0x09,
        0x04,
        (ca_system_id >> 8) as u8,
        ca_system_id as u8,
        0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
    ]
}

fn pmt(program_number: u16, video: Pid, ecm: Pid) -> Vec<u8> {
    let prog_ca = ca_descriptor(CA_SYSTEM, ecm);
    let es_ca = ca_descriptor(CA_SYSTEM, ecm);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC0 | 0x01);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    body.push(0x1B);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0 | ((es_ca.len() >> 8) as u8 & 0x0F));
    body.push(es_ca.len() as u8);
    body.extend_from_slice(&es_ca);
    body.push(0x0F);
    body.push(0xE0 | ((AUDIO.value() >> 8) as u8 & 0x1F));
    body.push(AUDIO.value() as u8);
    body.push(0xF0);
    body.push(0x00);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

fn packet(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
    let mut p = vec![fill; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x10 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p
}

/// A device whose write fails on a chosen call: `accept` bytes (the whole
/// packets it takes before failing) with a chosen error kind and cause, and
/// no `PartialWrite`/`WriteProgress` payload unless `with_progress`.
struct FailingDevice {
    /// How many whole packets each write accepts before failing. Once the
    /// budget is used the next write succeeds so the test can finish.
    take: usize,
    kind: io::ErrorKind,
    with_progress: bool,
    writes: usize,
    accepted: Vec<u8>,
    loopback: Vec<u8>,
}

impl CiDataDevice for FailingDevice {
    fn write(&mut self, ts: &[u8]) -> io::Result<()> {
        self.writes += 1;
        if self.writes == 1 {
            let take = (self.take * TS_PACKET_SIZE).min(ts.len());
            self.accepted.extend_from_slice(&ts[..take]);
            let cause = "device failed mid-burst".to_owned();
            if self.with_progress {
                return Err(io::Error::new(
                    self.kind,
                    WriteProgress {
                        written: take,
                        requested: ts.len(),
                        device: "test".to_owned(),
                        cause,
                    },
                ));
            }
            return Err(io::Error::new(self.kind, cause));
        }
        self.accepted.extend_from_slice(ts);
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.loopback.len());
        buf[..n].copy_from_slice(&self.loopback[..n]);
        self.loopback.drain(..n);
        Ok(n)
    }

    fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
        Ok(!self.loopback.is_empty())
    }
}

/// A `PartialWrite` error reads through `write_progress` too, and any other
/// write error's payload is read structurally.
#[test]
fn write_progress_reads_full_and_partial_write_errors() {
    let partial = io::Error::new(
        io::ErrorKind::WouldBlock,
        dvb_ci_runtime::PartialWrite {
            written: 376,
            requested: 564,
            device: "ci0".to_owned(),
        },
    );
    assert_eq!(write_progress(&partial), Some((376, 564)));
    let progress = io::Error::new(
        io::ErrorKind::TimedOut,
        WriteProgress {
            written: 188,
            requested: 376,
            device: "ci0".to_owned(),
            cause: "torn packet timeout".to_owned(),
        },
    );
    assert_eq!(write_progress(&progress), Some((188, 376)));
    assert_eq!(write_progress(&io::Error::other("no payload")), None);
}

/// `feed_packet` of a CAT emission: the device takes part of the set and
/// fails. Every sequence not covered by the bytes the device accepted is
/// reported lost to the mux (the CAT stream is tracked), so its quarantine
/// drains on the loss report instead of timing out, and `DataWrite` carries
/// `written`/`requested`.
#[test]
fn partial_cat_write_reports_the_lost_packets_and_its_progress() {
    let driver: Driver<MockCaDevice> = Driver::new(
        MockCaDevice::new([]),
        DriverBounds::en50221_host(),
        Arc::new(|| None),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_cat(
        SRC,
        &dvb_si::tables::cat::CatSection::parse(&{
            let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
            body.extend_from_slice(&ca_descriptor(CA_SYSTEM, Pid::from_const(0x0A28)));
            let len = body.len() - 3 + 4;
            body[1] = 0xB0 | ((len >> 8) as u8 & 0x0F);
            body[2] = (len & 0xFF) as u8;
            let crc = broadcast_common::crc32_mpeg2::compute(&body);
            body.extend_from_slice(&crc.to_be_bytes());
            body
        })
        .unwrap(),
    )
    .unwrap();
    let raw = pmt(7, SHARED, ECM);
    let section = PmtSection::parse(&raw).unwrap();
    let holder = HolderId::new(1);
    let outcome = mux.prepare_add(holder, SRC, &section).unwrap();
    let dvb_ci_runtime::slot_mux::AddOutcome::Selected { prepared, .. } = outcome else {
        panic!("{outcome:?}");
    };
    mux.commit(prepared).unwrap();

    let dev = FailingDevice {
        take: 0,
        kind: io::ErrorKind::TimedOut,
        with_progress: true,
        writes: 0,
        accepted: Vec::new(),
        loopback: Vec::new(),
    };
    let mut io = SlotMuxIo::with_mux(driver, dev, 0, mux);
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let err = io.feed_packet(SRC, &cat_pkt).unwrap_err();
    let SlotMuxError::DataWrite {
        written,
        requested,
        source,
        ..
    } = &err
    else {
        panic!("a failed write is DataWrite with its progress: {err:?}");
    };
    assert_eq!(*written, 0);
    assert!(requested.is_multiple_of(TS_PACKET_SIZE), "{requested}");
    assert!(
        write_progress(source).is_some(),
        "the device error keeps its WriteProgress payload"
    );
    // The CAT emission's sequence was reported lost; a removal then drains
    // on the loss report (no timeout in this mux: `QuarantineTimeout::never`).
    let key = ServiceKey::new(SRC, dvb_ci_runtime::slot_mux::ProgramNumber::new(7));
    let outcome = io.mux_mut().prepare_remove(holder, key).unwrap();
    let dvb_ci_runtime::slot_mux::RemoveOutcome::Released { prepared, .. } = outcome else {
        panic!("last holder");
    };
    io.mux_mut().commit(prepared).unwrap();
    assert!(
        !io.mux().is_pid_quarantined(mpeg_ts::pid::well_known::CAT),
        "the CAT stream's lost sequence drained its watermark"
    );
}

/// A device that returns a write error **without** a payload (a foreign
/// implementation) is read as nothing accepted: `feed_packet` reports the
/// packet's sequence lost (the whole write) and succeeds on retry.
#[test]
fn feed_packet_lost_packet_drains_without_a_progress_payload() {
    let driver: Driver<MockCaDevice> = Driver::new(
        MockCaDevice::new([]),
        DriverBounds::en50221_host(),
        Arc::new(|| None),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let raw = pmt(7, SHARED, ECM);
    let section = PmtSection::parse(&raw).unwrap();
    let holder = HolderId::new(1);
    let outcome = mux.prepare_add(holder, SRC, &section).unwrap();
    let dvb_ci_runtime::slot_mux::AddOutcome::Selected { prepared, .. } = outcome else {
        panic!("{outcome:?}");
    };
    mux.commit(prepared).unwrap();
    let slot_video = mux.slot_pid(SRC, SHARED).unwrap();
    let dev = FailingDevice {
        take: 0,
        kind: io::ErrorKind::BrokenPipe,
        with_progress: false,
        writes: 0,
        accepted: Vec::new(),
        loopback: Vec::new(),
    };
    let mut io = SlotMuxIo::with_mux(driver, dev, 0, mux);
    let pkt = packet(SHARED, 0, 0x11);
    let err = io.feed_packet(SRC, &pkt).unwrap_err();
    let SlotMuxError::DataWrite {
        written, requested, ..
    } = err
    else {
        panic!("{err:?}");
    };
    assert_eq!(written, 0);
    assert_eq!(requested, TS_PACKET_SIZE);
    let key = ServiceKey::new(SRC, dvb_ci_runtime::slot_mux::ProgramNumber::new(7));
    let outcome = io.mux_mut().prepare_remove(holder, key).unwrap();
    let dvb_ci_runtime::slot_mux::RemoveOutcome::Released { prepared, .. } = outcome else {
        panic!("last holder");
    };
    io.mux_mut().commit(prepared).unwrap();
    // The loss is recorded on the stream; the next sweep releases the
    // quarantine (the drain is released inside the mux on a control call or
    // a read-back, and this mux has no timeout fallback).
    let released = io.mux().release_expired(Duration::from_secs(1));
    assert!(!released.any_timed_out(), "{released:?}");
    assert!(released.drained >= 1, "{released:?}");
    assert!(
        !io.mux().is_pid_quarantined(slot_video),
        "the lost packet's sequence drained the watermark"
    );
    let _ = WriteOutcome::Filtered;
}

/// #5117: the accessors must find the progress payload **however the device
/// wrapped it**. `LinuxCiDataDevice::write` wraps every write error in a
/// `DeviceOpError` (operation + device context), keeping the `WriteProgress`
/// as the wrapper's source; a host calling `write_progress` on the error it
/// got back must still see `written`.
///
/// The errors are built the way `LinuxCiDataDevice::write` builds them:
/// `DeviceOpError::wrap` around a `WriteProgress` payload for a torn-write
/// timeout (`TimedOut`), an `EIO` and a `WriteZero` (the three error kinds
/// that path produces), plus a bare `WriteProgress` (an unwrapped device).
#[test]
fn write_progress_through_device_op_error_wrap_finds_the_payload() {
    use dvb_ci_runtime::DeviceOpError;

    let wrap_like_linux =
        |kind: io::ErrorKind, written: usize, requested: usize, cause: &str| -> io::Error {
            DeviceOpError::wrap(
                format!("write (0 of {requested} bytes)"),
                "/dev/dvb/adapter0/ci0",
                io::Error::new(
                    kind,
                    WriteProgress {
                        written,
                        requested,
                        device: "/dev/dvb/adapter0/ci0".to_owned(),
                        cause: cause.to_owned(),
                    },
                ),
            )
        };

    // Torn-write timeout: the whole packets accepted before the half-written
    // packet are reported as `written`.
    let torn = wrap_like_linux(
        io::ErrorKind::TimedOut,
        2 * TS_PACKET_SIZE,
        4 * TS_PACKET_SIZE,
        "CI data device stayed full with a TS packet half written",
    );
    assert_eq!(torn.kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        write_progress(&torn),
        Some((2 * TS_PACKET_SIZE, 4 * TS_PACKET_SIZE)),
        "a wrapped torn-write timeout keeps its written count"
    );

    // EIO part way through the burst.
    let eio = wrap_like_linux(
        io::ErrorKind::Other,
        TS_PACKET_SIZE,
        3 * TS_PACKET_SIZE,
        "io error",
    );
    assert_eq!(
        write_progress(&eio),
        Some((TS_PACKET_SIZE, 3 * TS_PACKET_SIZE)),
        "a wrapped EIO keeps its written count"
    );

    // WriteZero: the device accepted 0 bytes of the call.
    let zero = wrap_like_linux(
        io::ErrorKind::WriteZero,
        0,
        TS_PACKET_SIZE,
        "CI data device accepted 0 bytes",
    );
    assert_eq!(
        write_progress(&zero),
        Some((0, TS_PACKET_SIZE)),
        "a wrapped WriteZero keeps its written count"
    );

    // A wrapped `PartialWrite` (buffer full at a packet boundary) is found
    // through the wrapper too, for both accessors.
    let partial = DeviceOpError::wrap(
        "write (0 of 376 bytes)",
        "/dev/dvb/adapter0/ci0",
        io::Error::new(
            io::ErrorKind::WouldBlock,
            dvb_ci_runtime::PartialWrite {
                written: TS_PACKET_SIZE,
                requested: 2 * TS_PACKET_SIZE,
                device: "/dev/dvb/adapter0/ci0".to_owned(),
            },
        ),
    );
    assert_eq!(
        write_progress(&partial),
        Some((TS_PACKET_SIZE, 2 * TS_PACKET_SIZE))
    );
    assert_eq!(partial_write_progress(&partial), Some(TS_PACKET_SIZE));

    // The unwrapped shapes still read as before.
    let bare = io::Error::new(
        io::ErrorKind::TimedOut,
        WriteProgress {
            written: TS_PACKET_SIZE,
            requested: 2 * TS_PACKET_SIZE,
            device: "ci0".to_owned(),
            cause: "bare".to_owned(),
        },
    );
    assert_eq!(
        write_progress(&bare),
        Some((TS_PACKET_SIZE, 2 * TS_PACKET_SIZE))
    );
    let bare_partial = io::Error::new(
        io::ErrorKind::WouldBlock,
        dvb_ci_runtime::PartialWrite {
            written: TS_PACKET_SIZE,
            requested: 2 * TS_PACKET_SIZE,
            device: "ci0".to_owned(),
        },
    );
    assert_eq!(
        write_progress(&bare_partial),
        Some((TS_PACKET_SIZE, 2 * TS_PACKET_SIZE))
    );
    assert_eq!(partial_write_progress(&bare_partial), Some(TS_PACKET_SIZE));
    assert_eq!(write_progress(&io::Error::other("no payload")), None);
    assert_eq!(
        partial_write_progress(&io::Error::other("no payload")),
        None
    );
}
