//! EN 50221 DVB Common Interface driver runtime: the device I/O, the TPDU poll
//! loop, SPDU session management and the per-resource state machines that
//! drive a physical Conditional Access Module (CAM), over the `dvb-ci` wire
//! codecs. It implements CENELEC EN 50221 (February 1997): the Annex A
//! transport and the host-provided Resource Manager, Application Information,
//! Conditional Access Support, Date-Time, MMI and Host Control resources, plus
//! the Linux DVB CA API for real hardware.
//!
//! It builds on `dvb-ci` (codecs), `dvb-si` (PMT and CAT inputs), `mpeg-ts`
//! and `broadcast-common`. The core, [`CiStack`], is sans-IO (events in,
//! actions out, the caller owns the clock); [`Driver`] runs it against a
//! [`CaDevice`], and [`CaDescrambler`] adds the TS data plane. It serves no CI
//! Plus and no Low-Speed Communications, never descrambles itself (the CAM
//! does) and has no `no_std` claim. Every limit and timeout is the caller's.
//!
//! [`slot_mux::CiSlotMux`] merges services from several input transport
//! streams through one slot. It has no default constructor and no library
//! timeout: [`slot_mux::CiSlotMux::new_with`] takes the caller's
//! [`slot_mux::QuarantineTimeout`]. Selection changes are two-phase and
//! reference-counted by [`slot_mux::HolderId`], and quarantine drain is
//! tracked inside the mux by write sequence (one sequence per read-back, with
//! a timed-out owner's outstanding packets kept as `stale` read-back credit),
//! so a host keeps no counts, drain timers or CAT cache of its own. Every
//! slot PID is tracked by write sequence, the synthesised CAT and EMM slot
//! PIDs included (the CI TS interface is a loop-through: the module returns
//! every packet it is fed). A read-back is classified by
//! [`slot_mux::ReadBack`]: a late packet of a timed-out owner is reported
//! `Stale` and delivered to no service, and a read-back beyond what a slot
//! PID issued (a module returning more packets than it was given, #5117) is
//! reported `Overcount`, delivered to no service and advancing nothing, and
//! a returned `continuity_counter` that is not the one written for the
//! sequence it would deliver (a duplicate or a drop, #5122) is reported
//! `Identity`, likewise delivered to no service and advancing nothing.
//! [`slot_mux::CiSlotMux::release_expired`]
//! returns a [`slot_mux::QuarantineRelease`] naming the drain gaps by identity
//! (`loss_gaps`) and counting the routine timeouts separately; see the
//! `v0.28.0` release note under `docs/release-notes/` when upgrading from
//! 0.27.0.
//!
//! # Quickstart
//!
//! Bring a slot up against an in-memory CAM and drain the host-facing events:
//!
//! ```rust
//! use std::time::Duration;
//! use dvb_ci::tpdu::tags;
//! use dvb_ci_runtime::{Driver, DriverBounds, MockCaDevice, Notification};
//!
//! let dev = MockCaDevice::new([vec![tags::C_T_C_REPLY, 0x01, 0x01]]);
//! let bounds = DriverBounds::en50221_host();
//! let mut driver = Driver::new(dev, bounds, std::sync::Arc::new(|| None));
//! driver.init()?;
//! for _ in 0..4 {
//!     driver.pump(Duration::from_millis(100))?;
//! }
//! for note in driver.take_notifications() {
//!     if let Notification::CamReady = note {
//!         // now safe to send a ca_pmt
//!     }
//! }
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Drive a CAM from a loop: [`Driver`] (`init`, `pump`, `take_notifications`),
//!   `examples/mock_cam_session.rs`.
//! - Run the protocol with no device, thread or clock: [`CiStack`], [`Event`],
//!   [`Action`], `examples/sans_io_core.rs`.
//! - React to CAM insertion and removal: [`HotPlug`],
//!   [`Driver::pump_hotplug`], `examples/hot_plug.rs`.
//! - Capture and read an annotated link trace:
//!   [`device::RecordingCaDevice`], [`trace::decode_log`],
//!   `examples/trace_session.rs`.
//! - Push scrambled TS through the CAM and read it back descrambled:
//!   [`CaDescrambler`], [`MockCiDataDevice`], `examples/descrambler_feed.rs`.
//! - Merge services from several transport streams into one slot (PID and
//!   programme-number remap, `ca_pmt` rewrite, read-back demux):
//!   [`slot_mux::CiSlotMux`]. Selections are reference-counted by
//!   [`slot_mux::HolderId`] and changed through the two-phase API
//!   ([`slot_mux::CiSlotMux::prepare_add`]/`prepare_update`/`prepare_remove`/
//!   `prepare_reprogram`, then [`slot_mux::CiSlotMux::commit`] with the
//!   returned [`slot_mux::PreparedCaPmt`] token after the `ca_pmt` is sent);
//!   the constructor is [`slot_mux::CiSlotMux::new_with`] with the caller's
//!   [`slot_mux::QuarantineTimeout`]. [`slot_mux::SlotMuxIo`] is the
//!   driver-plus-data-device path, `examples/slot_mux_demo.rs`.
//! - Descramble a service from its PMT and track the active set:
//!   [`Driver::add_service`], [`Driver::set_cat`], no example yet.
//! - Answer a CAM menu or enquiry: [`Driver::mmi_menu_answer`],
//!   [`Driver::mmi_enquiry_answer`], no example yet.
//! - Test without hardware: [`MockCaDevice`], `examples/mock_cam_session.rs`.
//! - Talk to a real slot on Linux: the `linux` module (`LinuxCaDevice`,
//!   `LinuxCiDataDevice`) and the `ci-probe` binary, both behind feature
//!   `linux`; no example yet.
//!
//! # Modules
//!
//! Host-facing driver: [`driver`] (the pump loop and the managed CAS calls),
//! [`managed`] (the active-service set, PID routing and re-query),
//! [`descrambler`] (turnkey control plus data plane), [`slot_mux`] (services
//! from several transport streams through one CI slot, with
//! [`slot_mux::CiSlotMux`] owning selection reference counts, the two-phase
//! `ca_pmt` send, quarantine drain by write sequence and source lifetime),
//! [`event`] (events, actions, host requests, notifications, hot-plug).
//!
//! Protocol core: [`stack`] (the composed sans-IO stack), [`transport`] (TPDU
//! poll loop), [`session`] (SPDU sessions), [`resource`] (the resource state
//! machines).
//!
//! Devices and diagnostics: [`device`] (the control-plane trait, mock and
//! recorder), [`dataplane`] (the `ciM` TS data-plane trait and mock),
//! [`trace`] (annotated link traces); the `linux` module (feature `linux`,
//! Linux only: the `/dev/dvb` devices).
//!
//! # Choosing limits
//!
//! The bounds here are device facts, not deployment sizes, so they are **not**
//! `broadcast_core::Profile` presets: an EN 50221 host polls and waits the
//! same way on a camera and on a headend. Use the named per-device
//! constructors `TransportBounds::en50221_host()`,
//! `StackBounds::en50221_host()`, `DriverBounds::en50221_host()` and
//! `CiDataTimings::linux_dvb_ci()`; CXD2099-based bridges need
//! `CXD2099_RESET_SETTLE` after `CA_RESET`. Every field remains the caller's
//! and can be replaced in the literal.
//!
//! # Feature flags
//!
//! - `linux` (off by default): `LinuxCaDevice`, `LinuxCiDataDevice` and the
//!   `ci-probe` binary (pulls `rustix` and `clap`). Linux only; the portable
//!   core needs none of it.
//! - `test-seams` (off by default): hidden (`#[doc(hidden)]`) test seams that
//!   move a slot PID's write-sequence stream without writing, for the model
//!   test and the `ci_slot_mux` fuzz target. No runtime behaviour.
//!
//! # Spec citations
//!
//! CENELEC EN 50221 Annex A section A.4 (TPDU transport), section 7.2 (SPDU
//! session layer), section 8 (resources), section 8.4.3.4 and Table 25
//! (`ca_pmt`); ISO/IEC 13818-1 section 2.6.16 (`CA_descriptor`); the Linux
//! `linux/dvb/ca.h` ABI for the device layer; transcriptions under
//! `private/specs-verified/dvb/dvb-ci/`.
// The portable core is unsafe-free; only the optional Linux device leaf
// (`#[allow(unsafe_code)]` in `linux`) uses ioctls, so this is `deny`, not
// `forbid`.
#![deny(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod dataplane;
pub mod descrambler;
pub mod device;
pub mod driver;
pub mod event;
pub mod managed;
pub mod resource;
pub mod session;
pub mod slot_mux;
pub mod stack;
pub mod trace;
pub mod transport;

#[cfg(all(feature = "linux", target_os = "linux"))]
pub mod linux;

pub use dataplane::{
    CiDataDevice, MockCiDataDevice, PartialWrite, WriteProgress, partial_write_progress,
    write_progress,
};
pub use descrambler::CaDescrambler;
pub use device::{
    CaDevice, DeviceOp, DeviceOpError, LinkEvent, MAX_CA_FRAME, MockCaDevice, RecordingCaDevice,
    SlotInfo,
};
pub use driver::{Driver, DriverBounds};
pub use event::{Action, Event, HostRequest, HotPlug, Notification};
#[cfg(all(feature = "linux", target_os = "linux"))]
pub use linux::{CXD2099_RESET_SETTLE, CiDataTimings, LinuxCaDevice, LinuxCiDataDevice};
pub use managed::{CaError, ManagedCa, ManagedService, REQUERY_DEFAULT};
pub use stack::{CiStack, StackBounds};
#[cfg(test)]
mod test_support;
pub use transport::TransportBounds;
