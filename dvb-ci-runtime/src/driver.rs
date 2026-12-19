//! The driver — the one place I/O happens. It pumps a [`CaDevice`] against the
//! sans-IO [`CiStack`]: reads frames in, executes the stack's [`Action`]s
//! (writes/ioctls) out, tracks the requested poll timer, and collects
//! [`Notification`]s for the host application.

use mpeg_ts::pid::Pid;
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use broadcast_core::Serialize;
use dvb_ci::builder::{build_ca_pmt, build_ca_pmt_for_caids};
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;

use broadcast_core::Parse;

use crate::device::{CaDevice, MAX_CA_FRAME, SlotInfo};
use crate::event::{Action, Event, HostRequest, HotPlug, MmiEvent, Notification};
use crate::managed::{self, CaError, ManagedCa};
use crate::stack::{CiStack, StackBounds};

/// Substrings (case-insensitive) in MMI menu/list/enquiry text that
/// heuristically indicate the smart card is absent. **Best-effort**: EN 50221
/// defines no card-detect signal, so this is free-text sniffing of real CAM
/// MMI copy, not a spec-defined mechanism.
const MMI_CARD_ABSENT_KEYWORDS: &[&str] = &[
    "no card",
    "insert card",
    "insert smart card",
    "card removed",
    "please insert",
];

/// Substrings (case-insensitive) in MMI menu/list/enquiry text that
/// heuristically indicate a valid smart card is present (entitlements
/// readable). **Best-effort**, same caveat as
/// [`MMI_CARD_ABSENT_KEYWORDS`].
const MMI_CARD_PRESENT_KEYWORDS: &[&str] = &["entitlement", "card valid", "subscription active"];

/// The numbers a [`Driver`] runs on. The crate supplies none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DriverBounds {
    /// The protocol stack's bounds.
    pub stack: StackBounds,
    /// Most [`Notification`]s buffered before the driver discards the oldest.
    ///
    /// A CAM that keeps sending malformed frames produces one notification per frame, and a host
    /// that only ever calls [`Driver::pump`] never drains the queue, so it needs a bound. The
    /// oldest entry is dropped first and every drop is counted in
    /// [`Driver::notifications_dropped`].
    pub max_pending_notifications: usize,
    /// How long past the fixed post-`CA_RESET` settle window the first write to a still
    /// initialising slot keeps being retried. The kernel's `dvb_ca_en50221_io_write` answers
    /// `EINVAL` until the slot reaches its `RUNNING` state, and how long the CAM takes to get
    /// there after a reset varies.
    pub slot_ready_grace: Duration,
    /// Pause between retries of a write the slot refused with `EINVAL`.
    pub slot_retry: Duration,
}

/// Notifications an EN 50221 host buffers before dropping the oldest.
const HOST_PENDING_NOTIFICATIONS: usize = 1024;
/// Slot-ready grace after the fixed reset settle window.
const HOST_SLOT_READY_GRACE: Duration = Duration::from_secs(12);
/// Pause between writes a slot refused with `EINVAL`.
const HOST_SLOT_RETRY: Duration = Duration::from_millis(250);

impl DriverBounds {
    /// Bounds of an EN 50221 host driver on a DVB CA device. The reset settle
    /// window belongs to the device, not to this value.
    #[must_use]
    pub const fn en50221_host() -> Self {
        Self {
            stack: StackBounds::en50221_host(),
            max_pending_notifications: HOST_PENDING_NOTIFICATIONS,
            slot_ready_grace: HOST_SLOT_READY_GRACE,
            slot_retry: HOST_SLOT_RETRY,
        }
    }

    /// Replace [`Self::stack`].
    #[must_use]
    pub const fn with_stack(mut self, stack: StackBounds) -> Self {
        self.stack = stack;
        self
    }

    /// Replace [`Self::max_pending_notifications`].
    #[must_use]
    pub const fn with_max_pending_notifications(
        mut self,
        max_pending_notifications: usize,
    ) -> Self {
        self.max_pending_notifications = max_pending_notifications;
        self
    }

    /// Replace [`Self::slot_ready_grace`].
    #[must_use]
    pub const fn with_slot_ready_grace(mut self, slot_ready_grace: Duration) -> Self {
        self.slot_ready_grace = slot_ready_grace;
        self
    }

    /// Replace [`Self::slot_retry`].
    #[must_use]
    pub const fn with_slot_retry(mut self, slot_retry: Duration) -> Self {
        self.slot_retry = slot_retry;
        self
    }
}

/// Clock source for [`Driver::pump`]'s elapsed-time measurement (r10-W-21).
/// A boxed closure (not a bare `fn` pointer) so a test's [`Driver::with_clock`]
/// can capture mutable state to simulate a jump of arbitrary size in one call,
/// which real wall-clock time cannot do deterministically.
type Clock = Box<dyn Fn() -> Instant + Send>;

fn default_clock() -> Clock {
    Box::new(Instant::now)
}

/// Drives a [`CaDevice`] with the [`CiStack`].
pub struct Driver<D: CaDevice> {
    device: D,
    bounds: DriverBounds,
    stack: CiStack,
    notifications: VecDeque<Notification>,
    /// Notifications discarded by the [`DriverBounds::max_pending_notifications`] bound.
    notifications_dropped: u64,
    /// Delay the stack last asked to be polled after (`None` = none pending).
    next_timer: Option<Duration>,
    /// Read buffer for one link-layer frame.
    buf: Vec<u8>,
    /// Last observed slot status (Part A hot-plug edge detection, #726).
    /// `None` means no [`SlotInfo`] has been observed yet — the first
    /// observation only establishes the baseline; it never itself fires
    /// [`Notification::HotPlug`] carrying [`HotPlug::CamPresent`]/
    /// [`CamRemoved`](HotPlug::CamRemoved), so `Driver::init` on an
    /// already-inserted module doesn't spuriously re-drive its own handshake.
    last_slot: Option<SlotInfo>,
    /// Last `ca_info` CAID set seen for the current module (Part B card
    /// inference, best-effort). `None` = not seen yet (baseline only).
    last_caids: Option<BTreeSet<u16>>,
    /// Last `ca_pmt_reply` `descrambling_ok` seen for the current module
    /// (Part B card inference, best-effort). `None` = not seen yet.
    last_descrambling_ok: Option<bool>,
    /// Card state last inferred from MMI text (`Some(true)` present,
    /// `Some(false)` absent, `None` = no card keyword seen yet): the keyword
    /// heuristic only reports a card *transition*, so a CAM that re-sends
    /// the same "insert card" menu does not repeat the notification (audit
    /// r10-O-13).
    last_mmi_card_present: Option<bool>,
    /// The slot's managed CAS-layer state (#763 Layer 1) — active services
    /// built via [`add_service`](Self::add_service).
    managed: ManagedCa,
    /// Wall-clock time of the start of the previous [`Self::pump`] call
    /// (r10-W-21). `None` before the first call — that call's `timeout`
    /// argument is used as-is, since there is no previous call to measure
    /// from.
    last_pump: Option<Instant>,
    /// Clock source for [`Self::pump`] — see [`Clock`]/[`Self::with_clock`].
    clock: Clock,
    /// Wall-clock source for the stack's Date-Time resource (`date_time_enq`).
    wall_clock: crate::resource::WallClock,
    /// r10-W-20: a re-query-tick serialization failure recorded for later
    /// reporting (a corrupt service must not silently swallow the healthy
    /// services' resend); drained with priority on the next tick.
    requery_pending: Option<CaError>,
    /// r10-O-10: deadline until which the slot is settling after a
    /// `CA_RESET` ([`CaDevice::reset_settle`]); no transport traffic is sent
    /// or read before it. `None` = not settling.
    settle_until: Option<Instant>,
    /// The driver's own `CA_RESET` has not yet been followed by a present
    /// slot read: some bridges report the module absent right after it, which
    /// is the reset settling and not a removal. Cleared by the first present
    /// read, by the end of the settle window and by a module-state reset.
    awaiting_present: bool,
    /// Link-layer writes the stack emitted after the reset (the `Create_T_C`),
    /// held back until `settle_until` passes.
    deferred_writes: Vec<Vec<u8>>,
    /// Until when a post-reset write that fails `EINVAL` ("slot not RUNNING
    /// yet") is retried instead of reported: the reset instant + the settle
    /// window + [`DriverBounds::slot_ready_grace`]. `None` = no retry window (no reset
    /// settle, e.g. a mock device).
    slot_ready_deadline: Option<Instant>,
}

impl<D: CaDevice> Driver<D> {
    /// New driver over `device`, single transport connection, running on the caller's `bounds`.
    /// `wall_clock` supplies the UTC instant for the stack's Date-Time resource; `None` lets
    /// the driver answer a `date_time_enq` with no time. A real host passes its own clock
    /// (the `ci-probe` binary uses `jiff::Timestamp::now`).
    #[must_use]
    pub fn new(device: D, bounds: DriverBounds, wall_clock: crate::resource::WallClock) -> Self {
        Self {
            device,
            bounds,
            stack: CiStack::new(bounds.stack, Arc::clone(&wall_clock)),
            notifications: VecDeque::new(),
            notifications_dropped: 0,
            next_timer: None,
            buf: vec![0u8; MAX_CA_FRAME],
            last_slot: None,
            last_caids: None,
            last_descrambling_ok: None,
            last_mmi_card_present: None,
            managed: ManagedCa::new(),
            last_pump: None,
            clock: default_clock(),
            wall_clock,
            requery_pending: None,
            settle_until: None,
            awaiting_present: false,
            deferred_writes: Vec::new(),
            slot_ready_deadline: None,
        }
    }

    /// Override [`Self::pump`]'s clock source (r10-W-21) — `Instant::now`
    /// by default. A test uses this to simulate an arbitrary elapsed jump
    /// deterministically, in place of a real sleep. The closure is `Send` so
    /// the driver can be moved to a driver thread.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// The slot's managed CAS-layer state (#763 Layer 1) — the active
    /// service set built via [`add_service`](Self::add_service).
    pub fn managed_ca(&self) -> &ManagedCa {
        &self.managed
    }

    /// Borrow the underlying device (e.g. to inspect a mock's recorded ops).
    pub fn device(&self) -> &D {
        &self.device
    }

    /// Mutably borrow the underlying device (e.g. to script a mock's inbound
    /// frames between pumps).
    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    /// The poll delay the stack most recently requested, if any.
    pub fn next_timer(&self) -> Option<Duration> {
        self.next_timer
    }

    /// Drain the notifications collected so far.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        self.notifications.drain(..).collect()
    }

    /// How many notifications have been discarded by the
    /// [`DriverBounds::max_pending_notifications`] bound over this driver's lifetime — a
    /// non-zero value means a host that does not drain
    /// [`take_notifications`](Self::take_notifications) (or use
    /// [`pump_with`](Self::pump_with)) missed that many of the oldest ones.
    pub fn notifications_dropped(&self) -> u64 {
        self.notifications_dropped
    }

    /// Queue one notification, discarding the oldest buffered one when the
    /// [`DriverBounds::max_pending_notifications`] bound is reached.
    fn push_notification(&mut self, n: Notification) {
        if self.notifications.len() >= self.bounds.max_pending_notifications {
            self.notifications.pop_front();
            self.notifications_dropped += 1;
        }
        self.notifications.push_back(n);
    }

    /// Bring the interface up (reset + open the transport connection).
    pub fn init(&mut self) -> io::Result<()> {
        let actions = self.stack.handle(Event::Host(HostRequest::Init));
        self.run(actions)
    }

    /// Request the module descramble the services in `ca_pmt` (a serialized
    /// `ca_pmt` APDU body, e.g. from `dvb_ci::build_ca_pmt`).
    pub fn send_ca_pmt(&mut self, ca_pmt: &[u8]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::SendCaPmt(ca_pmt)));
        self.run(actions)
    }

    /// The `CA_system_id`s the module advertised in its latest `ca_info`
    /// (EN 50221 §8.4.3.2), sorted and deduplicated; empty before any
    /// `ca_info` has been observed and after the module is reset.
    ///
    /// This is the set [`add_service`](Self::add_service) filters the
    /// programme- and ES-level `CA_descriptor`s of a `ca_pmt` to (#1067); a
    /// host that builds its own `ca_pmt`s applies the same set.
    #[must_use]
    pub fn cam_caids(&self) -> Vec<u16> {
        self.managed.cam_caids().iter().copied().collect()
    }

    /// Send a prebuilt `ca_pmt` like [`send_ca_pmt`](Self::send_ca_pmt), and
    /// report a `ca_pmt` the stack could not hand to the module as
    /// [`CaError::NotSent`] (no open CA session, inactive connection, full
    /// outbound queue, or a stack refusal recorded during the send). The
    /// stack's refusal is also left as [`Notification::Error`] for
    /// [`take_notifications`](Self::take_notifications).
    ///
    /// This is the send path [`add_service`](Self::add_service),
    /// [`update_service`](Self::update_service) and the re-query tick share,
    /// exposed for a host that builds its own `ca_pmt` (for example with
    /// [`CiSlotMux`](crate::slot_mux::CiSlotMux)). It does **not** touch the
    /// driver's managed service set: that set stays the owner of what
    /// [`Driver::add_service`](Self::add_service) added, and a host-driven
    /// selection is the host's to track and re-send.
    ///
    /// # Errors
    /// [`CaError::Io`] if the device write fails; [`CaError::NotSent`] if the
    /// stack refused the `ca_pmt` (see
    /// [`Notification::Error`] for the detail).
    pub fn send_ca_pmt_checked(&mut self, ca_pmt: &[u8]) -> Result<(), CaError> {
        let before = self.notifications.len();
        let dropped_before = self.notifications_dropped;
        self.send_ca_pmt(ca_pmt)?;
        let start = before.saturating_sub((self.notifications_dropped - dropped_before) as usize);
        let refusal = self.notifications.range(start..).find_map(|n| match n {
            Notification::Error { detail } => Some(detail.clone()),
            _ => None,
        });
        refusal.map_or(Ok(()), |detail| Err(CaError::NotSent { detail }))
    }

    /// Descramble the services in a PMT section: the stack filters the PMT's
    /// `CA_descriptor`s to the CAM's advertised CAIDs and sends a `ca_pmt`
    /// (`list_management = only`, `cmd_id = ok_descrambling`). The outcome
    /// surfaces as [`Notification::CaPmtReply`]. Call after the CAM is ready and
    /// its `ca_info` has been received (otherwise no CAID filter is applied).
    pub fn descramble(&mut self, pmt_section: &[u8]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::Descramble(pmt_section)));
        self.run(actions)
    }

    /// Descramble a set of programmes in one CA-PMT list (`first`/`more`/`last`),
    /// replacing any previously selected set. Each element is a raw PMT section.
    pub fn descramble_programs(&mut self, pmt_sections: &[&[u8]]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::DescramblePrograms(pmt_sections)));
        self.run(actions)
    }

    /// Add one programme to the descrambled set (`list_management = add`) without
    /// re-listing the others — for a capacity manager adding a viewer's service.
    pub fn add_program(&mut self, pmt_section: &[u8]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::AddProgram(pmt_section)));
        self.run(actions)
    }

    /// Remove one programme from the descrambled set (`list_management = update`,
    /// `cmd_id = not_selected`) — tells the CAM to stop descrambling it.
    pub fn remove_program(&mut self, pmt_section: &[u8]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::RemoveProgram(pmt_section)));
        self.run(actions)
    }

    /// Build the `ca_pmt` projection of `pmt`, CAID-filtered to the CAM's
    /// advertised `ca_info` CAIDs once known (#1067): a CICAM rejects a
    /// `ca_pmt` carrying a `CA_descriptor` for a `CA_system_id` it does not
    /// support, declining even the streams it could descramble
    /// (`dvb_ci::builder::build_ca_pmt_for_caids`'s own doc). Shared by
    /// [`add_service`](Self::add_service) and the entitlement re-query timer
    /// ([`requery_tick`](Self::requery_tick)) so both apply the same filter
    /// the raw [`descramble`](Self::descramble) path already does
    /// (`CiStack::build_ca_pmt_bytes`). Falls back to every `CA_descriptor`
    /// unfiltered before any `ca_info` has been observed, matching that same
    /// fallback.
    fn build_ca_pmt_filtered(
        &self,
        pmt: &PmtSection<'_>,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
    ) -> dvb_ci::builder::CaPmtBuilt {
        let cam_caids = self.managed.cam_caids();
        if cam_caids.is_empty() {
            build_ca_pmt(pmt, list_management, cmd_id)
        } else {
            let allowed: Vec<u16> = cam_caids.iter().copied().collect();
            build_ca_pmt_for_caids(pmt, &allowed, list_management, cmd_id)
        }
    }

    /// Shared build + serialize half of [`add_service`](Self::add_service) and
    /// [`update_service`](Self::update_service): validates the `CA_descriptor`
    /// presence, builds the CAID-filtered `ca_pmt` (`try_to_bytes` first, so an
    /// unencodable PMT is rejected before any state is touched or anything is
    /// sent), and re-serializes the raw PMT bytes. Returns `(built_ca_pmt_bytes,
    /// pmt_raw_bytes)`. Sending and recording are the caller's responsibility
    /// so each entry point keeps its own `list_management` and managed-set
    /// semantics.
    fn build_service_bytes(
        &self,
        pmt: &PmtSection<'_>,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
    ) -> Result<(Vec<u8>, Vec<u8>), CaError> {
        if !managed::pmt_has_ca(pmt) {
            return Err(CaError::NoCaDescriptor {
                program_number: pmt.program_number,
            });
        }
        // r10-W-20: `try_to_bytes`, not `to_bytes`.
        let built_bytes = self
            .build_ca_pmt_filtered(pmt, list_management, cmd_id)
            .to_bytes()?;
        let mut pmt_raw = vec![0u8; pmt.serialized_len()];
        let n = pmt.serialize_into(&mut pmt_raw)?;
        pmt_raw.truncate(n);
        Ok((built_bytes, pmt_raw))
    }

    /// Build + send the `ca_pmt` for `pmt` (via
    /// [`dvb_ci::builder::build_ca_pmt`], ETSI EN 50221 §8.4.3.4 Table 25) and
    /// track it in the slot's managed active-service set (#763 Layer 1).
    /// Additive alongside the raw [`send_ca_pmt`](Self::send_ca_pmt) and the
    /// existing multi-programme API
    /// ([`descramble_programs`](Self::descramble_programs)/
    /// [`add_program`](Self::add_program)).
    ///
    /// `list_management` (EN 50221 Table 25) is auto-selected from the tracked
    /// set: `Only` when this is the first service added to an empty managed
    /// set, `Add` when joining an already-active set. (Contrast the raw
    /// [`add_program`](Self::add_program), which always sends `Add` and leaves
    /// list-management sequencing to the caller.)
    ///
    /// # Errors
    /// [`CaError::NoCaDescriptor`] if `pmt` carries no `CA_descriptor`
    /// (ISO/IEC 13818-1 §2.6.16, tag `0x09`) at programme or
    /// elementary-stream level — there would be nothing for the CAM to
    /// descramble. [`CaError::Io`] if sending the built `ca_pmt` fails.
    /// [`CaError::NotSent`] if the stack could not hand it to the CAM (no open
    /// CA session, inactive connection, full queue); nothing is recorded.
    pub fn add_service(&mut self, pmt: &PmtSection<'_>) -> Result<(), CaError> {
        let list_management = if self.managed.is_empty() {
            CaPmtListManagement::Only
        } else {
            CaPmtListManagement::Add
        };
        let cmd_id = CaPmtCmdId::OkDescrambling;
        let (built_bytes, pmt_raw) = self.build_service_bytes(pmt, list_management, cmd_id)?;
        self.send_ca_pmt_checked(&built_bytes)?;
        self.managed.record(
            pmt.program_number,
            managed::service_of(pmt, cmd_id, built_bytes, pmt_raw),
        );
        Ok(())
    }

    /// Update (re-send) the `ca_pmt` for a programme already in the managed
    /// set, using `ca_pmt_list_management = update` (ETSI EN 50221 §8.4.3.4
    /// Table 25, `ca_pmt_list_management` value `0x05` "update"). EN 50221
    /// p. 31: "the CA PMT of a programme already in the list is sent again
    /// because the version_number or the current_next_indicator has changed.
    /// ... Since the list management commands act only at the programme level,
    /// any changes at the elementary stream level in an existing programme
    /// must be signalled by an 'update' command with the complete elementary
    /// stream list re-sent." The same page notes that re-sending `add` for an
    /// already-existing programme is already equivalent to `update`, so
    /// [`add_service`](Self::add_service) remains spec-conforming; this method
    /// exists as the explicit, clearer entry point for that case.
    ///
    /// The stored service record is **replaced** with the new PMT bytes, so
    /// later [`remove_service`](Self::remove_service) and the periodic
    /// re-query use the new PMT.
    ///
    /// # Errors
    /// [`CaError::NotManaged`] if `pmt.program_number` is not currently
    /// managed. [`CaError::NoCaDescriptor`] if `pmt` carries no
    /// `CA_descriptor` (ISO/IEC 13818-1 §2.6.16, tag `0x09`) — the stored
    /// record is left unchanged. [`CaError::Serialize`] if the projected
    /// `ca_pmt` has no valid wire encoding — the record is left unchanged and
    /// nothing is sent. [`CaError::Io`] if sending the built `ca_pmt` fails.
    pub fn update_service(&mut self, pmt: &PmtSection<'_>) -> Result<(), CaError> {
        if !self.managed.services().contains_key(&pmt.program_number) {
            return Err(CaError::NotManaged {
                program_number: pmt.program_number,
            });
        }
        let list_management = CaPmtListManagement::Update;
        let cmd_id = CaPmtCmdId::OkDescrambling;
        let (built_bytes, pmt_raw) = self.build_service_bytes(pmt, list_management, cmd_id)?;
        self.send_ca_pmt_checked(&built_bytes)?;
        self.managed.record(
            pmt.program_number,
            managed::service_of(pmt, cmd_id, built_bytes, pmt_raw),
        );
        Ok(())
    }

    /// Stop descrambling a previously-added service (#763 Task 6): sends the
    /// removal `ca_pmt` (`list_management = update`, `cmd_id = not_selected`,
    /// EN 50221 §8.4.3.4 Table 25) via the existing
    /// [`remove_program`](Self::remove_program) path — re-driving it with the
    /// raw PMT bytes stashed at [`add_service`](Self::add_service) time — then
    /// drops the service from the managed set.
    ///
    /// Removing a `program_number` that isn't currently tracked (never
    /// `add_service`'d, or already removed) is a **no-op**, not an error:
    /// [`CaError`] has no not-found arm, and `remove_service` is idempotent.
    ///
    /// # Errors
    /// [`CaError::Io`] if sending the removal `ca_pmt` fails.
    pub fn remove_service(&mut self, program_number: u16) -> Result<(), CaError> {
        let raw = self
            .managed
            .services()
            .get(&program_number)
            .map(|s| s.pmt_raw.clone());
        let Some(raw) = raw else {
            return Ok(());
        };
        self.remove_program(&raw)?;
        self.managed.remove(program_number);
        Ok(())
    }

    /// Set the entitlement re-query cadence (#763 Task 5): every
    /// `interval`, the driver re-sends each actively-managed service's
    /// `ca_pmt` as a `list_management = update` pair — `cmd_id = query`
    /// immediately followed by `cmd_id = ok_descrambling` — see
    /// `requery_tick` for why both, #1032. `Duration::ZERO` disables
    /// re-query. **Opt-in**: defaults to [`managed::REQUERY_DEFAULT`]
    /// (`Duration::ZERO`) at construction (the periodic re-query is hardware-verified
    /// on an entitled AlphaCrypt module since #1032, but stays opt-in).
    pub fn set_requery_interval(&mut self, interval: Duration) {
        self.managed.set_requery_interval(interval);
    }

    /// Feed a freshly-parsed CAT (ISO/IEC 13818-1 §2.4.4.7) to the managed
    /// CAS-layer state: extracts its `CA_descriptor`s (ISO/IEC 13818-1 §2.6.16,
    /// CAID → EMM PID) and recomputes [`emm_pids`](Self::emm_pids) against
    /// the CAM's advertised CAIDs (last `Notification::CaInfo`, captured
    /// automatically as it arrives — see [`pump`](Self::pump)).
    ///
    /// Calling this before any `ca_info` has been observed is **not** an
    /// error: [`emm_pids`](Self::emm_pids) stays empty until the CAM
    /// advertises its CAIDs, then recomputes against the CAT stored here —
    /// `set_cat` need not be re-called once `ca_info` arrives.
    ///
    /// # Errors
    /// [`CaError::Cat`] if the CAT's descriptor loop carries a truncated
    /// `CA_descriptor`.
    pub fn set_cat(&mut self, cat: &CatSection<'_>) -> Result<(), CaError> {
        let entries = cat.ca_descriptors().map_err(CaError::Cat)?;
        self.managed.set_cat(&entries);
        Ok(())
    }

    /// The EMM PIDs to route into `ci0` — the last [`set_cat`](Self::set_cat)'s
    /// list of `(CAID, EMM PID)` entries (a CAID may have several) intersected with the CAM's advertised CAIDs (#763
    /// Task 4).
    #[must_use]
    pub fn emm_pids(&self) -> &[Pid] {
        self.managed.emm_pids()
    }

    /// The PIDs to route into `ci0` for descrambling — the union of every
    /// actively-managed service's elementary-stream PIDs (#763 Task 4).
    #[must_use]
    pub fn descramble_pids(&self) -> &[Pid] {
        self.managed.descramble_pids()
    }

    /// The union of every actively-managed service's `CA_PID`s (ECM PIDs —
    /// ISO/IEC 13818-1 §2.6.16 `CA_descriptor` `CA_PID`, programme + ES level
    /// combined) — the control-word channel, without which the module has ES
    /// to descramble but no control words to do it with (#763 Task 7).
    #[must_use]
    pub fn ca_pids(&self) -> &[Pid] {
        self.managed.ca_pids()
    }

    /// `descramble_pids() ∪ ca_pids() ∪ emm_pids() ∪ PCR ∪ CAT` — every PID class
    /// this slot needs on `ci0` (ES to descramble ∪ ECM for control words ∪
    /// EMM for entitlements ∪ each active service's PCR PID — ISO/IEC
    /// 13818-1 §2.4.4.9 — so the descrambled TS keeps its clock reference
    /// even when the PCR rides a dedicated PID). #763 Task 7's turnkey
    /// [`CaDescrambler`](crate::descrambler::CaDescrambler) filters its
    /// `feed_ts` input to exactly this set.
    #[must_use]
    pub fn required_pids(&self) -> Vec<Pid> {
        self.managed.required_pids()
    }

    /// Answer an MMI menu/list by 1-based `choice_ref` (0 = back/cancel).
    pub fn mmi_menu_answer(&mut self, choice_ref: u8) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::MmiMenuAnswer(choice_ref)));
        self.run(actions)
    }

    /// Answer an MMI enquiry with the user's input (EN 300 468 Annex A bytes).
    pub fn mmi_enquiry_answer(&mut self, text: &[u8]) -> io::Result<()> {
        let actions = self
            .stack
            .handle(Event::Host(HostRequest::MmiEnquiryAnswer(text)));
        self.run(actions)
    }

    /// Abort the current MMI dialogue (`answ` with `answ_id = cancel`).
    pub fn mmi_cancel(&mut self) -> io::Result<()> {
        let actions = self.stack.handle(Event::Host(HostRequest::MmiCancel));
        self.run(actions)
    }

    /// Ask the module to open its MMI menu (`enter_menu`) — e.g. to read card /
    /// entitlement info from the module's own menus.
    pub fn enter_menu(&mut self) -> io::Result<()> {
        let actions = self.stack.handle(Event::Host(HostRequest::EnterMenu));
        self.run(actions)
    }

    fn finish_settle(&mut self, now: Instant) -> io::Result<bool> {
        if let Some(until) = self.settle_until {
            if now < until {
                self.run(vec![Action::QuerySlot])?;
                return Ok(false);
            }
            self.settle_until = None;
            if std::mem::take(&mut self.awaiting_present) {
                let info = self.device.slot_info()?;
                self.handle_slot_info(info)?;
            }
            let mut pending = std::mem::take(&mut self.deferred_writes).into_iter();
            while let Some(write) = pending.next() {
                match self.device.write(&write) {
                    Ok(()) => {}
                    // EINVAL here means the slot is not RUNNING yet, so retry the write later.
                    Err(e)
                        if e.kind() == io::ErrorKind::InvalidInput
                            && self.slot_ready_deadline.is_some_and(|d| now < d) =>
                    {
                        self.deferred_writes = std::iter::once(write).chain(pending).collect();
                        self.settle_until = Some(now + self.bounds.slot_retry);
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                }
            }
            self.slot_ready_deadline = None;
        }
        Ok(true)
    }

    fn tick(&mut self, elapsed: Duration) -> io::Result<()> {
        let actions = self.stack.handle(Event::Tick { elapsed });
        self.run(actions)?;
        self.requery_tick(elapsed)
    }

    /// One pump step: if the device is readable within `timeout`, read a frame
    /// and feed it; otherwise advance the stack's timers by `timeout` (driving
    /// the poll cadence). Returns whether a frame was processed.
    ///
    /// Also samples [`SlotInfo`] once per call (the DVB-CA slot has no
    /// interrupt/event of its own; `CA_GET_SLOT_INFO` is a poll) so a hot-plug
    /// edge is caught between reads — see [`Notification::HotPlug`] carrying
    /// [`HotPlug::CamPresent`]/[`CamRemoved`](HotPlug::CamRemoved) (#726).
    pub fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        // r10-W-21: advance the stack's timers by the REAL wall-clock time
        // since the previous call, not by `timeout` — `timeout` is only how
        // long THIS call's `poll` was willing to wait; the actual elapsed
        // time can be far less (poll returns as soon as the device is
        // readable, or a signal interrupts it early) or far more (the
        // caller's own loop didn't call `pump` again promptly). Using
        // `timeout` as if it were the measurement let the reply-timeout/poll
        // cadence drift out of sync with real time in either direction.
        // `None` (first call) has no previous point to measure from, so
        // `timeout` is used as a reasonable initial estimate, same as before.
        let now = (self.clock)();
        let measured = self.last_pump.is_some();
        let mut elapsed = self
            .last_pump
            .map_or(timeout, |prev| now.saturating_duration_since(prev));
        self.last_pump = Some(now);

        // r10-O-10: a slot still settling after `CA_RESET` gets no transport
        // traffic and no timer advance — only the slot-status sample, so a
        // hot-plug edge (which restarts the settle) is still seen. Returns
        // immediately; the caller's loop owns pacing.
        let settling = self.settle_until.is_some();
        if !self.finish_settle(now)? {
            return Ok(false);
        }
        if settling {
            elapsed = Duration::ZERO;
        }

        self.run(vec![Action::QuerySlot])?;
        if self.device.poll(timeout)? {
            let n = self.device.read(&mut self.buf)?;
            if n > 0 {
                // `stack` and `buf` are disjoint fields: borrow the received
                // bytes in place instead of copying each frame (audit
                // r10-O-11).
                let actions = self.stack.handle(Event::Readable(&self.buf[..n]));
                self.run(actions)?;
                if measured && !elapsed.is_zero() {
                    self.tick(elapsed)?;
                }
                return Ok(true);
            }
        }
        self.tick(elapsed)?;
        Ok(false)
    }

    /// Advance the #763 Task 5 entitlement re-query cadence by `elapsed`
    /// ([`ManagedCa::tick`](crate::managed::ManagedCa::tick), mirroring
    /// `resource.rs`'s `DateTime::tick` accumulate-then-fire pattern). When
    /// the interval elapses, rebuild and re-send, for every actively-managed
    /// service, a `list_management = update` **pair**:
    ///
    /// 1. `cmd_id = query` (EN 50221 §8.4.3.5: "host expects a CA PMT Reply;
    ///    application not allowed to start descrambling or MMI before a new
    ///    CA PMT with `ok_descrambling`/`ok_mmi`") — solicits a fresh
    ///    `ca_pmt_reply` from a CAM that answers queries, surfacing as
    ///    [`Notification::CaPmtReply`] and, on a status change,
    ///    [`Notification::Entitlement`].
    /// 2. `cmd_id = ok_descrambling` (§8.4.3.5: "host expects no answer; the
    ///    application may start descrambling ... immediately"), sent
    ///    unconditionally right after — so descrambling is never left barred
    ///    by the query above, whether or not the CAM answers it.
    ///
    /// **#1032 fix**: the pre-fix code sent only `only`/`first` + `query`.
    /// EN 50221 §8.4.3.4 Table 25's `first`/`only` *replaces* every
    /// previously-selected programme, and §8.4.3.5's `query` bars
    /// descrambling until an `ok_descrambling` that was never sent — so
    /// descrambling silently stopped ~`interval` after it started. `update`
    /// ("the CA PMT of a programme already in the list is sent again ...
    /// List management commands act only at programme level", §8.4.3.4)
    /// never replaces the list, and the unconditional follow-up
    /// `ok_descrambling` guarantees the bar is always lifted even though
    /// `stack.rs`'s `descramble` already documents that a live
    /// AlphaCrypt/Irdeto module never answers `query` at all — this is why
    /// [`managed::REQUERY_DEFAULT`] is `Duration::ZERO`: the feature is
    /// opt-in until the `query` half is verified to elicit a reply on a
    /// caller's own hardware.
    ///
    /// **#765 (retained)**: the re-query set is rebuilt fresh from each
    /// service's stored `pmt_raw` on *every* tick against the *current*
    /// active set (`services`, a `BTreeMap`) — a removed service is not
    /// resent, and a survivor is rebuilt from its own current PMT — rather
    /// than freezing anything at `add_service` time. `update` needs no
    /// first/more/last position bookkeeping (§8.4.3.4: "act only at
    /// programme level"), so unlike the pre-fix code this no longer depends
    /// on the active set's size or a service's position within it.
    ///
    /// CAID-filtered via [`build_ca_pmt_filtered`](Self::build_ca_pmt_filtered)
    /// (#1067), same as [`add_service`](Self::add_service).
    fn requery_tick(&mut self, elapsed: Duration) -> io::Result<()> {
        // r10-W-20: a previously-recorded rejection is reported FIRST, on
        // every pump until the caller fixes its state — never swallowed by
        // an earlier `tick` return.
        if let Some(err) = self.requery_pending.take() {
            return Err(io::Error::other(err));
        }
        if !self.managed.tick(elapsed) {
            return Ok(());
        }
        let mut ca_pmts: Vec<(Vec<u8>, Vec<u8>)> =
            Vec::with_capacity(self.managed.services().len());
        for s in self.managed.services().values() {
            // r10-W-20: no `expect`/`to_bytes` here — `pmt_raw` is only
            // as trustworthy as whatever the caller's CAM (or a
            // corrupted capture) supplied, so a re-parse or re-serialize
            // failure must end this re-query as `Err`, not a panic.
            let outcome: Result<(Vec<u8>, Vec<u8>), CaError> = (|| {
                let pmt = PmtSection::parse(&s.pmt_raw).map_err(CaError::PmtParse)?;
                let query = self
                    .build_ca_pmt_filtered(&pmt, CaPmtListManagement::Update, CaPmtCmdId::Query)
                    .to_bytes()?;
                let ok_descrambling = self
                    .build_ca_pmt_filtered(
                        &pmt,
                        CaPmtListManagement::Update,
                        CaPmtCmdId::OkDescrambling,
                    )
                    .to_bytes()?;
                Ok((query, ok_descrambling))
            })();
            match outcome {
                Ok(pair) => ca_pmts.push(pair),
                Err(err) => {
                    // One corrupt (or CAM-supplied) service must not poison
                    // the healthy services' resend this tick: record it and
                    // return the failure after the good pair(s) went out.
                    self.requery_pending = Some(err);
                }
            }
        }
        for (query, ok_descrambling) in ca_pmts {
            self.send_ca_pmt(&query)?;
            self.send_ca_pmt(&ok_descrambling)?;
        }
        if let Some(err) = self.requery_pending.take() {
            return Err(io::Error::other(err));
        }
        Ok(())
    }

    /// Pump once ([`pump`](Self::pump)), then invoke `handler` for each
    /// [`Notification`] produced this cycle (drain-and-dispatch via
    /// [`take_notifications`](Self::take_notifications)). Returns the same
    /// bool as `pump`. The closure is per-call — nothing is stored, so there
    /// are no lifetime constraints beyond the call itself. This crate is
    /// sync/sans-IO (no channels/async runtime), so a closure callback is the
    /// idiomatic push-style alternative to poll-draining `take_notifications`
    /// yourself.
    pub fn pump_with<F: FnMut(&Notification)>(
        &mut self,
        timeout: Duration,
        mut handler: F,
    ) -> io::Result<bool> {
        let progressed = self.pump(timeout)?;
        for n in self.take_notifications() {
            handler(&n);
        }
        Ok(progressed)
    }

    /// Convenience over [`pump_with`](Self::pump_with): invoke `handler` only
    /// for [`HotPlug`] transitions, ignoring every other [`Notification`]
    /// produced this cycle.
    pub fn pump_hotplug<F: FnMut(HotPlug)>(
        &mut self,
        timeout: Duration,
        mut handler: F,
    ) -> io::Result<bool> {
        self.pump_with(timeout, |n| {
            if let Some(h) = n.hotplug() {
                handler(h);
            }
        })
    }

    /// Execute the stack's actions against the device.
    fn run(&mut self, actions: Vec<Action>) -> io::Result<()> {
        for action in actions {
            match action {
                Action::Write(bytes) => {
                    if self.settle_until.is_some() {
                        self.deferred_writes.push(bytes);
                    } else {
                        self.device.write(&bytes)?;
                    }
                }
                Action::Reset => {
                    self.device.reset()?;
                    // r10-O-10: a (re)reset restarts the settle window and
                    // discards writes queued for the previous incarnation.
                    self.deferred_writes.clear();
                    let settle = self.device.reset_settle();
                    let now = (self.clock)();
                    self.settle_until = (!settle.is_zero()).then(|| now + settle);
                    self.slot_ready_deadline =
                        (!settle.is_zero()).then(|| now + settle + self.bounds.slot_ready_grace);
                    self.awaiting_present = !settle.is_zero();
                }
                Action::QuerySlot => {
                    let info = self.device.slot_info()?;
                    self.handle_slot_info(info)?;
                }
                Action::SetTimer { after } => self.next_timer = Some(after),
                Action::Notify(n) => {
                    let inferred = self.infer_card(&n);
                    self.push_notification(n);
                    for note in inferred {
                        self.push_notification(note);
                    }
                }
            }
        }
        Ok(())
    }

    /// Compare a freshly-queried [`SlotInfo`] against the last one observed
    /// and react to a `module_present` edge (Part A, #726): the *first*
    /// observation ever (`self.last_slot == None`) only establishes the
    /// baseline — it must not fire a notification, or `Driver::init` against
    /// an already-inserted module would spuriously report a hot-plug and
    /// recurse into re-driving its own in-progress handshake.
    fn handle_slot_info(&mut self, info: SlotInfo) -> io::Result<()> {
        if self.awaiting_present {
            if !info.module_present {
                return Ok(());
            }
            self.awaiting_present = false;
        }
        let prev = self.last_slot.replace(info);
        match prev {
            Some(prev) if !prev.module_present && info.module_present => {
                self.push_notification(Notification::HotPlug(HotPlug::CamPresent));
                self.reset_module_state();
                // Re-drive the same reset/init path `Driver::init` uses, so
                // the newly-inserted module gets a clean resource-manager
                // handshake (no duplicated handshake logic).
                let actions = self.stack.handle(Event::Host(HostRequest::Init));
                self.run(actions)?;
            }
            Some(prev) if prev.module_present && !info.module_present => {
                self.push_notification(Notification::HotPlug(HotPlug::CamRemoved));
                self.reset_module_state();
            }
            _ => {}
        }
        Ok(())
    }

    /// Reset per-module protocol + card-inference state after a CAM
    /// insert/remove edge: a fresh [`CiStack`] (so a re-insert re-handshakes
    /// cleanly instead of reusing stale session numbers) and cleared Part B
    /// baselines (so the next module's `ca_info`/`ca_pmt_reply` establishes
    /// its own fresh baseline rather than diffing against the departed
    /// module's), AND the managed CAS-layer state (#763 Task 6 fix): a stale
    /// `services`/`descramble_pids`/`emm_pids` set must not survive a
    /// departed or freshly-inserted module — the host must re-provision from
    /// scratch (the next `add_service` then correctly picks `Only` again).
    fn reset_module_state(&mut self) {
        self.stack = CiStack::new(self.bounds.stack, Arc::clone(&self.wall_clock));
        self.settle_until = None;
        self.awaiting_present = false;
        self.slot_ready_deadline = None;
        self.deferred_writes.clear();
        self.next_timer = None;
        self.last_caids = None;
        self.last_descrambling_ok = None;
        self.last_mmi_card_present = None;
        self.managed.clear();
    }

    /// Best-effort app-layer card-presence inference (Part B, #726): EN 50221
    /// CI slots are module-level only — there is no card-detect line (verified
    /// against real DD ddbridge / cxd2099 driver behaviour) — so this derives
    /// card insert/remove/change from signals the module already sends for
    /// other reasons. Returns any inferred [`Notification`]s (0 or 1); `note`
    /// itself is pushed by the caller.
    fn infer_card(&mut self, note: &Notification) -> Vec<Notification> {
        match note {
            Notification::CaInfo { ca_system_ids } => {
                let new_set: BTreeSet<u16> = ca_system_ids.iter().copied().collect();
                let mut out = Vec::new();
                if let Some(prev) = &self.last_caids {
                    if prev.is_empty() && !new_set.is_empty() {
                        out.push(Notification::HotPlug(HotPlug::CardInserted));
                    } else if !prev.is_empty() && new_set.is_empty() {
                        out.push(Notification::HotPlug(HotPlug::CardRemoved));
                    } else if !prev.is_empty() && !new_set.is_empty() && *prev != new_set {
                        out.push(Notification::HotPlug(HotPlug::CardChanged));
                    }
                }
                // #763 Task 4: feed the CAM's advertised CAIDs to the managed
                // CAS-layer state so `emm_pids` recomputes against the
                // already-stored CAT map (if `set_cat` ran first).
                self.managed.set_cam_caids(new_set.clone());
                self.last_caids = Some(new_set);
                out
            }
            Notification::CaPmtReply {
                program_number,
                ca_enable,
                descrambling_ok,
            } => {
                let mut out = Vec::new();
                if let Some(prev) = self.last_descrambling_ok {
                    if !prev && *descrambling_ok {
                        out.push(Notification::HotPlug(HotPlug::CardInserted));
                    } else if prev && !*descrambling_ok {
                        out.push(Notification::HotPlug(HotPlug::CardRemoved));
                    }
                }
                self.last_descrambling_ok = Some(*descrambling_ok);
                // #763 Task 5: diff this reply's programme-level status
                // against the last one recorded for `program_number` and
                // surface the edge-triggered `Notification::Entitlement`.
                if let Some((v, ok)) =
                    self.managed
                        .record_reply(*program_number, *ca_enable, *descrambling_ok)
                {
                    out.push(Notification::Entitlement {
                        program_number: *program_number,
                        ca_enable: v,
                        descrambling_ok: ok,
                    });
                }
                out
            }
            Notification::Mmi(ev) => {
                let present = Self::mmi_text(ev).and_then(|text| {
                    let lower = text.to_lowercase();
                    if MMI_CARD_ABSENT_KEYWORDS.iter().any(|k| lower.contains(k)) {
                        Some(false)
                    } else if MMI_CARD_PRESENT_KEYWORDS.iter().any(|k| lower.contains(k)) {
                        Some(true)
                    } else {
                        None
                    }
                });
                match present {
                    // Edge only: the same state repeated is not news.
                    Some(p) if self.last_mmi_card_present != Some(p) => {
                        self.last_mmi_card_present = Some(p);
                        vec![Notification::HotPlug(if p {
                            HotPlug::CardInserted
                        } else {
                            HotPlug::CardRemoved
                        })]
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// The free-text an [`MmiEvent`] carries, for the keyword heuristic above
    /// (title/subtitle/bottom/choices for a menu/list, the prompt for an
    /// enquiry; a `Close` carries no text).
    fn mmi_text(ev: &MmiEvent) -> Option<String> {
        match ev {
            MmiEvent::Menu(m) | MmiEvent::List(m) => {
                let mut s = format!("{} {} {}", m.title, m.subtitle, m.bottom);
                for choice in &m.choices {
                    s.push(' ');
                    s.push_str(choice);
                }
                Some(s)
            }
            MmiEvent::Enquiry { prompt, .. } => Some(prompt.clone()),
            MmiEvent::Close => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
