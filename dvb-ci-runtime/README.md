# dvb-ci-runtime

[![crates.io](https://img.shields.io/crates/v/dvb-ci-runtime.svg)](https://crates.io/crates/dvb-ci-runtime)
[![docs.rs](https://img.shields.io/docsrs/dvb-ci-runtime)](https://docs.rs/dvb-ci-runtime)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](https://blog.rust-lang.org/)
[![license](https://img.shields.io/crates/l/dvb-ci-runtime.svg)](#msrv-and-licence)

Pure-Rust **EN 50221 DVB Common Interface driver runtime**: device I/O, the TPDU
poll loop, SPDU session management and the per-resource state machines that drive
a physical CAM, over the [`dvb-ci`](https://crates.io/crates/dvb-ci) wire codecs.

Built on `dvb-ci`, `dvb-si`, `mpeg-ts` and `broadcast-common`; sync and sans-IO at
its core, with the Linux CA device behind the `linux` feature. The
[crate-root guide](https://docs.rs/dvb-ci-runtime) has the quickstart, the
`How do I...` task index, the module map, feature flags and spec citations.

## What it does / what it does not

**Does.** Drives a Common Interface module end to end: resets the slot, opens the
transport connection, runs the Resource Manager handshake, answers the module's
session opens for the six host-provided resources, surfaces `application_info`,
`ca_info`, `ca_pmt_reply`, MMI and host-control events as `Notification`s, builds
and sends `ca_pmt` for the services you add, and (with a `ci0` data device)
pushes a scrambled TS through the CAM and returns the descrambled TS. It is
sync and sans-IO at its core: the caller owns the clock and the loop.

**Does not.**

- No CI Plus: the runtime does not run CI+ authentication, the Content Control
  resource, multi-stream or any TS 103 205 resource (the `dvb-ci` crate types
  those APDUs; nothing here drives them).
- No Low-Speed Communications, no TS 101 699 extension resources at runtime
  (Resource Manager v2, Power Manager, Download and so on); only the six
  EN 50221 resources listed below are served.
- It does not re-tune on a `host_control` `tune`/`replace` request: it surfaces
  the request and the host acts on it.
- It does not descramble itself; the CAM does. For software CSA see
  [`dvb-csa`](https://crates.io/crates/dvb-csa).
- Linux only for real hardware (the DVB CA/CI devices); other platforms get the
  portable core and the in-memory mocks.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| CENELEC EN 50221 — Common Interface Specification for CA and other DVB Decoder Applications | February 1997 (vendored text) | Transport (Annex A TPDU poll loop), session layer, and the host-provided resources: Resource Manager, Application Information, Conditional Access Support, Date-Time, MMI, Host Control | Partial | Low-Speed Communications not served; Host Control surfaced, not acted on |
| ETSI TS 101 699 — Extensions to the Common Interface Specification | V1.1.1 (1999-11) | None at runtime (wire objects are typed in `dvb-ci`) | Not implemented | Cited by the crate docs for context only |
| Linux DVB CA API (`linux/dvb/ca.h`, kernel `dvb_ca_en50221`) | n/a (kernel ABI) | `CA_RESET`, `CA_GET_SLOT_INFO`, `[slot, connection_id, ...]` frame read/write, `ciM` TS data plane | Full for the calls used | `linux` feature, Linux only |

## Features

| Feature | Default | Effect |
|---|---|---|
| (none) | yes | Portable sync core: `Driver`, `CiStack`, `ManagedCa`, `CaDescrambler`, `MockCaDevice`, `MockCiDataDevice`, `RecordingCaDevice`, `trace`. Needs `std` (no `no_std` claim). |
| `linux` | no | `LinuxCaDevice` (`/dev/dvb/adapterN/caM`), `LinuxCiDataDevice` (`ciM`), `DeviceOpError`, and the `ci-probe` binary (pulls `rustix`, `clap`). |
| `test-seams` | no | Hidden test seams (`#[doc(hidden)]`): `CiSlotMux::{seed_stream_counter, seed_stream_delivered, stream_issued}` move and read a slot PID's write-sequence stream without writing, so the model test and the `ci_slot_mux` fuzz target can reach `SequenceExhausted` and its recovery. Not an API commitment; no runtime behaviour of its own. |

## Quick start

```rust
use std::time::Duration;
use dvb_ci_runtime::{
    Driver, DriverBounds, HotPlug, MockCaDevice, Notification, StackBounds, TransportBounds,
};
use dvb_ci::tpdu::tags;

fn main() -> std::io::Result<()> {
    // Script a module that accepts the transport connection.
    let dev = MockCaDevice::new([vec![tags::C_T_C_REPLY, 0x01, 0x01]]);
    // Every bound is yours: the crate supplies none.
    let bounds = DriverBounds::en50221_host()
        .with_stack(StackBounds::en50221_host()
            .with_transport(TransportBounds::en50221_host()
                .with_poll_interval(Duration::from_millis(100))
                .with_reply_timeout(Duration::from_secs(1))
                .with_max_setup_attempts(5)
                .with_max_reassembly_len(2 * 1024 * 1024)
                .with_max_outbound_queue(64))
            .with_max_sessions(32))
        .with_max_pending_notifications(1024)
        .with_slot_ready_grace(Duration::from_secs(12))
        .with_slot_retry(Duration::from_millis(250));
    let mut driver = Driver::new(dev, bounds, std::sync::Arc::new(|| None));

    driver.init()?; // reset + open the transport connection

    // Pump the device: reads frames when readable, otherwise advances the
    // EN 50221 poll cadence by the timeout.
    for _ in 0..4 {
        driver.pump(Duration::from_millis(100))?;
    }

    // Host-facing events surface here, poll-drained:
    for note in driver.take_notifications() {
        match note {
            Notification::CamReady => { /* now safe to send a ca_pmt */ }
            other => { let _ = other; }
        }
    }

    // ...or delivered by a closure per pump:
    driver.pump_hotplug(Duration::from_millis(100), |hp| match hp {
        HotPlug::CamPresent => { /* CAM (re)inserted: re-send any pending ca_pmt */ }
        HotPlug::CamRemoved => { /* CAM removed: stop descrambling */ }
        _ => {}
    })?;
    Ok(())
}
```

Runnable versions: `examples/mock_cam_session.rs`, `examples/sans_io_core.rs`,
`examples/hot_plug.rs`, `examples/trace_session.rs`, `examples/descrambler_feed.rs`.

## What is implemented

- **Transport** (EN 50221 Annex A TPDU): `Create_T_C` handshake, poll cadence
  (one `T_Data_Last` per module `T_SB`, half-duplex), `T_SB` data-available to
  `T_RCV`, `T_Data_More/Last` reassembly, reply timeout.
- **Session** (SPDU): session table, `create_session`/`close`,
  `session_number` APDU routing. Sessions, one per resource, are bounded by
  the caller's `DriverBounds.stack.max_sessions`: a
  duplicate `open_session_request` for a resource that already has one, or one
  past the bound, is answered `resource_busy`, and each resource handler is
  ticked once per tick however many sessions reach it.
- **Resources**, all host-provided (the module opens the session; the host
  advertises them in its Resource Manager `profile`): Resource Manager
  (handshake to `CamReady`), Application Information, Conditional Access
  (`ca_pmt` / `ca_pmt_reply`), Date-Time (MJD + BCD), MMI (menus and enquiries
  surfaced as `Notification::Mmi`; `Driver::mmi_menu_answer` / `mmi_enquiry_answer`
  / `mmi_cancel` answer them), Host Control (`tune` / `replace` /
  `clear_replace` / `ask_release` surfaced as `Notification::HostControl`).
- **Descramble helper**: `Driver::descramble(pmt)` / `HostRequest::Descramble`
  runs the `ca_pmt` query, reply and `ok_descrambling` sequence, filtered to the
  CAM's advertised CAIDs (from `ca_info`).
- **Managed CAS layer**: a single-slot orchestration layer fed parsed `dvb-si`
  structs (never raw bytes). `Driver::add_service(&PmtSection)` /
  `remove_service(pn)` build and send the `ca_pmt` and track the active service
  set; `set_cat(&CatSection)` computes the EMM-PID feed (CAT EMM PIDs intersected
  with the CAM's `ca_info` CAIDs; the CAT keeps one `(CAID, EMM PID)` entry per
  `CA_descriptor`, so a CAID may have several); `emm_pids()` / `descramble_pids()` /
  `ca_pids()` / `required_pids()` give the PIDs to route into `ci0`.
  `required_pids()` always includes the CAT PID (0x0001): hardware-evidenced on a
  CXD2099 with an AlphaCrypt One4All (CAID 0x0650), not mandated by EN 50221.
  `set_requery_interval(dt)` is **opt-in** (default `REQUERY_DEFAULT` is
  `Duration::ZERO`) because no CAM verified so far answers the `query` half; a
  per-programme change surfaces as an edge-triggered `Notification::Entitlement`.
  `CaDescrambler<D, C>` is the turnkey wrapper that also owns the `ci0`
  `CiDataDevice`: `feed_ts(scrambled)` filters to `required_pids()` and returns
  the descrambled TS. One `CaDescrambler` is one CI slot and one TS path.
- **CI-slot multiplexer** (`slot_mux`, #5080, #5106): services from several input
  transport streams through one CI slot. `CiSlotMux` is sans-IO: register each
  source's CAT (`set_cat`), select a service from a source's PMT with the
  two-phase API, write each source packet once, and read the descrambled slot
  stream back. `remove_source` marks a source closing (the mux drops it with
  its CAT and EMM PIDs when its last selection leaves); `force_remove_source`
  clears a closing source's selections at once with no `ca_pmt`s applied and
  returns them (module pull). A source's CAT survives its last service leaving,
  so the next service regains its EMM PIDs without a CAT version change. A CAT
  registered for a source with no selection is stored without binding its EMM
  PIDs (no slot PID, no synthesised CAT entry) until the source's first
  committed selection binds them (#5110), so an unselected tuned source adds
  nothing to the slot.
  Selections are reference-counted by an opaque `HolderId` (one per binding):
  the first holder of a `(source, programme)` key gets `AddOutcome::Selected`
  with the `ca_pmt`, a later holder of the same key `AddOutcome::AlreadyHeld`
  (same PMT, no `ca_pmt`) or `AddOutcome::Updated` (changed PMT, an `update`
  `ca_pmt`); only the last holder's removal returns `RemoveOutcome::Released`
  with the `not_selected` and releases the slot PIDs and programme number, an
  earlier one `RemoveOutcome::StillHeld`.
  Every control change is two-phase: `prepare_add`, `prepare_update`,
  `prepare_remove` and `prepare_reprogram` return the `ca_pmt` plus a
  `PreparedCaPmt` token and mutate nothing; `commit(token)` applies after the
  host has sent the `ca_pmt`; dropping the token aborts (the token is not
  `Clone`). A programme-number change is one atomic prepared transition
  (`ChangeOutcome::Reprogrammed`, or `OldStaysHeld` when the old key is still
  shared and stays held, preparable while shared); onto a key the same source
  already has selected, that key keeps its record and the moved holder joins
  it (an `update` `ca_pmt` when the PMT content differs, none when it is the
  same) (#5110). `AlreadyHeld` vs `Updated`, and whether commit applies a new
  record, follow the PMT content, not the version tuple (#5110).
  `set_module_caids` keeps only the module's `CA_system_id`s in every built
  `ca_pmt` (unfiltered when empty; the synthesised CAT is never filtered, and
  `SlotMuxIo` applies `Driver::cam_caids()` before each build).
  `write_packet_into(&self, source, packet, &mut [u8; 188])` filters to the
  source's `required_pids` (ES ∪ ECM ∪ EMM ∪ dedicated PCR ∪ CAT), is called
  exactly once per source packet (no deduplication: writing a packet twice
  forwards it twice, and a source CAT twice emits the synthesised CAT set
  twice) and rewrites the header PID to the slot PID once per `(source, PID)`
  without allocating; it returns the write's monotonic `PacketSeq`
  (`write_packet(&self, source, packet)` is the allocating wrapper returning
  the slot bytes, the `WriteOutcome` and the sequence). **Every slot PID is
  tracked**, the synthesised CAT (`0x0001`) and a source's EMM PIDs included
  (#5115): the CI TS interface is a loop-through, so the module returns every
  packet it is fed, in write order. A CAT or EMM packet carries its write
  sequence and advances its slot PID's drain position on read-back like an
  ES packet, but is never *delivered to a service*. A source CAT packet is
  replaced by the slot's synthesised CAT on `0x0001` (see below) through
  `write_source_cat(&self, source, packet, &mut Vec<u8>)`, since the set can
  span several packets. The host reports only losses (`packet_lost(seq)`,
  `packets_lost(range)`), before any later packet on the same slot PID is read
  back; delivery is inferred from read-back. `read_back_into(&self, packet,
  |delivery| ...) -> ReadBack` restores the original PID and calls back once
  per selected service of its source that lists the PID (a shared `Arc<[u8]>`
  per read-back; CAT and EMM packets are never delivered) and **classifies the
  read-back**: `ReadBack::Delivered`, `ReadBack::Stale` (a late packet of a
  timed-out owner of the slot PID: delivered to no service even when the slot
  PID now carries another selection, #5115), `ReadBack::Overcount` (a read-back
  beyond the slot PID's issued position: a module returning more packets than
  it was given, delivered to no service and advancing nothing, #5117),
  `ReadBack::Identity` (a returned packet whose identity is not the one written
  for the sequence it would deliver: delivered to no service and advancing
  nothing, #5122, #5123) or `ReadBack::Undelivered` (a slot PID nothing was
  ever written to); `read_back_with` and `read_back(&self, packet)` wrap it and
  already drop stale, overcount and identity packets. **The drain position
  never advances past what the slot PID issued** (#5117): EN 50221 states no
  packet order and TS 103 205 §5.2 permits a CICAM to insert, delete or change
  packets, so the mux clamps what a read-back can account for rather than
  assuming a one-for-one in-order return. Counting alone bounds a net excess
  only; the returned packet's identity catches the duplicate-and-drop pair
  that keeps the count equal (#5122). The identity is the fields a conforming
  module must return unchanged and only those (ISO/IEC 13818-1
  §2.4.3.4/§2.4.3.5, #5124): the `continuity_counter` (§2.4.3.3),
  `payload_unit_start_indicator`, `transport_priority`,
  `adaptation_field_control`, the `PID`, whether the packet carries a non-empty
  adaptation field, and the five adaptation-field signal flags
  (`discontinuity_indicator`, `random_access_indicator`,
  `elementary_stream_priority_indicator`, `splicing_point_flag`,
  `transport_private_data_flag`). Not compared: the payload,
  `transport_scrambling_control` (descrambling changes them), and the fields a
  conforming module may restamp or alter -- the PCR and OPCR (restamping a
  clock is ordinary CAM behaviour), `splice_countdown`, the
  `transport_private_data_*` bytes, the adaptation-field extension, the clock
  flags, the adaptation-field length and the stuffing bytes. It is compared
  with the bytes **written** for the sequence, so ISO/IEC 13818-1 §2.4.3.3's
  rules hold by construction (a no-payload packet `'10'` does not increment the
  counter, a writer duplicate with the same counter is legal once, the null PID
  `0x1FFF` has no continuity, a signalled `discontinuity_indicator` is written
  as-is), and every packet of a multi-packet write sequence (the synthesised
  CAT set) is recorded and matched in order (#5123). **The window and the
  residual:** the identity is remembered for the last 16 written packets, so
  the comparison holds within a 16-packet window; a sequence that has aged out
  of the window is **unknown**, not a mismatch, and its read-back is delivered
  (#5124). Within the window a duplicate and a compensating drop more than 16
  packets apart stay invisible only when the returned packet matches the write
  it replaces in every kept field (the same counter a multiple of 16 apart, the
  same flags, PID, adaptation-field presence and kept signal flags -- two
  plain payload-only packets differing only in payload, or two PCR-bearing
  packets that differ only in the restamped PCR). Each read-back
  advances the drain position by exactly one sequence (stepping over counters
  reported lost; a multi-packet emission's packets are consumed one per
  read-back in order), and the lost counters are disjoint ranges merged in
  place (#5110 items 1 and 4). A loss reported for a counter already delivered
  is a no-op; `StrayLoss` is only for a sequence never issued or already a
  pending loss.
  The slot carries one synthesised CAT on `0x0001`, the union of every
  source's `CA_descriptor`s with slot `CA_PID`s, split across as many sections
  as the union needs (`section_number` / `last_section_number`, one
  `version_number` for the set), version-incremented once on each content
  change; it repeats at the sources' own cadence (every source CAT packet is
  answered with the whole set), with its own continuous `continuity_counter` on
  `0x0001` across version bumps, sources and sections (`slot_cat_packets()`
  gives the next packet bytes). The slot CAT slot PID (`0x0001`) is never
  quarantined (#5117): its identity is fixed and the allocator never hands it
  to a source, and a source CAT change is a version bump on the same stream,
  not a release and rebind. Its read-back has three properties: it is never
  delivered to a holder, it never counts toward another slot PID's drain or
  stale credit, and `0x0000`/`0x0001`/`0x1FFF` are never allocated to a source.
  `(source, PID) -> slot PID` and `(source, programme number) -> ca_pmt
  programme number` are identity when free, otherwise allocated from the user
  PID range (`0x0020..=0x1FFE`) avoiding signalling, CAT, EMM and in-use PIDs;
  stable while a selection holds them. A released slot PID or programme number
  is quarantined rather than reused at once: every removal path (a PMT update
  and `set_cat` included) stamps a `Watermark`, and the quarantine releases
  inside the mux once every sequence up to it is delivered or lost (each
  read-back advances the drain position by one sequence, stepping over
  counters reported lost, #5110), or at the caller's `QuarantineTimeout` — there
  is no timeout default
  (`new_with(QuarantineTimeout::new(..))`, or `QuarantineTimeout::never()` to
  say explicitly there is no timeout fallback) and no host drain call (0.25.x's
  `release_drained` is gone): the mux tracks drain by write sequence itself,
  and a host's own drain counters must be deleted rather than kept alongside.
  A timeout records the timed-out owner's outstanding packets as `stale`
  read-back credit (`issued - delivered - lost`, the counters still
  outstanding; round-2 review F-1): the next `stale` read-backs on that slot
  PID are its late packets, reported `ReadBack::Stale` (delivered to no
  service, #5115) and not advancing the next owner's drain position (#5110
  finding F1). `observe_clock(now)` and `release_expired(now)` drive the
  timeout on the caller's clock; `release_expired(now)` returns a
  `QuarantineRelease`: the loss-reporting gaps since the last call by identity
  (`loss_gaps`, a slot PID whose watermark did not drain, `TimeoutCause::NotDrained`)
  and the routine programme-number timeouts counted (`routine_program`),
  accumulated so a host that feeds the clock through
  `observe_clock` still receives the report (#5110 finding F2) and bounded
  between polls (#5110 round-2 F-4). The write path does not sweep the
  quarantine (flat in its size, round-2 F-5); the same
  `(source, x)` may re-take its own entry at once. `source_wants(source, pid)`
  is the cheap packet-hot-path query (`CiSlotMux` is `Send + Sync`, shared
  through a lock with `&self` data paths). `SlotMuxIo` binds one `CiSlotMux` to
  a `Driver` and a `CiDataDevice` (`add_service` / `update_service` /
  `remove_service` take the `HolderId` and run the two-phase sequence, so a
  failed send changes nothing; `feed_packet` writes one packet -- the
  synthesised CAT for a source CAT packet -- returns the descrambled
  `ServiceDelivery`s; its control calls send through
  `Driver::send_ca_pmt_checked`, so a refused `ca_pmt` surfaces as
  `CaError::NotSent` and the driver's `Entitlement` notifications still reach
  `take_notifications`, while the driver's managed service set stays untouched;
  `reselect` re-sends the current selection as `only` + `add` after a CA
  session reopen, maps unchanged, and `reselect_ca_pmts` returns those bytes;
  `service_for_slot_program` maps a `ca_pmt_reply`'s programme number back to
  its `ServiceKey`).
- **Hot-plug**: `Notification::HotPlug(HotPlug)` with `CamPresent` / `CamRemoved`
  (real DVB-CA slot-status edges; the driver re-drives the handshake on insert
  and tears down on remove) and `CardInserted` / `CardRemoved` / `CardChanged`
  (best-effort EN 50221 app-layer inference; CI slots have no card-detect line).
  React with `Driver::pump_hotplug(dt, |hp| ...)` or `pump_with`.
- **Bounded notifications**: no more than the caller's
  `DriverBounds.max_pending_notifications` are buffered; past that
  the oldest is discarded and `Driver::notifications_dropped` counts it, so a
  host that only calls `pump` (never `take_notifications`/`pump_with`) against a
  module producing one per malformed frame does not grow the queue forever.
- **Devices**: in-memory `MockCaDevice` + `MockCiDataDevice`; Linux
  `LinuxCaDevice` (control plane) and `LinuxCiDataDevice` (TS data plane, whole
  packets only, `WouldBlock` + `PartialWrite` on backpressure) behind `linux`.
  `LinuxCiDataDevice::open` tries `O_RDWR` and falls back to a split
  `O_WRONLY` / `O_RDONLY | O_NONBLOCK` open on `EINVAL` (`open_split` /
  `from_split` are public). The driver's read buffer is `MAX_CA_FRAME` (the
  largest legal `[slot, connection_id, <TPDU>]` frame), so a large
  `Tdata_last` block is never refused for not fitting it.
- **Named device errors**: every failing Linux device operation returns a
  `DeviceOpError` naming the operation, device path and errno
  (`DeviceOpError::errno_of(&err)`); the `io::ErrorKind` is unchanged. A first
  `Create_T_C` write that fails `EINVAL` while the kernel slot is still coming up
  is retried every 250 ms for up to 12 s past the settle window.
- **Diagnostics**: `RecordingCaDevice` captures the link both ways;
  `trace::decode_frame` / `decode_log` annotate a capture (TPDU, SPDU, APDU).

## CI-slot multiplexer

Merge services from two tuners into one slot; the second source's colliding
PIDs and programme number are remapped on the slot and restored on read-back:

```rust
use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{AddOutcome, CiSlotMux, HolderId, QuarantineTimeout, SourceId};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

// A one-stream PMT carrying a CA_descriptor (ISO/IEC 13818-1 §2.6.16).
fn ca_pmt_fixture(program_number: u16, video: Pid, ecm: Pid) -> Vec<u8> {
    let ca = [0x09, 0x04, 0x05, 0x00, 0xE0 | (ecm.value() >> 8) as u8, ecm.value() as u8];
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.extend_from_slice(&[0xC1, 0x00, 0x00]);
    body.push(0xE0 | (video.value() >> 8) as u8);
    body.push(video.value() as u8);
    body.push(0xF0 | (ca.len() >> 8) as u8);
    body.push(ca.len() as u8);
    body.extend_from_slice(&ca);
    body.push(0x1B);
    body.push(0xE0 | (video.value() >> 8) as u8);
    body.push(video.value() as u8);
    body.push(0xF0 | (ca.len() >> 8) as u8);
    body.push(ca.len() as u8);
    body.extend_from_slice(&ca);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

let pmt_bytes = ca_pmt_fixture(7, Pid::from_const(0x0100), Pid::from_const(0x0064));
let pmt = PmtSection::parse(&pmt_bytes).unwrap();
let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
let a = SourceId::new(1);
let b = SourceId::new(2);
let AddOutcome::Selected { ca_pmt: ca_pmt_a, prepared: token_a } =
    mux.prepare_add(HolderId::new(1), a, &pmt).unwrap()
else {
    panic!("fresh key is Selected");
};
mux.commit(token_a).unwrap();
let AddOutcome::Selected { ca_pmt: ca_pmt_b, prepared: token_b } =
    mux.prepare_add(HolderId::new(2), b, &pmt).unwrap()
else {
    panic!("fresh key is Selected");
};
mux.commit(token_b).unwrap();

let mut pkt = [0xAAu8; TS_PACKET_SIZE];
let header = TsHeader::parse(&[TS_SYNC_BYTE, 0x41, 0x00, 0x10]).unwrap();
pkt[..4].copy_from_slice(&header.to_bytes());
let (slot_a, _, _) = mux.write_packet(a, &pkt).unwrap();
let (slot_b, _, _) = mux.write_packet(b, &pkt).unwrap();
assert_ne!(slot_a, slot_b);
for delivery in mux.read_back(&slot_b).unwrap() {
    assert_eq!(delivery.pid, header.pid);
    assert_eq!(delivery.packet.as_ref(), pkt.as_slice());
}
# let _ = (ca_pmt_a, ca_pmt_b);
```

Runnable versions: `examples/slot_mux_demo.rs`.

## Hardware verification

Only what the CHANGELOG records:

- An AlphaCrypt / Irdeto module (live): Resource Manager handshake,
  `application_information` ("AlphaCrypt") and `ca_info` with 18 CA_system_ids
  were verified against the real module (#337, #340). That module rejects a host
  `create_session` for the host-provided resources and sends no
  `resource_identifier`s in its first `profile`; the runtime handles both. It
  also drops a second link block sent before it answers the first.
- A Digital Devices CXD2099 `ci0` (dddvb, Ubuntu 5.15): the split-fd data plane
  was run for 150 s, 111k `feed_ts` calls, max 249 us, 0 errors (#1066); the
  device rejects `O_RDWR` with `EINVAL` and `CA_GET_SLOT_INFO` may return `EINVAL`
  (the slot is then assumed ready).
- Same CXD2099 `ci0` with an entitled AlphaCrypt One4All V2.5 (CAID 0x0650,
  ORF1 on 19.2E 11302H), 180 s runs, 2026-10-16: the opt-in 10 s `ca_pmt`
  re-query is sent as `update/query` immediately followed by
  `update/ok_descrambling` (12 pairs in the decrypted span); the module answered
  most with `ca_enable = 0x81` (possible), descrambling continued with no gap in
  any 10 s window, and `feed_ts` never stalled (max 412 us over 133k calls).
  Before the `ok_descrambling` follow-up, the lone `query` every 10 s stopped
  descrambling (#1032). Stock `CaDescrambler::feed_ts` decrypts from about 55 s
  (card warm-up after the CA reset) once the CAT PID is routed (#1296).
- Not verified on hardware: CardInserted/Removed/Changed inference, and every
  path not listed above.

## `ci-probe` — discover and engage an installed CAM

A command-line tool that drives a real Common Interface module end-to-end over a
Linux DVB CA device. It is the reference consumer of this crate: it wires
`Driver` + `LinuxCaDevice` + `RecordingCaDevice` + `trace` together behind a
`clap` CLI (the workspace CLI standard — `docs/CLI-STANDARD.md`).

### Build / install

Linux only; gated behind the `linux` feature (it opens `/dev/dvb/...` and uses
`rustix` ioctls and `rustix::event::poll`):

```bash
cargo build  -p dvb-ci-runtime --features linux --release   # target/release/ci-probe
cargo install dvb-ci-runtime   --features linux             # ~/.cargo/bin/ci-probe
```

Device access usually needs membership of the `video` group (or root).

### Commands

All device-addressed commands take `-a/--adapter <N>` and `-c/--ca <N>` (both
default `0`). `--help` and `--version` are auto-generated; `<command> --help`
lists that command's flags.

| Command | What it does |
|---|---|
| `ci-probe list` | Enumerate `/dev/dvb/adapterN/caM` and print each slot's number + `module_ready`. |
| `ci-probe info [--adapter N] [--ca N]` | Run the EN 50221 handshake and print `application_info` + the CAM's `CA_system_id`s. |
| `ci-probe descramble [--adapter N] [--ca N] --pmt <FILE>` | Read a PMT section (raw bytes), then run the `ca_pmt` query → reply → `ok_descrambling` sequence and report the result. |
| `ci-probe mmi [--adapter N] [--ca N]` | Interactive MMI: display the module's menus / enquiries and send your answers back (`menu_answ` / `answ`). |

Append `--trace` to **any** command to dump an annotated link trace on exit
(every TPDU/SPDU/APDU both directions) — invaluable for diagnosing a CAM that
won't complete a handshake.

### Examples

Discover what's installed:

```console
$ ci-probe list
/dev/dvb/adapter0/ca0  slot 0  module_ready=true
```

Identify the module and its CA systems:

```console
$ ci-probe info --adapter 0 --ca 0
CAM ready (resource-manager handshake complete)
application_info: type=0x01 manufacturer=0x1234 code=0x5678 menu="Irdeto CAM"
ca_info: 18 CA_system_id(s): 0x0604, 0x0606, 0x0608, ...
```

Diagnose a stuck handshake (annotated trace):

```console
$ ci-probe info --adapter 0 --ca 0 --trace
...
--- link trace ---
  reset()
  slot_info() -> ready=true
W Create_T_C tcid=1
R C_T_C_Reply tcid=1
R T_Data_Last tcid=1 · open_session_request
W T_Data_Last tcid=1 · open_session_response
W T_Data_Last tcid=1 · session 1 · profile_enq (9F8010)
R T_Data_Last tcid=1 · session 1 · profile (9F8011)
...
```

Request descrambling for a service (PMT extracted with e.g. `dvbsnoop` or the
`dvb-si` tools):

```console
$ ci-probe descramble --adapter 0 --ca 0 --pmt service.pmt
CAM ready (resource-manager handshake complete)
ca_info: 18 CA_system_id(s): ...
ca_info received → sending descramble request
ca_pmt_reply: program 1019 descrambling_ok=true
```

### Hardware notes

- The device `read`/`write` exchange one whole kernel link frame
  `[slot, connection_id, <TPDU + T_SB>]`; the `LinuxCaDevice` handles that framing.
- EN 50221's link is **polled half-duplex** — one `T_Data_Last` per module `T_SB`.
  The transport enforces this (a real CAM drops a second block sent before it
  answers the first — see #337).
- If `info` times out before `ca_info`, re-run with `--trace` and read the last
  few lines — they show exactly which step the module stopped responding at.

The EN 50221 link is polled half-duplex — the host sends one `T_Data_Last` per
module `T_SB`. The transport queues outbound SPDUs and releases one per turn (a
real CAM drops a second block sent before it answers the first — #337).

## Design notes

- Everything is written against the `CaDevice` trait, so the runtime runs against
  a real Linux CA device or the in-memory `MockCaDevice`, which makes the state
  machines testable without hardware.
- `#![deny(unsafe_code)]`: the Linux device leaf is the sole `#[allow]`; the
  sans-IO core is unsafe-free. Linux ioctl request numbers come from
  `rustix::ioctl::opcode`; readiness polling is `rustix::event::poll`.
- Long-form `length_field` safe: follows `dvb-ci`'s preserved `LengthForm`, so a
  CAM coding `82 00 09` does not misframe the session or transport layer. PID
  accessors are typed `mpeg_ts::pid::Pid`.
- `Debug` redacts MMI enquiry answers (whatever the user typed).
- `thiserror` error types; dispatch enums are `#[non_exhaustive]`.
- `MAX_MMI_CHAIN_LEN` caps a chained `menu`/`list` body (EN 50221 §8.3.2) so a module that never sends the `_last` block cannot grow host memory past it; `MAX_SETUP_ATTEMPTS` is the number of `Create_T_C` attempts (first plus retries) made before `TransportError::SetupTimeout`.

## Related crates

Depends on [`dvb-ci`](https://crates.io/crates/dvb-ci) (wire codecs), `dvb-si` (PMT / CAT inputs), `mpeg-ts` and
`broadcast-common`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
