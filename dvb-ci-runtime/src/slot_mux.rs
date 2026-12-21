//! CI-slot multiplexer (#5080, #5106): services from several transport streams
//! through one CI slot.
//!
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) is one slot = one
//! input TS. A host with more tuners (or more muxes) than CI slots merges
//! services from several sources into one slot with [`CiSlotMux`], which
//! owns the PID and programme-number translation on both sides of the CAM:
//!
//! - **Write path** ([`CiSlotMux::write_packet_into`], or the allocating
//!   [`CiSlotMux::write_packet`]): each `(source, PID)`
//!   packet is written to the CAM exactly once, whatever the number of
//!   selected services of that source listing the PID, its transport header
//!   PID rewritten to the slot PID ([`SlotPidMap`], ISO/IEC 13818-1 §2.4.3.2
//!   Table 2-2 header; §2.4.3.3). The write path does **not** deduplicate:
//!   write each source packet exactly once (one call per `(source, packet)`
//!   per slot). Writing the same source packet twice forwards it to the CAM
//!   twice, and writing the same source CAT packet twice emits the
//!   synthesised slot CAT set twice (and advances its `0x0001` continuity
//!   counter twice); a host fanning packets out to several consumers must
//!   call the write methods only for the slot's own copy.
//! - **Control path** (the `prepare_*` / `commit` family, #5106): one `ca_pmt`
//!   per selected programme, built with [`dvb_ci::builder`] (EN 50221
//!   §8.4.3.4 Table 25) from a PMT whose programme number, elementary stream
//!   PIDs and `CA_descriptor` `CA_PID`s (ISO/IEC 13818-1 §2.6.16) are
//!   rewritten to the slot's numbers, sent as `only`/`add`/`update` +
//!   `ok_descrambling` and, on deselect, `update` + `not_selected`. Every
//!   change is two-phase: [`prepare_add`](CiSlotMux::prepare_add),
//!   [`prepare_update`](CiSlotMux::prepare_update),
//!   [`prepare_remove`](CiSlotMux::prepare_remove) and
//!   [`prepare_reprogram`](CiSlotMux::prepare_reprogram) return the `ca_pmt`
//!   plus a [`PreparedCaPmt`] token and mutate nothing; [`commit`](CiSlotMux::commit) applies the
//!   change once the host has sent the `ca_pmt`; dropping the token aborts it.
//!   [`SlotMuxIo`] drives the same sequence over a [`Driver`].
//!   With [`CiSlotMux::set_module_caids`] non-empty, every `ca_pmt` keeps only
//!   the programme- and ES-level `CA_descriptor`s of those `CA_system_id`s
//!   (#5090); the synthesised slot CAT is never filtered (it is the sources'
//!   union). [`CiSlotMux::reselect_ca_pmts`] re-sends the current selection
//!   as `only` + `add` after a CA session reopen, leaving every map and
//!   quarantine entry untouched.
//! - **Selections are reference-counted** (#5106) by an opaque
//!   [`HolderId`]. The first holder of a `(source, programme)` key receives
//!   the `ca_pmt`; a later holder of the same key is [`AddOutcome::AlreadyHeld`]
//!   (or [`AddOutcome::Updated`] when its PMT differs). Only the last holder's
//!   removal produces the `not_selected` `ca_pmt` and releases the slot PIDs
//!   and programme number; an earlier one is [`RemoveOutcome::StillHeld`].
//!   The mux never fans read-back out to holders: there is one consumer per
//!   key (the host's data plane), and read-back delivers per selected key.
//! - **Read path** ([`CiSlotMux::read_back_with`], or the collecting
//!   [`CiSlotMux::read_back`]): every descrambled packet is
//!   restored to its original PID through the inverse map and delivered once
//!   to each selected service of its source that lists that PID. It also
//!   records the delivery position of the slot PID, which is how the mux
//!   follows quarantine drain (#5106, see below).
//! - **CAT/EMM**: the slot carries one synthesised CAT on PID 0x0001
//!   (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7), the union of every source's
//!   `CA_descriptor`s with the `CA_PID`s rewritten to slot PIDs. When the
//!   union's descriptor loop exceeds one CAT section it is split across as
//!   many sections as needed (`section_number` 0..=`last_section_number`, one
//!   `version_number` for the set), packetised back to back on 0x0001 with
//!   one continuous continuity counter. The version increments on each
//!   content change. The set repeats at the sources' own cadence:
//!   [`CiSlotMux::write_packet`] on a source's CAT PID returns the current
//!   synthesised CAT packet(s) in place of that source packet, with a
//!   continuity counter of its own on 0x0001 that runs continuously across
//!   version bumps, sources and sections. Source CAT content is never passed
//!   through. EMM PIDs flow under the `(source, PID)` rule, so two networks'
//!   EMM PIDs do not merge. The CAT and EMM packets are the CAM's own input
//!   and are not delivered to services on read-back. A source's CAT survives
//!   its last service leaving (#5106): the EMM PIDs stay bound and the
//!   synthesised CAT keeps its entries until the source is dropped
//!   ([`CiSlotMux::remove_source`], closing or forced).
//! - **Filtering**: [`CiSlotMux::source_wants`] is the cheap packet-hot-path
//!   query "does the source want this PID in the slot" (its selected
//!   services' ES PIDs, ECM PIDs, dedicated PCR PIDs, its EMM PIDs and its
//!   own CAT PID); [`CiSlotMux::required_pids`] lists the same set.
//!
//! # Two-phase select / deselect
//!
//! A host sends a `ca_pmt` over a bounded command channel that can be full or
//! closed. The mux therefore never mutates on a prepare: a
//! [`PreparedCaPmt`] carries the token of one planned transition; the host
//! sends the returned `ca_pmt`, then calls [`commit`](CiSlotMux::commit) with
//! the token; dropping the token aborts and leaves every map, selection and
//! quarantine exactly as it was. If the send fails the host drops the token.
//! Only one prepared transition may be outstanding at a time (a later prepare
//! or any other control call discards an uncommitted one, and committing the
//! discarded token is [`SlotMuxError::StaleToken`]); a host that serialises
//! its control plane never meets that.
//!
//! A programme-number change on a selected key (only described, never produced
//! by this mux, whose keys carry the source's own programme number) uses
//! [`prepare_reprogram`](CiSlotMux::prepare_reprogram): one prepared
//! transition carrying the `not_selected` of the old programme and the
//! `add` of the new, atomic on commit and leaving the old selection intact on
//! abort. It can be prepared while the old key is still held by another
//! holder, in which case the old programme stays held and no `not_selected`
//! is produced ([`ChangeOutcome::OldStaysHeld`]). If the new key is already
//! selected for the same source, it keeps its record and the moved holder
//! joins it (an `update` `ca_pmt` when the PMT content differs, none when it
//! is the same) while the old key follows the usual rules (#5110).
//!
//! `AddOutcome::AlreadyHeld` vs `AddOutcome::Updated`, and whether a commit
//! applies a new record, are decided by the PMT's content (programme number,
//! PCR PID, CA descriptors and elementary-stream table, ignoring the section
//! header's version fields), never by the version tuple (#5110): a host that
//! re-encodes every assembled PMT at a fixed version still gets its update
//! applied.
//!
//! # Sequence tracking and quarantine drain
//!
//! Every forwarded packet takes a monotonic write sequence in its slot PID's
//! stream, also returned as a [`PacketSeq`]
//! ([`write_packet_into`](CiSlotMux::write_packet_into) -> `Ok(Some(seq))`,
//! [`write_packet`](CiSlotMux::write_packet),
//! [`write_source_cat`](CiSlotMux::write_source_cat)). **Every slot PID is
//! tracked, the synthesised CAT (`0x0001`, emitted in place of a source CAT
//! packet) and a source's EMM PIDs included** (#5115): the CI TS interface
//! is a loop-through, so the module returns every packet it is fed, in write
//! order. A CAT or EMM packet therefore advances its slot PID's drain
//! position on read-back exactly like an ES packet (the CAM's own input is
//! never *delivered to a service*); a timed-out CAT or EMM slot PID leaves
//! stale credit like any other, and its quarantine drains like any other.
//! (0.27.0 treated those two PIDs as write-only and released their quarantine
//! on the timeout only; that premise was wrong on loop-through hardware.)
//!
//! The host reports **only losses**: [`packet_lost(seq)`](CiSlotMux::packet_lost)
//! for one packet refused before reaching the module (writer-queue overflow)
//! and [`packets_lost(range)`](CiSlotMux::packets_lost) for a failed write of
//! a contiguous run; it never reports deliveries. Delivery is inferred from
//! read-back, which is in write order per slot PID while the module conforms,
//! so the mux keeps a per slot-PID drain position. Each read-back advances it
//! by **one** sequence (stepping over counters already reported lost); it
//! never marks later in-flight packets delivered (#5110).
//!
//! **The premise this rests on is not specified.** No clause of EN 50221
//! guarantees a one-to-one in-order return: base EN 50221 states no packet
//! order (ordering appears only in CI Plus, TS 103 205 §6.2.3 Table 1,
//! per `LTS_id`), and TS 103 205 §5.2 permits a watermarking or transcoding
//! CICAM to insert, delete or change TS packets. The mux handles both
//! directions:
//!
//! - a module returning **fewer** packets is the safe direction: the missing
//!   write keeps its quarantine until the timeout (`TimeoutCause::NotDrained`),
//!   a spurious gap warning and never a misdelivery;
//! - a module returning **more** packets is clamped: **the drain position
//!   never advances past what was issued** (#5117). A read-back with nothing
//!   left to deliver is returned as [`ReadBack::Overcount`], is delivered to
//!   **no** service, and advances nothing, so it cannot release a quarantine
//!   early. A host feeds the module the slot's output once per forwarded
//!   packet and calls `read_back_with` once per returned packet.
//!
//! **The clamp only bounds a net excess.** A module that duplicates one
//! packet and drops another returns one read-back per write, and counting
//! read-backs cannot tell that substitution from a conforming return -- so
//! the counting clamp alone would let a quarantine release early and a
//! genuinely late packet of the old owner reach the slot PID's next owner.
//! What counting lacks the returned packet carries: the packet's **read-back
//! identity** -- the fields a module returns unchanged (#5122, #5123). Per
//! slot PID the mux learns the identity from what it **wrote** and compares
//! it with each read-back: any difference is [`ReadBack::Identity`],
//! delivered to **no** service and advancing nothing, exactly like
//! `Overcount`. The identity is compared with the bytes written for the
//! sequence, not with a derived "previous + one", so the construction rules
//! that keep a conforming stream quiet hold by construction: a no-payload
//! packet (`adaptation_field_control` `'10'`) does not increment the
//! counter; a duplicate the writer sends with the same counter is legal for
//! at most one repeat; the null PID (`0x1FFF`) has no continuity; a
//! `discontinuity_indicator` (or, as a real capture may, an unflagged counter
//! jump) is written as-is and matched.
//!
//! **What the identity is** (the fields a module returns unchanged, and only
//! those). A conformance pass over ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5 (#5124)
//! narrowed the earlier fingerprint: a field a **conforming** module may
//! alter is not identity. **Kept**: the `continuity_counter` (4 bits,
//! §2.4.3.3), the `payload_unit_start_indicator`, `transport_priority` and
//! `adaptation_field_control` flags and the `PID` (Table 2-2), whether the
//! packet carries a non-empty adaptation field (Table 2-6), and the five
//! adaptation-field signal flags that steer PMT-CA signalling:
//! `discontinuity_indicator`, `random_access_indicator`,
//! `elementary_stream_priority_indicator`, `splicing_point_flag` and
//! `transport_private_data_flag`. **Dropped**: the PCR and the OPCR (clock
//! samples a module may restamp), `splice_countdown` (advances per packet),
//! the `transport_private_data_*` bytes (an opaque container), the
//! adaptation-field extension and its flag (remultiplexer signals),
//! `OPCR_flag`/`PCR_flag`, the adaptation-field length and the stuffing
//! bytes. A module returns a packet either unmodified or descrambled
//! (EN 50221 §6.2; TS 103 205 §5.2); descrambling rewrites the payload and
//! clears `transport_scrambling_control` and nothing else, so neither the
//! payload nor `transport_scrambling_control` is in the identity. Every
//! packet of a write sequence is recorded: a multi-packet emission (the
//! synthesised CAT set, one sequence spanning several `0x0001` packets) is
//! matched packet by packet, in order (#5123).
//!
//! **The window and the residual.** The written identity is remembered for
//! the last 16 written packets by write order. A sequence **aged out** of
//! the window has an unknown identity: its read-back is delivered, advances
//! the drain and is **never** reported as `Identity` (#5124: absence of
//! evidence is not evidence of a fault). Within the window, a duplicate and
//! a compensating drop more than 16 packets apart stay invisible when the
//! returned packet matches the write it replaces in every kept field: the
//! same `continuity_counter` (so the two writes are a multiple of 16 apart),
//! the same header flags and PID, the same adaptation-field presence and
//! signal flags only -- the clocks may freely differ, so a PCR-stamped stream
//! no longer gives the identity a per-packet discriminator. That is the real
//! residual: a substitution is caught only when the returned packet differs
//! from the write it replaces in a kept field, and only inside the 16-packet
//! window. Two plain payload-only packets of the same stream (same flags, no
//! adaptation field, counter a multiple of 16 apart, differing only in
//! payload) satisfy this -- the payload is not compared because descrambling
//! legitimately changes it.
//!
//! A read-back is classified ([`ReadBack`], #5115): a write of the slot
//! PID's **current** owner is `ReadBack::Delivered` (delivered to each
//! selected service of its source that lists the original PID, unless the
//! PID is the CAM's own input); a read-back while the slot PID still owes
//! stale credit is `ReadBack::Stale` (below) and delivered to **no**
//! service; a read-back beyond what the slot PID issued is
//! `ReadBack::Overcount` (above) and delivered to **no** service; a
//! read-back whose identity is not the written one is
//! `ReadBack::Identity` (above) and delivered to **no** service; otherwise
//! `ReadBack::Undelivered`. A host that does its own read-back must not
//! deliver a stale, overcount or identity packet as the current owner's
//! data: [`read_back_into`](CiSlotMux::read_back_into) says which one it
//! is, and [`read_back`](CiSlotMux::read_back) /
//! [`read_back_with`](CiSlotMux::read_back_with) already drop them.
//!
//! Lost counters are kept as disjoint ranges ahead of the drain position
//! (one `LostRun` per reported run, merged in place), so a long stall with a
//! queue overflow of one contiguous run costs one range however many packets
//! it spans (#5110 item 4).
//!
//! **Host ordering contract** (#5110 finding F5): a loss must be reported
//! before any later packet on the same slot PID is read back, or the next
//! read-back is counted against the lost counter and the drain under-counts.
//! That error direction is safe -- the drain position can never move past
//! what the host has reported or the module returned, so an entry waits
//! longer rather than releasing early -- and a late loss then surfaces as a
//! quarantine timeout (`TimeoutCause::NotDrained`). The crate's own driver
//! (`SlotMuxIo`) reports a failed write at submit time, before any later
//! read-back, so the contract holds there. A reported loss of a counter that
//! was already delivered is a no-op (a reader/writer race, not misuse);
//! `SlotMuxError::StrayLoss` is only for a sequence this mux never issued or
//! one already a pending loss.
//!
//! A slot PID or programme number released by a committed removal goes to a
//! quarantine set rather than being reused at once, because packets still in
//! flight on the slot under the old identity must not reach a new service.
//! Every removal path stamps its watermark ([`Watermark`], the highest
//! sequence issued before the release), including the PID drops of
//! [`set_cat`](CiSlotMux::set_cat) and a PMT update. The quarantine entry is
//! released inside the mux once every sequence up to its watermark is
//! delivered, lost, or older than the [`QuarantineTimeout`] the caller passed
//! to [`new_with`](CiSlotMux::new_with) (a module can swallow packets with no
//! signal). A removal's own packets therefore keep the entry quarantined until
//! they are drained; a loss reported after a removal for a **post-removal**
//! counter can never satisfy its watermark (the watermark is a counter of the
//! old owner's stream; a new owner's counters are strictly larger and the
//! proof is in the `StreamState` docs), and a loss reported for a pre-removal
//! counter counts towards the drain exactly as a read-back does. A same
//! `(source, x)` may re-take its own entry at any time; the host never calls a
//! drain method (there is none).
//!
//! On a quarantine **timeout** the timed-out slot PID's outstanding packets
//! may still be in the module: the timeout does not discard their accounting
//! but records them as `stale` read-back credit, so a late packet from the
//! timed-out owner consumes one credit and never advances the next owner's
//! drain position (#5110 finding F1). That late packet was written before
//! the next owner's (the loop-through returns packets in write order), so
//! the mux consumes the credit **first** and reports the packet as
//! [`ReadBack::Stale`]: it is delivered to **no** service, even when the slot
//! PID now carries another selection, and the host decides what to do with
//! the bytes (#5115). A stale read-back also drains nothing: it cannot
//! release a quarantine. This is generic to any timed-out slot PID, the CAT
//! and EMM PIDs included.
//!
//! Quarantine entries whose timeout has elapsed are released on the control
//! calls and on [`write_packet_into`](CiSlotMux::write_packet_into) /
//! [`write_source_cat`](CiSlotMux::write_source_cat) (
//! `&self`, interior mutability); a host polls
//! [`release_expired`](CiSlotMux::release_expired) to release them on a
//! timer. It returns a [`QuarantineRelease`] naming every identity the
//! timeout fallback released since the last call, each with its [`TimeoutCause`]:
//! a slot PID that did not drain is a gap in the host's loss reporting
//! (worth a WARN), while a programme number is a routine by-design timeout.
//! The releases are accumulated in the mux
//! (every sweep appends to a pending report), so a host that feeds the clock
//! through `observe_clock` still gets the report from `release_expired`.
//!
//! # Source lifetime
//!
//! [`CiSlotMux::remove_source`] marks a source as closing: it stops taking
//! writes and stops answering its CAT PID, and the mux drops it (with its CAT,
//! EMM PIDs and programme numbers) when its last selection leaves.
//! [`CiSlotMux::force_remove_source`] drops it at once and returns the
//! `not_selected` `ca_pmt`s for its remaining selections without applying
//! them: for a module pull, a host that does not send them. A source's CAT
//! survives its last service leaving, so the next service on that source
//! regains its EMM PIDs without waiting for a CAT version change. A CAT
//! registered for a source with no selection is stored without binding its
//! EMM PIDs (no slot PID, no synthesised CAT entry) until the source's first
//! committed selection binds it (#5110), so an unselected tuned source
//! contributes nothing to the slot.
//!
//! # Errors: retryable or not
//!
//! After a PMT or CAT change the caller chooses between retry and repair:
//!
//! - **Retryable** (a later call may succeed once the host state changes):
//!   [`SlotMuxError::NoCaDescriptor`] (the PMT has no CA yet, or is not the
//!   active section; retry on the next PMT change),
//!   [`SlotMuxError::UnknownService`] (the key is not selected; retry after
//!   selecting it), [`SlotMuxError::NotAClosingSource`] (retry the forced
//!   removal later), [`SlotMuxError::UnknownSource`] (retry after registering
//!   the source's CAT), [`SlotMuxError::StaleToken`] (redo the prepare),
//!   [`SlotMuxError::Ca`] and [`SlotMuxError::Io`] (a failed send, `CaError::NotSent`
//!   included; the token was dropped, so nothing changed: retry the prepare
//!   once the channel is open).
//! - **Capacity** (the slot is full of bound or quarantined identities):
//!   [`SlotMuxError::PidSpaceExhausted`] and
//!   [`SlotMuxError::ProgramNumberSpaceExhausted`]. Retrying after a drain
//!   (or the quarantine timeout) may succeed; retrying immediately will not.
//! - **Configuration or caller error** (needs a different argument, not a
//!   retry): [`SlotMuxError::DuplicateHolder`] (a holder id the mux already
//!   holds), [`SlotMuxError::BadProgramNumber`],
//!   [`SlotMuxError::SameProgramNumber`], [`SlotMuxError::PmtSerialize`],
//!   [`SlotMuxError::Cat`], [`SlotMuxError::CatSerialize`],
//!   [`SlotMuxError::Serialize`], [`SlotMuxError::InvalidCaPmt`],
//!   [`SlotMuxError::StrayPacket`], [`SlotMuxError::StrayLoss`],
//!   [`SlotMuxError::NotAligned`] and [`SlotMuxError::BadSync`].
//! - **Internal invariant breaks**, reported rather than panicking (never a
//!   caller error): [`SlotMuxError::UnboundPid`] and
//!   [`SlotMuxError::AlreadySelected`].
//!
//! # Typed identifiers
//!
//! [`SourceId`], [`ProgramNumber`], [`ServiceKey`], [`HolderId`],
//! [`PacketSeq`] and [`Watermark`] are the module's own newtypes: none of the
//! workspace crates this crate already depends on
//! (`dvb-si`, `dvb-ci`, `mpeg-ts`, `broadcast-core`) defines a programme-number
//! or source-id type (`PmtSection::program_number` and `CaPmt::program_number`
//! are bare `u16`); `Pid` is `mpeg_ts::pid::Pid`.
//!
//! # Identity when free
//!
//! A slot PID is the source's own PID while that PID is free in the slot; a
//! programme keeps its own number while that number is free. A single-source
//! caller therefore gets the same ES/ECM/EMM packets and `ca_pmt`s as the
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) path; the CAT section
//! is regenerated ([`CiSlotMux::slot_cat_packets`]) and carries the same
//! `CA_descriptor`s as the source's own (its packet bytes are not copied from
//! the source). A collision allocates from the user PID range
//! (`0x0020..=0x1FFE`, ETSI EN 300 468 §5.1.3: `0x0000..=0x001F` are the
//! signalling PIDs; ISO/IEC 13818-1 §2.4.3.3 Table 2-3) or the
//! programme-number range (`1..=0xFFFE`, `0x0000` is the NIT), avoiding every
//! PID the slot already uses.
//!
//! The map is strictly per `(source, PID)`: two sources never share a slot
//! PID; a colliding `(source, PID)` is remapped. A source's PID that is
//! already bound is shared by every selected service of *that source* listing
//! it: the CAM receives it once and the read path demultiplexes it to each
//! such service, in order, with its continuity counter untouched — one copy
//! on the slot, so the counter stays continuous as long as the source's own
//! stream is.
//!
//! A single source whose PIDs and programme numbers are all free in the slot
//! is carried unchanged: its ES, ECM, EMM and dedicated PCR packets and its
//! `ca_pmt` are byte-identical to the one-source path. Its CAT is not: the
//! slot CAT is always a synthesised section (its own `version_number`,
//! re-encoded `CA_descriptor`s). A slot whose union of `CA_descriptor`s is
//! large carries the synthesised CAT as a multi-section table, one version
//! across its sections.
//!
//! An allocation is stable for the life of a selection: it never changes
//! while a service that holds it is selected, so a `ca_pmt` already sent
//! keeps naming the PIDs the CAM is receiving.
//!
//! # Threading
//!
//! `CiSlotMux` is `Send` and `Sync`, so it can be shared through a lock:
//! [`write_packet_into`](CiSlotMux::write_packet_into),
//! [`write_source_cat`](CiSlotMux::write_source_cat),
//! [`read_back_with`](CiSlotMux::read_back_with),
//! [`packet_lost`](CiSlotMux::packet_lost),
//! [`packets_lost`](CiSlotMux::packets_lost),
//! [`source_wants`](CiSlotMux::source_wants) and
//! [`release_expired`](CiSlotMux::release_expired) (with their allocating
//! [`write_packet`](CiSlotMux::write_packet) / [`read_back`](CiSlotMux::read_back)
//! wrappers) take `&self` (the CAT continuity counter, the write sequences and
//! the quarantine drain state are behind short-held locks) while the control
//! calls (`prepare_*`, `commit`, `set_cat`, `remove_source` and friends) take
//! `&mut self`, so a host can hold an `RwLock` for a read lock on the packet
//! path and a write lock for a bind/unbind. `SlotMuxIo<D, C>` is `Send` when
//! `D` and `C` are. Binding or unbinding one service never re-sends another
//! selected service's `ca_pmt`.
//!
//! # Usage
//!
//! Drive a slot: select one programme from each of two sources, write their
//! packets to the CAM, read the descrambled slot stream back to the
//! services:
//!
//! ```rust
//! use dvb_ci_runtime::slot_mux::{SlotPidMap, SourceId};
//! use mpeg_ts::pid::Pid;
//!
//! let mut map = SlotPidMap::new();
//! let es = Pid::from_const(0x0100);
//! // First source: PID 0x0100 stays 0x0100.
//! let a = map.bind(SourceId::new(1), es).expect("slot PID");
//! // Second source: the same PID number collides and is remapped.
//! let b = map.bind(SourceId::new(2), es).expect("slot PID");
//! assert_eq!(a, es);
//! assert_ne!(b, es);
//! // The inverse map tells whose packet a read-back slot PID is.
//! assert_eq!(map.source_of(b), Some(SourceId::new(2)));
//! assert_eq!(map.original_pid(b), Some(es));
//! ```
//!
//! # Driving a real slot
//!
//! [`SlotMuxIo`] wraps one [`CiSlotMux`] with a [`Driver`] and a
//! [`CiDataDevice`], the way [`CaDescrambler`](crate::descrambler::CaDescrambler)
//! wraps a single TS: select services with [`SlotMuxIo::add_service`] (the
//! `ca_pmt` goes out on the driver), feed packets with
//! [`SlotMuxIo::feed_packet`], which returns the descrambled packets
//! delivered per service as [`ServiceDelivery`] values. A source CAT packet
//! fed to `feed_packet` writes the slot's synthesised CAT to the data device.
//!
//! A host that only drives the control plane with its own [`Driver`] uses
//! [`CiSlotMux`] directly, writes the packets returned by
//! [`CiSlotMux::write_packet`] (which include the synthesised CAT in place of
//! a source CAT packet) to its own data device, reports losses with
//! [`CiSlotMux::packet_lost`] / [`CiSlotMux::packets_lost`], and feeds the
//! slot's read-back to [`CiSlotMux::read_back_with`].
//!
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use dvb_ci::builder::{build_ca_pmt, build_ca_pmt_for_caids};
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::descriptors::ca::{CaDescriptor, TAG as CA_DESCRIPTOR_TAG};
use dvb_si::tables::cat::{CatCaEntry, CatSection};
use dvb_si::tables::pmt::{
    PMT_RESERVED_LENGTH_BITS, PMT_RESERVED_PID_BITS, PmtSection, PmtStream, StreamType,
};
use dvb_si::tables::{SectionBits, SectionVersion};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::{CAT as CAT_PID, NULL as NULL_PID};
use mpeg_ts::ts::{ContinuityCounter, TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

use crate::dataplane::{CiDataDevice, write_and_drain_progress, write_progress};
use crate::device::CaDevice;
use crate::driver::Driver;
use crate::event::Notification;
use crate::managed::CaError;

/// The user PID range (ETSI EN 300 468 §5.1.3: `0x0000..=0x001F` carry the
/// signalling tables; the user-defined PIDs above them run to `0x1FFE`).
const USER_PID_FIRST: u16 = 0x0020;
/// Last user PID (`0x1FFE`; `0x1FFF` is the null PID, ISO/IEC 13818-1
/// §2.4.3.3 Table 2-3).
const USER_PID_LAST: u16 = 0x1FFE;
/// First programme number a `ca_pmt` rename may allocate: `0` is reserved for
/// the Network Information Table (ISO/IEC 13818-1 §2.4.4.8).
const PROGRAM_NUMBER_FIRST: u16 = 1;
/// Last programme number a `ca_pmt` rename may allocate.
const PROGRAM_NUMBER_LAST: u16 = 0xFFFE;
/// The first `version_number` a synthesised slot CAT carries (the 5-bit field
/// of ISO/IEC 13818-1 §2.4.4.6's section header).
const CAT_VERSION_FIRST: u8 = 0;
/// The 5-bit `version_number` field mask of the CAT section header
/// (ISO/IEC 13818-1 §2.4.4.6).
const CAT_VERSION_MASK: u8 = 0x1F;
/// The first write counter a slot PID's stream carries: counter `0` means
/// "no packet written yet", so a packet's sequence is always non-zero and
/// `Watermark(0)` is the empty watermark.
const SEQ_COUNTER_FIRST: u64 = 1;

/// Caller-defined identity of one input transport stream ("source").
///
/// An opaque number; the caller assigns one per tuner/mux and uses the same
/// value on every packet, PMT, CAT and service key for that stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(u16);

impl SourceId {
    /// Construct a source id from its 16-bit value.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A 16-bit programme number (`program_number`, ISO/IEC 13818-1 §2.4.4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProgramNumber(u16);

impl ProgramNumber {
    /// Construct a programme number from its 16-bit value.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for ProgramNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Which input transport stream a service belongs to and its programme
/// number there: the key a host selects, updates and deselects by, and the
/// key a read-back delivery names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ServiceKey {
    /// The source the service is carried on.
    pub source: SourceId,
    /// The service's own `program_number` in that source.
    pub program_number: ProgramNumber,
}

impl ServiceKey {
    /// Construct a service key.
    #[must_use]
    pub const fn new(source: SourceId, program_number: ProgramNumber) -> Self {
        Self {
            source,
            program_number,
        }
    }
}

/// Opaque identity of one holder of a selection (#5106).
///
/// A host mints one per binding (a tuner session, a probe, a direct viewer)
/// and holds the same id across `add`, `update` and `remove` of that
/// selection. Two holders naming the same `(source, programme)` share one
/// selection: only the last holder's removal releases the slot PIDs and
/// programme number and produces the `not_selected` `ca_pmt`. The mux never
/// interprets the value beyond equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HolderId(u64);

impl HolderId {
    /// Construct a holder id from its 64-bit value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for HolderId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The write sequence of one forwarded packet in its slot PID's stream
/// (#5106).
///
/// Returned by [`write_packet_into`](CiSlotMux::write_packet_into) (wrapped in
/// `Some` for a forwarded packet) and [`write_source_cat`](CiSlotMux::write_source_cat)
/// for the synthesised CAT. Sequences within one slot PID strictly increase
/// in write order; 0 never names a packet.
///
/// The value packs the stream's slot PID and its per-stream write counter:
/// the 13-bit slot PID is in the top 16 bits and the counter in the low 48
/// bits (the 3 bits between them are zero), so a sequence names its stream
/// without a reverse map and the write path stays allocation-free. The
/// counter is 48 bits wide: a stream's sequence space is `2^48 - 1` packets,
/// which at a 10 Mbit/s video PID (~6650 packets/s, the fastest a TS PID
/// carries) is about 1340 years of continuous writing, so the counter
/// effectively never exhausts. Should it ever reach the maximum, the stream
/// refuses further writes with [`SlotMuxError::SequenceExhausted`] rather
/// than wrapping onto an earlier sequence (#5110 finding F6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PacketSeq(u64);

impl PacketSeq {
    /// The raw sequence value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }

    /// The slot PID of the stream this sequence belongs to: the top 16 bits
    /// of the packed value.
    #[must_use]
    pub const fn slot_pid(self) -> Pid {
        Pid::from_const((self.0 >> SEQ_COUNTER_BITS) as u16)
    }

    /// The per-stream write counter: the low 48 bits of the packed value,
    /// always `>= 1` for a real sequence.
    #[must_use]
    pub const fn counter(self) -> u64 {
        self.0 & SEQ_COUNTER_MASK
    }

    /// Rebuild a sequence from its raw packed value (a value the host kept
    /// from an earlier call). [`packet_lost`](CiSlotMux::packet_lost) and
    /// [`packets_lost`](CiSlotMux::packets_lost) validate it against what the
    /// mux issued and refuse a stray value with [`SlotMuxError::StrayLoss`].
    #[must_use]
    pub const fn from_raw(value: u64) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for PacketSeq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A quarantine watermark: every sequence issued to a slot PID up to (and
/// including) this value was written before the release that stamped it.
///
/// `Watermark(0)` is the empty watermark (nothing was ever written), so the
/// entry is drained at once. Read back from [`CiSlotMux::pid_watermark`] and

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Watermark(u64);

impl Watermark {
    /// The empty watermark: no sequence precedes the release.
    pub const EMPTY: Self = Self(0);

    /// Whether every sequence up to this watermark is drained or lost.
    #[must_use]
    pub const fn is_drained(self) -> bool {
        self.0 == 0
    }

    /// The raw sequence value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for Watermark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The caller-chosen timeout for releasing a quarantined slot identity whose
/// packets never come back (#5106).
///
/// A module can swallow a packet with no signal (no read-back and no reported
/// loss); the timeout is the fallback that eventually releases the quarantine
/// entry at `released_at + timeout`, where `released_at` is the caller's
/// monotonic clock value at the removal. There is no default: the caller
/// passes one to [`CiSlotMux::new_with`] (or sets it with
/// [`CiSlotMux::set_quarantine_timeout`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuarantineTimeout {
    /// How long a quarantined identity may wait for its last packet.
    pub timeout: Duration,
}

impl QuarantineTimeout {
    /// A quarantine timeout of `timeout` (measured on the caller's monotonic
    /// clock supplied to [`CiSlotMux::release_expired`]).
    #[must_use]
    pub const fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    /// No timeout fallback: a quarantined slot identity is released only when
    /// its write-sequence watermark drains (read back or reported lost), never
    /// on time. A host that wants the timeout fallback must pass a finite
    /// duration; choosing "no fallback" is this explicit value, never a
    /// library default.
    #[must_use]
    pub const fn never() -> Self {
        Self {
            timeout: Duration::MAX,
        }
    }

    /// The duration.
    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.timeout
    }
}

/// One descrambled packet read back from the slot, addressed to the service
/// whose source carried it.
///
/// The restored packet is shared: a PID listed by several services of one
/// source is one allocation, cloned as an `Arc` to each service.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServiceDelivery {
    /// The service the packet belongs to.
    pub service: ServiceKey,
    /// The source's original PID, restored in the packet header.
    pub pid: Pid,
    /// The whole 188-byte packet with its header PID restored, shared by
    /// every service of the source that lists the PID.
    pub packet: Arc<[u8]>,
}

/// One selected service; its slot programme number and bound slot PIDs are
/// already in [`SlotPidMap`] and [`ProgramNumberMap`].
#[derive(Debug, Clone)]
struct SelectedService {
    identity: ServiceKey,
    pmt_raw: Vec<u8>,
    es_pids: Vec<Pid>,
    ca_pids: Vec<Pid>,
    pcr_pid: Pid,
    /// The holders currently holding this selection (`HolderId` -> the PMT
    /// this holder added or last updated). Never empty.
    holders: BTreeMap<HolderId, Vec<u8>>,
    /// What the service record was built from, after the module's CAID
    /// filter: a holder's prepare whose PMT content differs is an update
    /// ([`AddOutcome::Updated`]) even when the version tuple is the same
    /// (#5110).
    content: PmtContent,
}

/// What makes two PMTs of one programme the same selection: everything the
/// mux's `ca_pmt` and PID binding for it is built from, **after** the
/// module's CAID filter (`module_caids`) is applied:
///
/// - the programme number, PCR PID and every elementary stream's type and PID
///   (the `ca_pmt` carries all streams; the PID binding is ES ∪ CA ∪ PCR);
/// - the programme-level and per-stream `CA_descriptor`s that survive the
///   module's CAID filter, verbatim and in order (the `CA_PID`s the mux
///   binds and the `ca_pmt` carries).
///
/// It leaves out the section header (`version_number`,
/// `current_next_indicator`, `section_number`, `last_section_number`), the
/// CRC, non-CA descriptors (a `ca_pmt` drops them) and CA descriptors whose
/// `CA_system_id` the module does not advertise (a `ca_pmt` drops those too:
/// a change confined to such a descriptor produces a byte-identical
/// `ca_pmt`, so it is `Unchanged`, not `Update`) (#5110 finding F7).
///
/// This is the equality key for [`AddOutcome::AlreadyHeld`] vs
/// [`AddOutcome::Updated`] and for whether a commit's side effects fire
/// (#5110): the change is detected from the content, never from the version
/// tuple. The one comparison is [`ChangeKind::of`]; prepare makes it and
/// commit applies it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PmtContent {
    program_number: u16,
    pcr_pid: Pid,
    program_ca: Vec<u8>,
    streams: Vec<(u8, Pid, Vec<u8>)>,
}

impl PmtContent {
    /// The content key of `pmt` under the module's CAID filter: `module_caids`
    /// empty means unfiltered, otherwise only `CA_descriptor`s whose
    /// `CA_system_id` is in the set survive (exactly what
    /// [`CiSlotMux::build_slot_ca_pmt`] keeps; #5110 finding F7).
    fn of(pmt: &PmtSection<'_>, module_caids: &BTreeSet<u16>) -> Self {
        let allowed =
            |ca_system_id: u16| module_caids.is_empty() || module_caids.contains(&ca_system_id);
        Self {
            program_number: pmt.program_number,
            pcr_pid: pmt.pcr_pid,
            program_ca: ca_descriptor_bytes(&pmt.program_info, &allowed),
            streams: pmt
                .streams
                .iter()
                .map(|s| {
                    (
                        s.stream_type.to_u8(),
                        s.elementary_pid,
                        ca_descriptor_bytes(&s.es_info, &allowed),
                    )
                })
                .collect(),
        }
    }
}

/// Every `CA_descriptor` of a descriptor loop that `allowed`'s CAID filter
/// keeps, verbatim and in order (tag, length, body): the descriptors the
/// mux's `ca_pmt` carries and whose `CA_PID`s the mux binds. A descriptor
/// whose body does not parse is kept when the filter is unfiltered (it
/// still occupies its slot in the loop) and dropped when a CAID set is given
/// (the builder drops it too: a descriptor with no readable `CA_system_id`
/// is dropped).
fn ca_descriptor_bytes(loop_: &DescriptorLoop<'_>, allowed: &dyn Fn(u16) -> bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, body) in loop_.raw_tags() {
        if tag != CA_DESCRIPTOR_TAG {
            continue;
        }
        let Ok(len) = u8::try_from(body.len()) else {
            continue;
        };
        match CaDescriptor::from_body(body) {
            Ok(ca) if allowed(ca.ca_system_id) => {}
            Ok(_) => continue,
            Err(_) if allowed(0) => {}
            Err(_) => continue,
        }
        out.push(tag);
        out.push(len);
        out.extend_from_slice(body);
    }
    out
}

/// What a prepare decided about a PMT against an already-selected record:
/// the one comparison of PMT content that `prepare_*` makes and `commit`
/// applies, so the two can never disagree about whether something changed
/// (#5110). `Unchanged` records the holder only; `Update` replaces the PMT
/// record (PIDs, CA PIDs, PCR PID, stored PMT).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    Unchanged,
    Update,
}

impl ChangeKind {
    /// Compare `content` with the selected record's content. The only place
    /// a PMT change is decided; commit uses the result, never re-comparing.
    fn of(record: &PmtContent, incoming: &PmtContent) -> Self {
        if record == incoming {
            Self::Unchanged
        } else {
            Self::Update
        }
    }

    fn is_update(self) -> bool {
        matches!(self, Self::Update)
    }
}

/// The injective `(source, PID) -> slot PID` map.
///
/// A slot PID is a source's own PID while that PID is free in the slot;
/// otherwise, and whenever another source already holds that PID, it comes
/// from the user PID range. The map is strictly per `(source, PID)`: no two
/// `(source, PID)` pairs share a slot PID, so a colliding PID of another
/// source is always remapped.
///
/// While `SlotPidMap` tracks bound mappings only, the [`CiSlotMux`] keeps its
/// released (quarantined) slot PIDs in its own drain state until they drain
/// or time out; the same `(source, PID)` may re-take its own quarantined slot
/// PID at any time.
#[derive(Debug, Clone)]
pub struct SlotPidMap {
    forward: BTreeMap<(SourceId, Pid), Pid>,
    reverse: BTreeMap<Pid, (SourceId, Pid)>,
    next_pid: u16,
}

impl Default for SlotPidMap {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotPidMap {
    /// An empty map; the first allocation scans from `0x0020`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            forward: BTreeMap::new(),
            reverse: BTreeMap::new(),
            next_pid: USER_PID_FIRST,
        }
    }

    /// The slot PID for `(source, pid)`: the existing mapping when there is
    /// one (the slot PID never moves under a sent `ca_pmt`), else the source
    /// PID itself when that PID is free in the slot, else a fresh slot PID
    /// from the user range that is not bound.
    ///
    /// This map holds bound mappings only and knows nothing of quarantine.
    /// A caller driving a [`SlotPidMap`] on its own therefore sees only its
    /// own bindings; [`CiSlotMux`] binds through `bind_free`, which also
    /// excludes its quarantine set so a released slot PID is never handed
    /// out while its packets are still in flight.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] when every user PID is bound.
    pub fn bind(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        self.bind_free(source, pid, &|_| false)
    }

    /// As [`bind`](Self::bind) but never hands out a slot PID `busy` refuses
    /// (the mux's quarantine), nor the identity `pid` when `busy` refuses it.
    fn bind_free(
        &mut self,
        source: SourceId,
        pid: Pid,
        busy: &dyn Fn(Pid) -> bool,
    ) -> Result<Pid, SlotMuxError> {
        let key = (source, pid);
        if let Some(&slot) = self.forward.get(&key) {
            return Ok(slot);
        }
        let slot = if (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value())
            && !self.reverse.contains_key(&pid)
            && !busy(pid)
        {
            self.advance_past(pid.value());
            pid
        } else {
            self.allocate_pid_free(busy)?
        };
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
        Ok(slot)
    }

    /// Bind `(source, pid)` to exactly `slot`: the re-take of its own
    /// quarantined slot PID ([`CiSlotMux`]'s quarantine drain calls this).
    fn bind_known(&mut self, source: SourceId, pid: Pid, slot: Pid) {
        let key = (source, pid);
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
    }

    /// Release the mapping for `(source, pid)` if it is bound. Returns the
    /// slot PID that was released.
    ///
    /// [`CiSlotMux`] moves the released slot PID to its quarantine drain;
    /// this map just forgets it.
    pub fn release(&mut self, source: SourceId, pid: Pid) -> Option<Pid> {
        let key = (source, pid);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        Some(slot)
    }

    /// The slot PID for `(source, pid)`, if bound.
    #[must_use]
    pub fn lookup(&self, source: SourceId, pid: Pid) -> Option<Pid> {
        self.forward.get(&(source, pid)).copied()
    }

    /// The `(source, pid)` a bound slot PID was taken from.
    #[must_use]
    pub fn inverse(&self, slot_pid: Pid) -> Option<(SourceId, Pid)> {
        self.reverse.get(&slot_pid).copied()
    }

    /// The source whose packets carry this bound slot PID.
    #[must_use]
    pub fn source_of(&self, slot_pid: Pid) -> Option<SourceId> {
        self.inverse(slot_pid).map(|(source, _)| source)
    }

    /// The source's original PID a bound slot PID was taken from.
    #[must_use]
    pub fn original_pid(&self, slot_pid: Pid) -> Option<Pid> {
        self.inverse(slot_pid).map(|(_, pid)| pid)
    }

    /// The number of bound `(source, PID)` pairs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.forward.len()
    }

    /// Whether no mapping is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }

    /// Allocate the first free user PID from the rotating cursor; the cursor
    /// is what keeps successive allocations O(1). A bound slot PID is never
    /// handed out, nor one `busy` refuses.
    fn allocate_pid_free(&mut self, busy: &dyn Fn(Pid) -> bool) -> Result<Pid, SlotMuxError> {
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next_pid;
            self.next_pid = if self.next_pid == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                self.next_pid + 1
            };
            let candidate = Pid::from_const(candidate);
            if !self.reverse.contains_key(&candidate) && !busy(candidate) {
                return Ok(candidate);
            }
        }
        Err(SlotMuxError::PidSpaceExhausted)
    }

    /// Move the cursor past a value that is now in use, so the next scan does
    /// not start on it.
    fn advance_past(&mut self, used: u16) {
        if self.next_pid == used {
            self.next_pid = if used == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                used + 1
            };
        }
    }
}

/// The injective `(source, program_number) -> ca_pmt program_number` map:
/// identity when the number is free in the slot, otherwise allocated from
/// `1..=0xFFFE`.
///
/// Like [`SlotPidMap`], the map tracks bound numbers only; the [`CiSlotMux`]
/// keeps a released number in its own quarantine drain. The same
/// `(source, program_number)` may re-take its own quarantined number at any
/// time.
#[derive(Debug, Clone, Default)]
struct ProgramNumberMap {
    forward: BTreeMap<(SourceId, ProgramNumber), u16>,
    reverse: BTreeMap<u16, (SourceId, ProgramNumber)>,
    next_number: u16,
}

impl ProgramNumberMap {
    fn bind_known(&mut self, source: SourceId, program_number: ProgramNumber, slot: u16) {
        self.forward.insert((source, program_number), slot);
        self.reverse.insert(slot, (source, program_number));
    }

    fn release(&mut self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        let key = (source, program_number);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        Some(slot)
    }

    /// The slot programme number bound for `(source, program_number)`.
    fn lookup(&self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        self.forward.get(&(source, program_number)).copied()
    }

    /// The `(source, program_number)` a bound slot programme number names.
    fn key_for_slot(&self, slot: u16) -> Option<(SourceId, ProgramNumber)> {
        self.reverse.get(&slot).copied()
    }
}

/// Errors from the CI-slot multiplexer.
///
/// For which arms are retryable after a PMT or CAT change and which are
/// capacity or configuration errors, see the module docs ("Errors: retryable
/// or not").
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SlotMuxError {
    /// Internal invariant break: the source already has a selection under
    /// this programme number but no service record holds it. Reported, never
    /// a caller error.
    #[error("source {source_id} already has programme {program_number} selected")]
    #[non_exhaustive]
    AlreadySelected {
        /// The source.
        source_id: SourceId,
        /// The programme number.
        program_number: ProgramNumber,
    },
    /// The service is not selected in the slot (or the holder does not hold
    /// it). Retryable: select the service first.
    #[error("service {service:?} is not selected")]
    #[non_exhaustive]
    UnknownService {
        /// The service looked up.
        service: ServiceKey,
    },
    /// No PMT or CAT was ever registered for the source. Retryable: register
    /// the source's CAT first.
    #[error("source {source_id} is not registered")]
    #[non_exhaustive]
    UnknownSource {
        /// The source looked up.
        source_id: SourceId,
    },
    /// The source is a known one and the PID is in its `required_pids`, but
    /// the `(source, PID)` pair has no slot PID bound — an internal
    /// invariant break (every required PID is bound when a service is
    /// selected or a CAT registered), never a caller error.
    #[error("source {source_id} owns PID {pid} but has no slot PID bound for it")]
    #[non_exhaustive]
    UnboundPid {
        /// The source the packet (or read-back) belongs to.
        source_id: SourceId,
        /// The source PID in the source's `required_pids` without a mapping.
        pid: Pid,
    },
    /// [`CiSlotMux::force_remove_source`] was called for a source that is not
    /// closing (still has a selected service and was not marked by
    /// [`CiSlotMux::remove_source`]). Retryable: call `remove_source` first,
    /// then the forced removal.
    #[error("source {source_id} is not closing")]
    #[non_exhaustive]
    NotAClosingSource {
        /// The source that was not closing.
        source_id: SourceId,
    },
    /// Every user PID (`0x0020..=0x1FFE`) is in use or quarantined in the
    /// slot. Capacity error: retry after a quarantine drain or timeout.
    #[error("slot PID space exhausted")]
    PidSpaceExhausted,
    /// Every programme number is in use or quarantined in the slot. Capacity
    /// error: retry after a quarantine drain or timeout.
    #[error("slot programme number space exhausted")]
    ProgramNumberSpaceExhausted,
    /// A slot PID's 48-bit write-sequence counter is exhausted (`2^48 - 1`
    /// packets written to that stream; unreachable in practice, ~1340 years
    /// at 10 Mbit/s). Capacity error: the counter cannot wrap (a wrapped
    /// sequence would collide with an earlier one), so the stream refuses
    /// further writes. Recovery: release the slot PID (remove its selection)
    /// and re-bind it: its quarantine release resets the exhausted stream to
    /// a fresh one (#5110 finding F6).
    #[error("write sequence space of slot PID {slot_pid} is exhausted")]
    #[non_exhaustive]
    SequenceExhausted {
        /// The slot PID whose stream is exhausted.
        slot_pid: Pid,
    },
    /// A packet handed to the mux is not a whole 188-byte packet.
    /// Configuration error.
    #[error("packet is {len} bytes, not a whole 188-byte TS packet")]
    #[non_exhaustive]
    NotAligned {
        /// The rejected length.
        len: usize,
    },
    /// A packet's sync byte is not `0x47` (ISO/IEC 13818-1 §2.4.3.3).
    /// Configuration error.
    #[error("packet sync byte is 0x{sync:02X}, not 0x47")]
    #[non_exhaustive]
    BadSync {
        /// The byte found where the sync byte belongs.
        sync: u8,
    },
    /// The PMT for a service carries no `CA_descriptor` at programme or ES
    /// level (ISO/IEC 13818-1 §2.6.16), nothing to descramble. Retryable on a
    /// later PMT.
    #[error("PMT for programme {program_number} has no CA_descriptor")]
    #[non_exhaustive]
    NoCaDescriptor {
        /// The programme whose PMT carried no CA info.
        program_number: ProgramNumber,
    },
    /// The PMT could not be serialized back to its raw section form.
    /// Configuration error.
    #[error("PMT serialization failed")]
    PmtSerialize,
    /// The CAT's descriptor loop carried a truncated `CA_descriptor`.
    /// Configuration error.
    #[error(transparent)]
    Cat(#[from] dvb_si::error::Error),
    /// The synthesised CAT section could not be serialized, or its
    /// descriptor union does not fit the section-number space.
    /// Capacity/config error.
    #[error("CAT serialization failed: {0}")]
    CatSerialize(#[source] dvb_si::error::Error),
    /// The `ca_pmt` has no valid wire encoding. Configuration error.
    #[error(transparent)]
    Serialize(#[from] dvb_ci::Error),
    /// Building or sending the `ca_pmt` failed. Retryable after a failed send.
    #[error(transparent)]
    Ca(#[from] CaError),
    /// Sending a `ca_pmt` to the control-plane device failed. Retryable.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A write to the CI data device failed ([`SlotMuxIo::feed_packet`](SlotMuxIo::feed_packet),
    /// #5115). `written` is the whole-packet bytes the device accepted before
    /// the failure and `requested` the bytes the call was offered: the
    /// packets not written were reported lost by write sequence to the mux
    /// (so their quarantine drains on the loss report instead of timing
    /// out), and read-back of what did reach the module delivers the rest.
    /// The same counts are on the device error itself
    /// ([`write_progress`]).
    #[error("CI data device write failed after {written} of {requested} bytes: {source}")]
    #[non_exhaustive]
    DataWrite {
        /// The device accepted this many bytes before failing.
        written: usize,
        /// The failed call was offered this many bytes.
        requested: usize,
        /// The underlying device error.
        #[source]
        source: io::Error,
    },
    /// A holder id is already held on a selection it is not adding. A
    /// holder id is single-use per selection: remove it before re-adding.
    /// Configuration error.
    #[error("holder {holder} is already held on {service:?}")]
    #[non_exhaustive]
    DuplicateHolder {
        /// The holder id already in use.
        holder: HolderId,
        /// The selection holding it.
        service: ServiceKey,
    },
    /// [`CiSlotMux::prepare_reprogram`] was given a new programme number that
    /// is `0` (the NIT's) or the same as the old one. Configuration error.
    #[error("programme number {program_number} cannot be assigned to a ca_pmt")]
    #[non_exhaustive]
    BadProgramNumber {
        /// The rejected programme number.
        program_number: ProgramNumber,
    },
    /// [`CiSlotMux::prepare_reprogram`] named the new programme equal to the
    /// old one. Configuration error.
    #[error("new programme number {program_number} is the same as the old one")]
    #[non_exhaustive]
    SameProgramNumber {
        /// The programme number.
        program_number: ProgramNumber,
    },
    /// The token was superseded (a later prepare or control call discarded
    /// it, or it belongs to a different mux). Retryable: redo the prepare.
    #[error("the prepared change was superseded")]
    StaleToken,
    /// The `ca_pmt` bytes given to a loss-range conversion are not a
    /// `ca_pmt` this mux can name. Configuration error.
    #[error("not a ca_pmt: {detail}")]
    #[non_exhaustive]
    InvalidCaPmt {
        /// Why it could not be read.
        detail: &'static str,
    },
    /// A packet was submitted for a source that is closing (removed by
    /// [`CiSlotMux::remove_source`]) or unknown. Configuration error for a
    /// wrong source; the closing case is the caller submitting after
    /// removal.
    #[error("source {source_id} is closing")]
    #[non_exhaustive]
    StrayPacket {
        /// The source the packet named.
        source_id: SourceId,
    },
    /// A sequence was reported lost that this mux never issued (or that was
    /// already reported lost). Configuration error.
    #[error("sequence {seq} was not issued")]
    #[non_exhaustive]
    StrayLoss {
        /// The sequence named.
        seq: PacketSeq,
    },
}

/// What a prepare does: the operation a [`PreparedCaPmt`] token commits.
#[derive(Debug, Clone)]
enum PreparedOp {
    Add {
        service: ServiceKey,
        holder: HolderId,
        pmt_raw: Vec<u8>,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
        /// For a brand-new key: the planned slot programme number and the
        /// planned slot PID for every PIDs the selection binds, installed on
        /// commit with `bind_known`. Empty for a holder joining an existing
        /// key.
        new_program: Option<u16>,
        new_pids: Vec<(Pid, Pid)>,
        /// For a key already selected: what the prepare decided about the
        /// incoming PMT against the stored record, the one place change is
        /// decided (#5110). A brand-new selection carries `Update` (there is
        /// no record to compare against).
        change: ChangeKind,
        content: PmtContent,
    },
    Remove {
        service: ServiceKey,
        holder: HolderId,
        /// The last holder leaving: release PIDs and programme number.
        last: bool,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
    },
    Reprogram {
        old_service: ServiceKey,
        holder: HolderId,
        new_program_number: ProgramNumber,
        pmt_raw: Vec<u8>,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
        content: PmtContent,
        /// Old key had other holders: old selection stays.
        old_stays_held: bool,
        /// Where the moved holder lands.
        target: ReprogramTarget,
    },
}

/// Where a reprogramme's holder lands on commit (#5106, #5110).
#[derive(Debug, Clone)]
enum ReprogramTarget {
    /// The new key was not selected: install a brand-new selection with the
    /// planned slot programme number and PIDs.
    New {
        slot_program: u16,
        planned_pids: Vec<(Pid, Pid)>,
    },
    /// The new key was already selected by this source: `holder` joins that
    /// record. `change` is the prepare's one content comparison; an `Update`
    /// replaces the record with the moved PMT and binds the planned PIDs,
    /// `Unchanged` only records the holder.
    Join {
        change: ChangeKind,
        planned_pids: Vec<(Pid, Pid)>,
    },
}

impl PreparedOp {
    fn outcome(&self) -> PreparedOutcome {
        match self {
            PreparedOp::Add { .. } => PreparedOutcome::Added,
            PreparedOp::Remove { last, .. } => {
                if *last {
                    PreparedOutcome::Released
                } else {
                    PreparedOutcome::StillHeld
                }
            }
            PreparedOp::Reprogram { old_stays_held, .. } => {
                if *old_stays_held {
                    PreparedOutcome::OldStaysHeld
                } else {
                    PreparedOutcome::Reprogrammed
                }
            }
        }
    }
}
/// A prepared control change (#5106): the `ca_pmt` bytes to send and the
/// token that commits the planned mux mutation.
///
/// Produced by [`CiSlotMux::prepare_add`], [`CiSlotMux::prepare_update`],
/// [`CiSlotMux::prepare_remove`] or [`CiSlotMux::prepare_reprogram`]. Send
/// [`ca_pmt`](Self::ca_pmt) to the module, then pass the token to
/// [`CiSlotMux::commit`]; drop it to abort with no change. The token also
/// carries [`outcome`](Self::outcome), the answer describing the planned
/// outcome.
///
/// The token is deliberately not `Clone` (nor `Copy`): dropping it is the
/// abort, so there must be no second copy that could commit after the first
/// was dropped. A token is committed at most once; a superseded token is
/// refused with [`SlotMuxError::StaleToken`].
///
/// ```compile_fail
/// # use dvb_ci_runtime::slot_mux::PreparedCaPmt;
/// # fn f(token: PreparedCaPmt) {
/// let second = token.clone();
/// drop(token);
/// # let _ = second;
/// # }
/// ```
#[derive(Debug)]
#[must_use = "a prepared change mutates nothing until it is committed"]
pub struct PreparedCaPmt {
    /// The `ca_pmt` bytes to send to the module before committing.
    pub ca_pmt: Vec<u8>,
    /// The answer describing the planned outcome.
    pub outcome: PreparedOutcome,
    /// The mux generation when this token was prepared; a later prepare or
    /// control call bumps it.
    generation: u64,
    op: Box<PreparedOp>,
    /// The planned outcome for `commit` to return.
    commit: CommitOutcome,
}

impl PreparedCaPmt {
    /// The token id the caller may inspect for logging; it is not stable
    /// across mux instances.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// What a slot packet read back from the module became
/// ([`CiSlotMux::read_back_with`], [`CiSlotMux::read_back`], #5115, #5117,
/// #5122).
///
/// A read-back is in write order per slot PID while the module conforms, so
/// the mux knows which write it answers. Neither EN 50221 nor a conforming
/// module guarantees that one-to-one in-order return (TS 103 205 §5.2 allows
/// a watermarking or transcoding CICAM to insert, delete or change packets;
/// base EN 50221 states no packet order): the mux never advances its drain
/// position past what it issued (#5117), and a read-back beyond that is
/// reported here as an anomaly instead of being consumed. The returned
/// packet's `continuity_counter` is compared with the counter the stream
/// **wrote** for the sequence it would deliver (ISO/IEC 13818-1 §2.4.3.3,
/// #5122): a duplicated packet shows a repeated counter and a dropped one a
/// skipped counter, so a module that duplicates one packet and drops another
/// -- whose read-back counts still match -- is still seen. Cases told apart
/// so the host never receives a late packet of a previous owner, or a
/// duplicate, as the current owner's data:
///
/// - delivered to one or more selected services of its source
///   ([`ReadBack::Delivered`], the mux only);
/// - stale: a late packet of an owner whose quarantine **timed out**, which
///   belongs to no current owner ([`ReadBack::Stale`]);
/// - overcount: a read-back beyond what the slot PID issued -- the module
///   returned a duplicate or an inserted packet ([`ReadBack::Overcount`]);
/// - identity: the returned counter is not the written one ([`ReadBack::Identity`],
///   #5122);
/// - nothing: a slot PID no selection lists, a CAT/EMM packet (never
///   delivered to a service), or a packet with no outstanding write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadBack {
    /// The packet answered the next undelivered write of the slot PID's
    /// current owner (the slot PID is bound, or quarantined for the
    /// selection that wrote it). It is delivered to every selected service
    /// of its source that lists the PID (`read_back_with` calls back for
    /// each; `read_back` returns them) unless the PID is the CAT or an EMM
    /// PID (the CAM's own input: advances the drain, reaches no service).
    Delivered,
    /// The packet was a late return of a write issued under a **previous**
    /// owner of the slot PID whose quarantine timed out
    /// ([`CiSlotMux::release_expired`] / [`CiSlotMux::observe_clock`] /
    /// [`CiSlotMux::write_packet`] / [`CiSlotMux::write_source_cat`]): it
    /// belongs to no current owner and was **not** delivered to any service,
    /// even when the slot PID now carries another selection (#5115). The
    /// host decides what to do with the bytes (typically drop them). The
    /// packet consumed one unit of the timed-out owner's stale credit, and
    /// it did not advance the current owner's drain position.
    Stale {
        /// The slot PID the packet carried.
        slot_pid: Pid,
        /// The `(source, PID)` that owned the slot PID when the packet was
        /// written (what its header PID restores to), while that binding is
        /// known: both when the same `(source, PID)` re-took the slot PID
        /// after its own timeout, and until another `(source, PID)` binds
        /// the slot PID. `None` once a different `(source, PID)` owns the
        /// slot PID (the late packet belongs to no owner that exists now).
        origin: Option<(SourceId, Pid)>,
    },
    /// The packet was a read-back the slot PID had **no write outstanding
    /// for** (#5117): the module returned more packets on this slot PID than
    /// it was given (a duplicated or inserted TS packet, TS 103 205 §5.2).
    /// It is delivered to **no** service and did not advance the drain
    /// position, so a quarantine it could otherwise have released early
    /// stays held (it can only time out, the safe direction). The host
    /// should report this: the module is not returning what it was given,
    /// which is a hardware or module fault.
    ///
    /// This detects a **net excess** only. A module whose duplicates and
    /// drops cancel out within one quarantine window returns one read-back
    /// per write; counting cannot tell that substitution from a conforming
    /// return, so the quarantine can release early and a late packet can
    /// then be delivered to the slot PID's next owner.
    Overcount {
        /// The slot PID the packet carried.
        slot_pid: Pid,
    },
    /// The returned packet's identity is not the one the stream **wrote**
    /// for the sequence (and packet position within it) it would deliver
    /// (#5122, #5123, #5124): the module did not return a faithful echo of
    /// what it was given. The identity is every field a conforming module
    /// returns unchanged and only those (the conformance pass over
    /// ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5, #5124): the
    /// `continuity_counter` (4 bits, §2.4.3.3), `payload_unit_start_indicator`,
    /// `transport_priority`, `adaptation_field_control`, the `PID` (Table
    /// 2-2), whether the packet carries a non-empty adaptation field (Table
    /// 2-6), and the five adaptation-field signal flags that steer PMT-CA
    /// signalling: `discontinuity_indicator`, `random_access_indicator`,
    /// `elementary_stream_priority_indicator`, `splicing_point_flag` and
    /// `transport_private_data_flag`. Not in the identity: the payload,
    /// `transport_scrambling_control` (descrambling changes them), the PCR
    /// and OPCR (a conforming module may restamp a clock), `splice_countdown`,
    /// the private-data bytes, the adaptation-field extension, the clock
    /// flags, the adaptation-field length and the stuffing bytes (all of
    /// which a conforming module may alter). A duplicated packet shows a
    /// different identity from the write it replaces when it differs in a
    /// kept field, so a module that duplicates one packet and drops another
    /// -- whose read-back counts still match -- is caught here, which
    /// counting alone cannot do. The packet is delivered to **no** service
    /// and advances nothing, so a quarantine it would otherwise have released
    /// early stays held. The host should report it: the module is corrupting
    /// the slot stream.
    ///
    /// **The window and the residual:** the written identity is remembered
    /// for the last 16 written packets by write order. A sequence that has
    /// aged out of the window is **unknown**, not a mismatch (#5124): its
    /// read-back is delivered and advances the drain and is never reported
    /// `Identity`. Inside the window, a duplicate and a compensating drop
    /// more than 16 packets apart stay invisible **only** when the returned
    /// packet is identical to the write it replaces in every kept field --
    /// the same counter (a multiple of 16 apart), the same header flags and
    /// PID, the same adaptation-field presence and signal flags -- the clocks
    /// and other droppable fields may differ. Two plain payload-only packets
    /// of the stream that differ only in payload and are 16-counter-cycles
    /// apart are such a pair. The identity is compared with the bytes
    /// **written** for the sequence, so the rules that keep a conforming
    /// stream quiet hold by construction: a no-payload packet
    /// (`adaptation_field_control` `'10'`) leaves the counter as the writer
    /// sent it; a duplicate the writer sends with the same counter is
    /// delivered (both writes carried it); the null PID (`0x1FFF`) has no
    /// continuity; a signalled `discontinuity_indicator` is written as-is and
    /// matched. Every packet of a multi-packet write sequence (the
    /// synthesised CAT set) is recorded and matched in order.
    Identity {
        /// The slot PID the packet carried.
        slot_pid: Pid,
        /// The `continuity_counter` the stream wrote for the sequence the
        /// read-back would deliver.
        expected: ContinuityCounter,
        /// The `continuity_counter` the packet carried.
        got: ContinuityCounter,
    },
    /// The slot PID had no write in flight for this packet: never written,
    /// or a slot PID nothing wrote. No service sees a packet in this case:
    /// its slot PID is unbound or quarantined (a quarantined selection is no
    /// longer delivered).
    Undelivered,
}

impl ReadBack {
    /// Stable lowercase token for this read-back outcome (#204 label
    /// convention).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Stale { .. } => "stale",
            Self::Overcount { .. } => "overcount",
            Self::Identity { .. } => "identity",
            Self::Undelivered => "undelivered",
        }
    }
}

broadcast_core::impl_spec_display!(ReadBack);

/// One quarantined identity released by [`CiSlotMux::release_expired`] on the
/// timeout fallback (#5110), with why it timed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuarantineTimeoutKey {
    /// Which identity was released.
    pub identity: QuarantineKey,
    /// Why it was released by the timeout rather than by drain.
    pub cause: TimeoutCause,
}

/// Which identity the timeout fallback released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum QuarantineKey {
    /// A slot PID released for its `(source, original pid)`.
    #[non_exhaustive]
    Pid {
        /// The source the PID belonged to.
        source: SourceId,
        /// The source's original PID.
        pid: Pid,
    },
    /// A slot programme number released for its `(source, programme number)`.
    #[non_exhaustive]
    Program {
        /// The source the programme belonged to.
        source: SourceId,
        /// The source's original programme number.
        program_number: ProgramNumber,
    },
}

/// Why a quarantine entry was released by the timeout fallback.
///
/// A timeout is the fallback for a packet that never came back and was never
/// reported lost. Some timeouts are routine; one is a real gap. The cause
/// is on the entry so a host does not have to infer it (#5110).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeoutCause {
    /// A tracked slot PID whose write-sequence watermark did not drain
    /// before the timeout: a packet of the selection that never came back
    /// and was never reported lost. **A gap in the host's loss reporting**
    /// (a module that swallowed a packet, or a host that failed to report a
    /// failed write): worth a WARN.
    NotDrained,
    /// A slot programme number: it carries no data-path sequence stream (its
    /// `ca_pmt` send is synchronous on the control plane), so it is released
    /// on the timeout only. Routine, not a gap.
    ProgramNumber,
}

impl TimeoutCause {
    /// Whether this timeout is a loss-reporting gap worth a warning.
    /// [`NotDrained`](Self::NotDrained) is the only one: a programme number
    /// is routine by design.
    #[must_use]
    pub const fn is_loss_gap(self) -> bool {
        matches!(self, Self::NotDrained)
    }
}

/// What the quarantine released since the previous [`CiSlotMux::release_expired`]
/// poll, split by why (#5110). The pending state behind this report is
/// bounded: the real loss-reporting gaps are listed by identity (one per
/// slot PID), and the routine by-design timeouts (slot programme numbers)
/// are counted, so repeated removals do not grow the state between polls.
///
/// A timeout release is the fallback for a packet that never came back and
/// was never reported lost. A **loss gap** is a tracked slot PID whose
/// write-sequence watermark did not drain before its timeout: that is a gap
/// in the host's loss reporting (a module that swallowed a packet, or a host
/// that failed to report a failed write), worth a WARN. A **routine** timeout
/// is by design: a slot programme number (no data-path sequence). Every
/// slot PID, the synthesised CAT and EMM PIDs included, is tracked by write
/// sequence and read back on a loop-through CI interface (#5115).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuarantineRelease {
    /// Slot PIDs released because their write-sequence watermark drained
    /// (read back or reported lost).
    pub drained: usize,
    /// The tracked slot PIDs released by the timeout fallback without
    /// draining: the real loss-reporting gaps, each named (cause
    /// [`TimeoutCause::NotDrained`]). One entry per slot PID (repeats
    /// coalesce).
    pub loss_gaps: Vec<QuarantineTimeoutKey>,
    /// Slot programme numbers released by the timeout fallback: the routine
    /// by-design count.
    pub routine_program: usize,
}

impl QuarantineRelease {
    /// Whether the timeout fallback released anything since the last poll
    /// (a loss gap or any routine timeout).
    #[must_use]
    pub fn any_timed_out(&self) -> bool {
        !self.loss_gaps.is_empty() || self.routine_program > 0
    }

    /// The total number of identities released since the last poll: drained
    /// slot PIDs plus loss gaps plus routine timeouts.
    #[must_use]
    pub fn total(&self) -> usize {
        self.drained + self.loss_gaps.len() + self.routine_program
    }

    /// The timeout releases that are a real loss-reporting gap (a tracked
    /// slot PID's watermark that did not drain), not routine by-design
    /// timeouts. A host logs a WARN once per entry.
    pub fn loss_gaps(&self) -> impl Iterator<Item = QuarantineTimeoutKey> + '_ {
        self.loss_gaps.iter().copied()
    }
}

/// The outcome of a prepared add or update: what the change will produce
/// once committed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreparedOutcome {
    /// A new holder was added; [`PreparedCaPmt::ca_pmt`] goes to the module.
    Added,
    /// This holder is new on an existing selection but the PMT is unchanged:
    /// the selection is already in the module, so `ca_pmt` is empty and
    /// nothing will be sent; committing only records the holder.
    AlreadyHeld,
    /// The PMT changed; `ca_pmt` is an `update` to send and commit applies it.
    Updated,
    /// A holder was removed but other holders remain: `ca_pmt` is empty and
    /// nothing will be sent; committing only drops the holder.
    StillHeld,
    /// The last holder was removed: `ca_pmt` is the `not_selected` to send.
    Released,
    /// A programme-number change where the old key has other holders: the
    /// old programme stays held, no `not_selected` is produced, and
    /// `ca_pmt` is the `add` for the new number. If the old key has no other
    /// holders this is [`PreparedOutcome::Reprogrammed`] instead: `ca_pmt`
    /// carries the old `not_selected` followed by the new `add` (concatenated
    /// `ca_pmt` APDUs, each with its own header).
    OldStaysHeld,
    /// A programme-number change where the old key is released: `ca_pmt`
    /// carries `not_selected` for the old number followed by `add` for the
    /// new one, applied atomically on commit.
    Reprogrammed,
}

/// The answer to [`CiSlotMux::prepare_add`] and [`CiSlotMux::prepare_update`].
#[derive(Debug)]
#[non_exhaustive]
pub enum AddOutcome {
    /// The first holder of this key: the `ca_pmt` (`add` or `only`) to send.
    Selected {
        /// The `ca_pmt` bytes.
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
    /// This holder is new on an already-selected key whose PMT is unchanged;
    /// no `ca_pmt` is needed, only the holder is recorded on commit.
    AlreadyHeld {
        /// The token to commit (no `ca_pmt` to send).
        prepared: PreparedCaPmt,
    },
    /// The key is already selected and this holder's PMT changed: an `update`
    /// `ca_pmt` to send.
    Updated {
        /// The `ca_pmt` bytes (`update`).
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// The answer to [`CiSlotMux::prepare_remove`].
#[derive(Debug)]
#[non_exhaustive]
pub enum RemoveOutcome {
    /// Other holders remain on the key: no `ca_pmt`; committing only drops
    /// this holder.
    StillHeld {
        /// The token to commit (no `ca_pmt` to send).
        prepared: PreparedCaPmt,
    },
    /// The last holder: the `not_selected` `ca_pmt` to send; commit releases
    /// the slot PIDs and programme number to quarantine.
    Released {
        /// The `ca_pmt` bytes (`update` + `not_selected`).
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// What [`CiSlotMux::prepare_reprogram`] does to the new programme number,
/// stated explicitly rather than inferred from whether a `ca_pmt` is empty
/// (#5110).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TargetChange {
    /// The new key was not selected: a brand-new selection is installed and
    /// its `add`/`only` `ca_pmt` is in the outcome.
    Added,
    /// The new key was already selected and its PMT content changed: an
    /// `update` `ca_pmt` for it is in the outcome, and commit replaces the
    /// target record and rebinds its PIDs.
    Updated,
    /// The new key was already selected with the same PMT content: no
    /// `ca_pmt` for the target is produced, and commit only records the
    /// holder on the existing record.
    Unchanged,
}

/// The answer to [`CiSlotMux::prepare_reprogram`].
#[derive(Debug)]
#[non_exhaustive]
pub enum ChangeOutcome {
    /// The old key had no other holders: `ca_pmt` carries the `not_selected`
    /// for the old programme followed by the `add` for the new one (or, when
    /// the new key is already selected, only the `not_selected`, followed by
    /// an `update` `ca_pmt` if the new PMT's content differs from that
    /// selection's); commit applies them atomically (#5110).
    Reprogrammed {
        /// The `ca_pmt`s to send, old `not_selected` first.
        ca_pmts: Vec<Vec<u8>>,
        /// What happens to the new programme number (explicit, not inferred
        /// from `ca_pmts` being short).
        target: TargetChange,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
    /// The old key is still held by other holders: the old selection stays,
    /// no `not_selected` is produced; `ca_pmt` is the `add` for the new
    /// programme only (or empty when the new key is already selected and its
    /// PMT content is unchanged; an `update` when it differs) (#5110).
    OldStaysHeld {
        /// The `ca_pmt` to send for the new programme (`add`, or an `update`
        /// when the new key was already selected with changed content;
        /// empty only when `target` is [`TargetChange::Unchanged`]).
        ca_pmt: Vec<u8>,
        /// What happens to the new programme number (explicit, not inferred
        /// from `ca_pmt` being empty).
        target: TargetChange,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// The outcome of a committed change: the token is consumed and returns it
/// (for symmetry with [`PreparedOutcome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommitOutcome {
    /// The addition or update was applied.
    Added,
    /// The selection was already held; the holder was recorded.
    AlreadyHeld,
    /// The update was applied.
    Updated,
    /// The holder was dropped; other holders remain.
    StillHeld,
    /// The last holder was dropped; the slot identity is quarantined.
    Released,
    /// The programme-number change was applied (old released and new added,
    /// or old held and new added).
    Reprogrammed,
}

/// Bit position of the slot PID in a [`PacketSeq`]: the top 16 bits, so the
/// stream counter gets the low 48 bits (#5110 finding F6).
const SEQ_COUNTER_BITS: u32 = 48;
/// Mask of the 48-bit stream counter in a [`PacketSeq`].
const SEQ_COUNTER_MASK: u64 = (1u64 << SEQ_COUNTER_BITS) - 1;
/// The largest stream counter a [`PacketSeq`] can carry.
const SEQ_COUNTER_MAX: u64 = SEQ_COUNTER_MASK;

/// Pack `(slot_pid, counter)` into the sequence value: the slot PID in the
/// high bits, the per-slot-PID write counter in the low bits, so a sequence
/// names its stream without a reverse map (keeping the write path
/// allocation-free).
fn pack_seq(slot_pid: Pid, counter: u64) -> u64 {
    (u64::from(slot_pid.value()) << SEQ_COUNTER_BITS) | (counter & SEQ_COUNTER_MASK)
}

/// The `(slot_pid, counter)` a sequence value encodes.
fn unpack_seq(value: u64) -> (Pid, u64) {
    (
        Pid::from_const((value >> SEQ_COUNTER_BITS) as u16),
        value & SEQ_COUNTER_MASK,
    )
}

/// The read-back identity window, in written packets: the
/// `continuity_counter` is 4 bits and wraps every 16 packets of a PID
/// (ISO/IEC 13818-1 §2.4.3.3), so the check compares each returned packet
/// against the counter last written for its sequence and holds the last
/// [`IDENTITY_WINDOW`] written counters by write sequence.
const IDENTITY_WINDOW: usize = 16;

/// Offset of the flags/PID-high byte within the 4-byte TS header
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-2, byte 1).
const TS_HEADER_FLAGS_BYTE: usize = 1;
/// Offset of the PID-low byte within the 4-byte TS header.
const TS_HEADER_PID_LO_BYTE: usize = 2;
/// Offset of the scrambling/AFC/CC byte within the 4-byte TS header
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-2, byte 3).
const TS_HEADER_CC_BYTE: usize = 3;

/// Offset of the first adaptation-field byte (the length byte) in a
/// 188-byte TS packet: immediately after the 4-byte header.
const TS_ADAPTATION_OFFSET: usize = 4;

/// A run of lost write counters, inclusive on both ends.
///
/// Losses arrive as contiguous runs (a failed batched write reports a range
/// with [`CiSlotMux::packets_lost`]), so the per-slot-PID lost counters are
/// kept as disjoint, non-adjacent, sorted runs rather than one entry per
/// packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LostRun {
    start: u64,
    end: u64,
}

/// One written packet remembered for the read-back identity check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RingEntry {
    /// The write sequence the packet belongs to (never `0`).
    counter: u64,
    /// The packet's index within its write sequence: `0` for a one-packet
    /// write, `0..count` for a multi-packet emission (the synthesised CAT set,
    /// #5123).
    index: u8,
    /// How many packets the write sequence has in total.
    count: u8,
    /// The packet's fingerprint: the header and adaptation-field identity
    /// the read-back is compared against (#5123).
    fingerprint: PacketFingerprint,
}

/// The read-back identity of one written TS packet (#5123, #5124): the
/// fields a conforming module returns unchanged, and only those.
///
/// A module returns a packet either unmodified or descrambled (EN 50221
/// §6.2, TS 103 205 §5.2): descrambling rewrites the payload and clears
/// `transport_scrambling_control`. A conformance pass over ISO/IEC 13818-1
/// §2.4.3.4/§2.4.3.5 (#5124) then narrows what else a **conforming** module
/// may alter, because a detector that fires on conforming hardware is worse
/// than no detector (a report a host learns to ignore is still there when
/// the detector is finally right):
///
/// - **kept**: `continuity_counter` (§2.4.3.3, 4 bits: counted in the
///   write-order stream), `payload_unit_start_indicator` (§2.4.3.2 Table
///   2-2), `adaptation_field_control` (Table 2-2), `transport_priority`
///   (Table 2-2: payload priority, packet data), and the `PID` (Table 2-2).
///   None of these is a clock or a segmenter signal: a conforming module
///   returns them unchanged.
/// - **kept, adaptation field**: the presence of a non-empty adaptation
///   field (`adaptation_field_length != 0`, Table 2-6) and the five
///   continuation flags that steer the PMT-CA signalling a CICAM
///   generates: `discontinuity_indicator`, `random_access_indicator`,
///   `elementary_stream_priority_indicator`, `splicing_point_flag`,
///   `transport_private_data_flag`. A module that restamps a clock does
///   not clear a splice or private-data signal it must not remove.
/// - **dropped**: `program_clock_reference_base`/`_extension` (a PCR is
///   the system clock sample; §2.4.3.5 does not forbid a module rewriting
///   it and restamping is ordinary CAM behaviour — the #5124 finding),
///   `original_program_clock_reference_base`/`_extension` (a clock, restamped
///   with the PCR it accompanies), `splice_countdown` (advances on each
///   packet of a splicing PID, so a multi-packet splice changes it),
///   `transport_private_data_*` (an opaque container: a module may carry
///   private bytes), the `adaptation_field_extension_flag` and the
///   extension it announces (a remultiplexing signal: `ltw_offset`,
///   `piecewise_rate`, seamless splice), `OPCR_flag`/`PCR_flag` (restamping
///   sets or clears a clock flag), `adaptation_field_length` (a restamp
///   re-sizes the field), and every stuffing byte (padding, not data —
///   `stuffing_byte` is 0xFF by §2.4.3.5 but a re-pad is not a fault).
///
/// Not recorded: `transport_scrambling_control` (descrambling clears it),
/// `transport_error_indicator` (the receiver's link flag, not the module's
/// to set), and the payload (it changes under descrambling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PacketFingerprint {
    /// `continuity_counter`, 4 bits (header byte 3 low nibble).
    cc: u8,
    /// `pusi` (header byte 1 bit 6), `transport_priority` (header byte 1
    /// bit 5) and `adaptation_field_control` (header byte 3 bits 5-4) —
    /// the three header flags a module cannot change, packed.
    flags: u8,
    /// The packet's 13-bit `PID` (header bytes 1-2, low 13 bits).
    pid: u16,
    /// The kept adaptation-field signal bits: bit 7 `discontinuity_indicator`,
    /// bit 6 `random_access_indicator`, bit 5
    /// `elementary_stream_priority_indicator`, bit 3 `splicing_point_flag`,
    /// bit 1 `transport_private_data_flag` (ISO/IEC 13818-1 Table 2-6/2-7);
    /// `0` when the packet carries no non-empty adaptation field or no
    /// flags byte.
    af_signals: u8,
    /// Whether the packet carries a non-empty adaptation field
    /// (`adaptation_field_length != 0`, Table 2-6).
    has_adaptation: bool,
}

/// Mask of the `PID` high bits in header byte 1 (bits 4-0).
const FP_PID_HI_MASK: u8 = 0x1F;
/// Shift from the 5-bit PID-high field in header byte 1 to bit 8.
const FP_PID_HI_SHIFT: u8 = 8;
/// Header byte 1 bit 6: `payload_unit_start_indicator`.
const FP_PUSI_BIT: u8 = 0x40;
/// Header byte 1 bit 5: `transport_priority`.
const FP_PRIORITY_BIT: u8 = 0x20;
/// Header byte 3 bits 5-4: `adaptation_field_control`.
const FP_AFC_MASK: u8 = 0x30;
/// Shift from the 2-bit `adaptation_field_control` to bit 0.
const FP_AFC_SHIFT: u8 = 4;
/// The `adaptation_field_control` bit (value 1 in the 2-bit field) that says
/// an adaptation field follows the header (ISO/IEC 13818-1 Table 2-5).
const FP_AFC_ADAPTATION_BIT: u8 = 0b10;
/// Header byte 3 low nibble: `continuity_counter`.
const FP_CC_MASK: u8 = 0x0F;
/// Shift from packed flags to the `pusi` bit in [`PacketFingerprint::flags`].
const FP_FLAG_PUSI: u8 = 2;
/// Shift from packed flags to the `priority` bit in `flags`.
const FP_FLAG_PRIORITY: u8 = 1;
/// Adaptation-field flags byte bit 7: `discontinuity_indicator`.
const FP_AF_DISCONTINUITY_BIT: u8 = 0x80;
/// Adaptation-field flags byte bit 6: `random_access_indicator`.
const FP_AF_RANDOM_ACCESS_BIT: u8 = 0x40;
/// Adaptation-field flags byte bit 5: `elementary_stream_priority_indicator`.
const FP_AF_ES_PRIORITY_BIT: u8 = 0x20;
/// Adaptation-field flags byte bit 3: `splicing_point_flag`.
const FP_AF_SPLICING_POINT_BIT: u8 = 0x08;
/// Adaptation-field flags byte bit 1: `transport_private_data_flag`.
const FP_AF_PRIVATE_DATA_BIT: u8 = 0x02;
/// The kept adaptation-field signal bits (ISO/IEC 13818-1 §2.4.3.4 Table
/// 2-6/2-7: the flags a conforming module returns unchanged).
const FP_AF_SIGNALS_MASK: u8 = FP_AF_DISCONTINUITY_BIT
    | FP_AF_RANDOM_ACCESS_BIT
    | FP_AF_ES_PRIORITY_BIT
    | FP_AF_SPLICING_POINT_BIT
    | FP_AF_PRIVATE_DATA_BIT;
/// Offset of the adaptation-field flags byte (immediately after the
/// adaptation_field_length byte) in a 188-byte TS packet.
const TS_ADAPTATION_FLAGS_OFFSET: usize = TS_ADAPTATION_OFFSET + 1;

impl PacketFingerprint {
    /// The fingerprint of one TS packet (written or returned) from its raw
    /// bytes. `None` when the slice is shorter than a packet.
    fn of(packet: &[u8]) -> Option<Self> {
        if packet.len() < TS_PACKET_SIZE {
            return None;
        }
        let b1 = packet[TS_HEADER_FLAGS_BYTE];
        let b2 = packet[TS_HEADER_PID_LO_BYTE];
        let b3 = packet[TS_HEADER_CC_BYTE];
        let pusi = u8::from(b1 & FP_PUSI_BIT != 0);
        let priority = u8::from(b1 & FP_PRIORITY_BIT != 0);
        let afc = (b3 & FP_AFC_MASK) >> FP_AFC_SHIFT;
        let flags = (pusi << FP_FLAG_PUSI) | (priority << FP_FLAG_PRIORITY) | afc;
        let pid = (u16::from(b1 & FP_PID_HI_MASK) << FP_PID_HI_SHIFT) | u16::from(b2);
        let (has_adaptation, af_signals) = adaptation_signals(packet);
        Some(Self {
            cc: b3 & FP_CC_MASK,
            flags,
            pid,
            af_signals,
            has_adaptation,
        })
    }
}

/// The kept adaptation-field part of the fingerprint: whether the packet
/// carries a non-empty adaptation field, and its signal flags clamped to
/// [`FP_AF_SIGNALS_MASK`]. `(false, 0)` when no adaptation field is present
/// (the adaptation-field bit of `adaptation_field_control` is 0, Table 2-5)
/// or the field is empty (`adaptation_field_length == 0`, Table 2-6).
fn adaptation_signals(packet: &[u8]) -> (bool, u8) {
    if packet.len() < TS_PACKET_SIZE
        || (packet[TS_HEADER_CC_BYTE] & FP_AFC_MASK) >> FP_AFC_SHIFT & FP_AFC_ADAPTATION_BIT == 0
    {
        return (false, 0);
    }
    let length = usize::from(packet[TS_ADAPTATION_OFFSET]);
    if length == 0 {
        return (false, 0);
    }
    let body = TS_PACKET_SIZE - TS_ADAPTATION_OFFSET;
    let total = (length + 1).min(body);
    if total <= TS_ADAPTATION_FLAGS_OFFSET - TS_ADAPTATION_OFFSET {
        return (false, 0);
    }
    (
        true,
        packet[TS_ADAPTATION_FLAGS_OFFSET] & FP_AF_SIGNALS_MASK,
    )
}

/// One slot PID's read-back identity window (ISO/IEC 13818-1 §2.4.3.3).
///
/// The expectation is what the stream **wrote**: for each of the last
/// [`IDENTITY_WINDOW`] write sequences `recent` holds the `continuity_counter`
/// the packet of that sequence carried. A read-back is compared with the
/// counter written for the sequence it would deliver -- not with a derived
/// "previous plus one", so the counter rules that keep a conforming stream
/// quiet are honoured by construction:
///
/// - a packet with no payload (`adaptation_field_control` `'10'`) does not
///   increment the counter: it carries whatever it carried, and the next
///   payload packet carries what the writer sent;
/// - a duplicate the **writer** sends ("two, and only two", §2.4.3.3) has
///   both packets carrying the same counter; both are delivered because both
///   match what was written;
/// - the null PID (`0x1FFF`) has no continuity and is not tracked;
/// - a source whose own stream has a `discontinuity_indicator` (or, as a
///   real capture may, an unflagged counter jump) is written as-is and the
///   read-back matches it: the comparison is with the written counter, so a
///   source-side anomaly is not reported as a module fault.
///
/// A module that duplicates one packet and drops another returns a counter
/// that is not the one written for the sequence it would deliver, and is
/// caught by the comparison.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ReadIdentity {
    /// At least one packet has been written through the mux (before it the
    /// identity is unconstrained: a seeded stream whose writes were never
    /// observed).
    started: bool,
}

/// What one read-back's continuity counter was checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdentityVerdict {
    /// The returned packet is a faithful echo of the write at the drain
    /// position (its counter is the written one).
    Faithful,
    /// The returned packet is not a faithful echo: its counter repeats an
    /// earlier one or skips the expected one.
    Misplaced {
        /// The counter the stream wrote for the delivered sequence.
        expected: ContinuityCounter,
        /// The counter the read-back carried.
        got: ContinuityCounter,
    },
}

/// What one read-back on a slot PID's stream was: a write of its current
/// owner, a late packet of a timed-out previous owner, a read-back beyond
/// what the stream issued (#5117), or a packet with no outstanding write at
/// all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadBackKind {
    /// The read-back answered the next undelivered write of the stream.
    Delivered,
    /// The stream's current owner has nothing outstanding and a timed-out
    /// previous owner is owed read-backs: this packet is one of its late
    /// ones (stale credit consumed).
    Stale,
    /// The stream had nothing in flight for this read-back: the module
    /// returned more packets than it was given. Consumed as an anomaly
    /// (advancing nothing, delivered to no service) (#5117).
    Overcount,
    /// The returned packet's continuity counter is not the one written for
    /// the sequence it would deliver (#5122): the returned stream is not a
    /// faithful echo of the written one. Consumed as an anomaly (advancing
    /// nothing, delivered to no service), exactly as `Overcount`.
    Identity {
        /// The continuity counter the written stream expects.
        expected: ContinuityCounter,
        /// The continuity counter the read-back carried.
        got: ContinuityCounter,
    },
    /// The stream was never written: nothing is outstanding and the module
    /// cannot have seen a write to return.
    Undelivered,
}

/// One read-back's verdict for [`SharedDrain::complete_read_back`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadBackVerdict {
    /// A write of the slot PID's current owner: delivered to its services.
    Current,
    /// A late packet of a timed-out owner, with its origin while known:
    /// delivered to no service (#5115).
    Stale(Option<(SourceId, Pid)>),
    /// A read-back beyond what the slot PID issued (#5117): an overcount
    /// anomaly, delivered to no service.
    Overcount,
    /// The returned header is not the continuity counter written for the
    /// sequence it would deliver (#5122): an identity anomaly, delivered to
    /// no service.
    Identity {
        /// The expected counter.
        expected: ContinuityCounter,
        /// The returned counter.
        got: ContinuityCounter,
    },
    /// Nothing outstanding: delivered to no service.
    Undelivered,
}

/// One slot PID's write sequence state (#5106, #5110).
///
/// The stream's counter strictly increases in write order (counter `0` never
/// names a packet) and is 48 bits wide. `delivered` is the highest counter
/// known delivered or lost; read-back is in write order per slot PID, so each
/// read-back advances it by one sequence (or over a lost run it would land
/// on). `lost` holds the reported loss runs still ahead of `delivered`,
/// sorted by `start`, disjoint and non-adjacent: every run starts strictly
/// after `delivered`, so a counter at or below `delivered` is never in
/// `lost`.
///
/// `stale` is the number of read-backs still to be consumed by packets that
/// were issued under a *previous* owner of this slot PID before a quarantine
/// **timeout** released it (see [`StreamState::finish`] and #5110 finding F1).
/// While `stale > 0`, a read-back decrements it instead of advancing
/// `delivered`: a late packet from the timed-out owner must not steal drain
/// credit from the next owner.
///
/// The drain position never advances past `issued` (#5117). A read-back that
/// finds `delivered >= issued` after an outstanding write is the module
/// returning more packets than it was given (TS 103 205 §5.2: a watermarking
/// or transcoding CICAM may insert or duplicate packets). It is consumed as
/// an anomaly report ([`ReadBackKind::Overcount`]) and never as a delivery:
/// it advances nothing and is delivered to no service, so a quarantine the
/// packet would otherwise have released early stays held (it can only time
/// out, the safe direction).
///
/// The overcount anomaly cannot tell a *duplicate* from an *insertion*: a
/// read-back with no write behind it is reported as an overcount either way.
/// A module that duplicates one packet and drops another returns one
/// read-back per write, which counting cannot tell from a conforming return;
/// the returned `continuity_counter` does tell it: `identity` holds the
/// counter written for each of the last [`IDENTITY_WINDOW`] write sequences
/// and [`StreamState::identity_of`] compares each read-back with it
/// (#5122): a repeated counter (a duplicate) or a skipped one (a drop) is
/// [`ReadBackKind::Identity`], delivered to no service and advancing
/// nothing exactly as `Overcount`.
///
/// The read-back path touches only this state: one map lookup, compares on
/// `stale`/`delivered`/`issued`, a peek at the head run
/// (`VecDeque::front`), a compare and an increment -- no per-packet
/// allocation and no walk of the lost runs. The only non-constant step is
/// on a read-back that steps over a lost run: `pop_front` (O(1) on the
/// `VecDeque`) or `settle`'s loop over runs adjacent to the position (O(runs
/// consumed)). Measured release build: read-back 10-27 ns depending on the
/// map sizes, flat in the number of quarantined entries (Q=1: 12 ns, Q=4000:
/// 28 ns) (#5110 rev F-4/F-6).
#[derive(Debug, Clone, Default)]
struct StreamState {
    issued: u64,
    delivered: u64,
    stale: u64,
    /// The `(source, pid)` the slot PID was bound to when the first of the
    /// `stale` read-backs was written, while the slot PID is still bound to
    /// it; `None` once another `(source, pid)` binds the slot PID (#5115).
    stale_origin: Option<(SourceId, Pid)>,
    /// Sorted, disjoint, non-adjacent loss runs ahead of `delivered`. A
    /// `VecDeque` so the head run is dropped in O(1) (`pop_front`) when a
    /// read-back or `settle` steps over it (#5110 rev F-6).
    lost: VecDeque<LostRun>,
    /// The read-back identity expectation, learnt from the packets
    /// **written** on the slot PID (ISO/IEC 13818-1 §2.4.3.3) and compared
    /// with each read-back (#5122). Reset with the stream.
    identity: ReadIdentity,
    /// The last [`IDENTITY_WINDOW`] written packets, in write order (indexed
    /// by written-packet number modulo [`IDENTITY_WINDOW`]): the sequence
    /// counter, the packet's index within its sequence and its fingerprint
    /// (#5123). `written_packets` counts every packet written on this stream.
    recent: [Option<RingEntry>; IDENTITY_WINDOW],
    /// Number of packets written on this stream so far (the write-order
    /// index into `recent`).
    written_packets: u64,
    /// How many packets of the next deliverable write sequence have been
    /// consumed by read-back so far (#5123): a single-packet write consumes
    /// and advances at once; a multi-packet emission (the synthesised CAT
    /// set) is consumed one packet per read-back, in order, and advances the
    /// drain when its last packet matches.
    consumed_packets: u8,
    /// The packet count of the write sequence currently being consumed, once
    /// learnt from the [`IDENTITY_WINDOW`] ring: `0` when unknown (#5124).
    /// It is remembered because the ring ages one packet at a time: a
    /// multi-packet emission whose earlier packets aged out still has a
    /// known count, so its remaining packets keep draining one per read-back
    /// against the right sequence (otherwise a late emission would misalign
    /// onto the next sequence and report a conforming module). Reset with
    /// `consumed_packets` when the sequence drains.
    sequence_count: u8,
}

impl StreamState {
    /// Whether `counter` is recorded lost. Binary search over `lost` (runs
    /// are sorted, disjoint): O(log runs); zero runs is the common case.
    fn is_lost(&self, counter: u64) -> bool {
        let (mut lo, mut hi) = (0usize, self.lost.len());
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let run = self.lost[mid];
            if run.end < counter {
                lo = mid + 1;
            } else if run.start > counter {
                hi = mid;
            } else {
                return true;
            }
        }
        false
    }

    /// Record `start..=end` as lost, merging with any overlapping or adjacent
    /// run. `start <= end`, both strictly after `delivered`.
    ///
    /// The common cases (append at the tail, extend the tail, no merge) are
    /// O(1) amortised with no allocation; a run inserted in the middle is
    /// O(R) (a `VecDeque::insert` shifts one side). Allocation happens only
    /// when the ring buffer grows (its capacity doubles; steady state with
    /// fewer runs than capacity does not allocate) (#5110 rev F-6).
    fn insert_run(&mut self, start: u64, end: u64) {
        debug_assert!(start <= end);
        let len = self.lost.len();
        // Fast path: appends after the last run (or extends it) — the common
        // in-order loss stream.
        if let Some(last) = self.lost.back()
            && start > last.end.saturating_add(1)
        {
            self.lost.push_back(LostRun { start, end });
            return;
        }
        // First run whose end is >= start - 1 touches or overlaps [start, end].
        let mut lo = 0usize;
        while lo < len && self.lost[lo].end.saturating_add(1) < start {
            lo += 1;
        }
        let mut merged = LostRun { start, end };
        // Absorb the touching/overlapping runs [lo, hi).
        let mut hi = lo;
        while hi < len {
            let run = self.lost[hi];
            if run.start > merged.end.saturating_add(1) {
                break;
            }
            merged.start = merged.start.min(run.start);
            merged.end = merged.end.max(run.end);
            hi += 1;
        }
        match hi - lo {
            0 => self.lost.insert(lo, merged),
            1 => self.lost[lo] = merged,
            _ => {
                self.lost[lo] = merged;
                // Remove the absorbed runs (hi - lo - 1 of them) just after lo.
                for _ in 0..(hi - lo - 1) {
                    self.lost.remove(lo + 1);
                }
            }
        }
    }

    /// Record one **written** packet on this stream in write order: the
    /// packet's fingerprint (#5123, #5124: its `continuity_counter`, the
    /// three non-PID header fields, the PID, adaptation-field presence and
    /// the kept adaptation-field signal flags) is stored in `recent` at the
    /// packet's write-order index, so a read-back is compared with what this
    /// stream **wrote**.
    ///
    /// A write sequence is one packet for `write_packet_into`, and may be a
    /// multi-packet emission (the synthesised CAT set, #5123) for
    /// `write_source_cat`: `index` is the packet's position in the emission
    /// and `count` its total length. Every packet of the emission is
    /// recorded and matched in order.
    ///
    /// The header and adaptation-field rules need no special case because
    /// the comparison is with the bytes written, not with a derived one: a
    /// no-payload packet (`adaptation_field_control` `'10'`) carries the
    /// counter and adaptation field it carries, a writer duplicate carries
    /// the same packet twice, a signalled `discontinuity_indicator` (or a
    /// source-side counter jump) is written as-is, and the read-back
    /// matches each of them.
    fn record_write(&mut self, counter: u64, index: u8, count: u8, packet: &[u8]) {
        let Some(fingerprint) = PacketFingerprint::of(packet) else {
            return;
        };
        self.identity.started = true;
        self.recent[(self.written_packets as usize) % IDENTITY_WINDOW] = Some(RingEntry {
            counter,
            index,
            count,
            fingerprint,
        });
        self.written_packets = self.written_packets.saturating_add(1);
    }

    /// What the `recent` ring knows about the packet at `index` within the
    /// write sequence `target`: its `count` and its `fingerprint`. `count`
    /// lives on every ring entry of the sequence, so it is known even when
    /// the packet `index` itself has aged out; `fingerprint` is `None` then.
    /// `None` from this method means the whole sequence has aged out (no
    /// entry with `e.counter == target` survives in the window).
    fn written_packet(&self, target: u64, index: u8) -> Option<(u8, Option<PacketFingerprint>)> {
        let mut count: Option<u8> = None;
        let mut fingerprint: Option<PacketFingerprint> = None;
        for e in self.recent.iter().flatten() {
            if e.counter == target {
                count = count.or(Some(e.count));
                if e.index == index {
                    fingerprint = Some(e.fingerprint);
                }
            }
        }
        count.map(|c| (c, fingerprint))
    }

    /// Check one read-back against the written stream for the sequence
    /// `target` and the packet index `index` within it it would deliver
    /// (#5122, #5123, #5124).
    ///
    /// The returned packet is faithful when its fingerprint equals the one
    /// the stream **wrote** for that packet (the `recent` ring): the
    /// `continuity_counter` (ISO/IEC 13818-1 §2.4.3.3), `pusi`, transport
    /// priority, `adaptation_field_control`, the PID and the kept
    /// adaptation-field signal flags (see [`PacketFingerprint`]). Descrambling
    /// is not a mismatch: the payload and `transport_scrambling_control` are
    /// not in the fingerprint, and neither are the clock, splicing and
    /// extension fields a conforming module may restamp (#5124).
    ///
    /// Any difference is `Misplaced`: a duplicate or a drop in any recorded
    /// field, so the returned stream is not a faithful echo of the written
    /// one. The verdict reports the counter written for that packet and the
    /// counter the read-back carried (the first, cheapest field to compare;
    /// a mismatch in another field alone reports equal counters).
    ///
    /// Unconstrained (`Faithful`): a stream with no observed write
    /// (`started == false`, a seeded stream whose writes were never seen),
    /// and a written packet no longer in the [`IDENTITY_WINDOW`] ring — a
    /// packet that aged out is not evidence of a substitution (#5124).
    fn identity_of(
        &self,
        target: u64,
        index: u8,
        got: Option<PacketFingerprint>,
    ) -> IdentityVerdict {
        if !self.identity.started {
            return IdentityVerdict::Faithful;
        }
        let Some((_, expected)) = self.written_packet(target, index) else {
            return IdentityVerdict::Faithful;
        };
        let (Some(expected), Some(got_fp)) = (expected, got) else {
            return IdentityVerdict::Faithful;
        };
        if got_fp == expected {
            return IdentityVerdict::Faithful;
        }
        IdentityVerdict::Misplaced {
            expected: ContinuityCounter::from_wire_masked(expected.cc),
            got: ContinuityCounter::from_wire_masked(got_fp.cc),
        }
    }

    /// Advance the drain position by one delivered sequence (#5110): the
    /// packet a read-back returned is the next counter after `delivered` that
    /// was not reported lost (read-back is in write order per slot PID, and a
    /// lost packet never comes back). A loss run right at `delivered + 1` is
    /// stepped over in one go -- the head of `lost` is popped with
    /// `pop_front` (O(1) on the `VecDeque`), one compare. No-op when nothing
    /// is outstanding.
    fn deliver_one(&mut self) {
        if self.delivered >= self.issued {
            return;
        }
        let mut next = self.delivered.saturating_add(1);
        if let Some(head) = self.lost.front().copied()
            && head.start <= next
        {
            next = head.end.saturating_add(1);
            self.lost.pop_front();
        }
        self.delivered = next.min(self.issued);
        self.consumed_packets = 0;
        self.sequence_count = 0;
    }

    /// The sequence the next current-owner read-back would deliver (stepping
    /// over a lost run at `delivered + 1`): what the identity check compares
    /// against. `None` when nothing is outstanding.
    fn next_deliverable(&self) -> Option<u64> {
        if self.delivered >= self.issued {
            return None;
        }
        let mut next = self.delivered.saturating_add(1);
        if let Some(head) = self.lost.front().copied()
            && head.start <= next
        {
            next = head.end.saturating_add(1);
        }
        Some(next.min(self.issued))
    }

    /// Take one read-back on this stream (#5110, #5115, #5117, #5122): stale
    /// credit is consumed first (a timed-out owner's late packets were
    /// written before the current owner's and the loop-through returns them
    /// first); then the stream's next undelivered write is checked against
    /// what was written and delivered. A read-back with nothing left to
    /// deliver is an anomaly the drain does not consume:
    ///
    /// - [`ReadBackKind::Overcount`] when the stream has issued writes (the
    ///   module returned more packets than it was given: a duplicate or an
    ///   insertion, TS 103 205 §5.2);
    /// - [`ReadBackKind::Undelivered`] on a slot PID nothing was ever written
    ///   to (the module cannot be returning a write the mux never issued).
    ///
    /// The identity check (`identity_of`) runs on the next undelivered
    /// write: a returned packet whose continuity counter is not the written
    /// one is [`ReadBackKind::Identity`], an anomaly the drain does not
    /// consume (nothing advances, nothing is delivered, exactly as for
    /// `Overcount`, so a quarantine the slot PID carries is not released
    /// early by it).
    fn read_back(&mut self, got: Option<PacketFingerprint>) -> ReadBackKind {
        if self.stale > 0 {
            self.stale -= 1;
            if self.stale == 0 {
                self.stale_origin = None;
            }
            return ReadBackKind::Stale;
        }
        if let Some(target) = self.next_deliverable() {
            // The packet of the sequence this read-back answers: a
            // single-packet write has index 0; a multi-packet emission (the
            // synthesised CAT set, #5123) is consumed one packet per read-back
            // in order. The sequence's packet count comes from the ring: the
            // count of the sequence in progress is remembered in
            // `sequence_count` (ring entries of one sequence age out one by
            // one, so the count must survive them, #5124). When the packet's
            // fingerprint has aged out, its identity is **unknown**, not a
            // mismatch (#5124): the read-back is delivered and consumes its
            // slot in the sequence exactly as a faithful return would, so
            // ageing out can never produce an identity report. When the
            // whole sequence is unknown (no ring entry at all, count 0), it
            // advances in one read-back: absence of evidence is not evidence
            // of a fault.
            let index = self.consumed_packets;
            let known = self.written_packet(target, index);
            if index == 0 || self.sequence_count == 0 {
                self.sequence_count = known.map_or(0, |(count, _)| count);
            }
            let count = if self.sequence_count != 0 {
                self.sequence_count
            } else {
                1
            };
            return match self.identity_of(target, index, got) {
                IdentityVerdict::Faithful => {
                    if index.saturating_add(1) >= count {
                        self.consumed_packets = 0;
                        self.sequence_count = 0;
                        self.deliver_one();
                    } else {
                        self.consumed_packets = index.saturating_add(1);
                    }
                    ReadBackKind::Delivered
                }
                IdentityVerdict::Misplaced { expected, got } => {
                    ReadBackKind::Identity { expected, got }
                }
            };
        }
        if self.issued == 0 {
            return ReadBackKind::Undelivered;
        }
        ReadBackKind::Overcount
    }

    /// Fold the head loss run into `delivered` when it starts right at
    /// `delivered + 1`: contiguous losses drain the stream without a
    /// read-back (the common case is one failed batched write covering every
    /// outstanding packet). O(runs walked, stopping at the first gap).
    fn settle(&mut self) {
        while let Some(head) = self.lost.front().copied()
            && head.start <= self.delivered.saturating_add(1)
        {
            self.lost.pop_front();
            self.delivered = self.delivered.max(head.end);
            self.consumed_packets = 0;
            self.sequence_count = 0;
        }
    }

    /// Whether every counter up to `watermark` is delivered or lost: the
    /// drain position is at or past it, or contiguous lost runs start right
    /// at `delivered + 1` and cover everything up to it. O(runs walked, stops
    /// at the first gap; one run in the common case).
    ///
    /// `stale` does not hold the watermark: a timeout that sets `stale` also
    /// releases the entry this test was stamped for, so no watermark ever
    /// clears `stale`. A watermark is a counter of this same stream (its
    /// `issued` at the release), always a valid 48-bit `u64` counter, so the
    /// comparison is a plain `u64` compare with nothing that can fail to
    /// convert (0.26.0's `u32::try_from` that failed closed is gone).
    fn is_drained_to(&self, watermark: u64) -> bool {
        if watermark == 0 || self.delivered >= watermark {
            return true;
        }
        let mut covered = self.delivered;
        for run in &self.lost {
            if run.start > covered.saturating_add(1) {
                return false;
            }
            covered = covered.max(run.end);
            if covered >= watermark {
                return true;
            }
        }
        false
    }

    /// Recover an exhausted stream: when a slot PID's stream has reached the
    /// 48-bit counter maximum (`SequenceExhausted`) and its quarantine entry
    /// is released, the stream is reset to a fresh one, so the slot PID can
    /// carry packets again after being re-bound. This is the recovery the
    /// [`SlotMuxError::SequenceExhausted`] docs promise (#5110 finding F6).
    /// Cost: impossible in practice (~1340 years at 10 Mbit/s); the host
    /// holding old `PacketSeq` values past an exhaustion reset has them
    /// re-issuing from 1.
    fn reset_if_exhausted(&mut self) {
        if self.issued == SEQ_COUNTER_MAX {
            *self = Self::default();
        }
    }

    /// The number of counters in `lost` (counters reported lost and still
    /// ahead of `delivered`).
    fn lost_count(&self) -> u64 {
        self.lost
            .iter()
            .map(|run| run.end.saturating_sub(run.start).saturating_add(1))
            .fold(0u64, u64::saturating_add)
    }

    /// Retire the stream on a quarantine **timeout** (#5110 finding F1): the
    /// packets still outstanding may still be in the module and may still
    /// come back, so the timeout records `stale`: **the number of read-backs
    /// that may still arrive from the old owner**, i.e. the counters issued
    /// after `delivered` that were *not* reported lost. `delivered` jumps over
    /// lost runs (both in `deliver_one` and in `settle`), so `issued -
    /// delivered` alone would count lost counters as stale credit and the
    /// credit would swallow the next owner's read-backs; the lost counters
    /// above `delivered` are subtracted:
    ///
    /// `stale = issued - delivered - lost_count()`
    ///
    /// (invariant: every run in `lost` lies in `delivered + 1 ..= issued`, so
    /// the subtraction cannot underflow past the genuine outstanding count).
    /// `delivered` then moves to `issued` and the pending loss runs are
    /// dropped (they can never drain anything any more). The next owner's
    /// first `stale` read-backs are consumed by the old owner's late packets;
    /// only after that does a read-back advance the new owner's drain
    /// position.
    ///
    /// The watermark of the timed-out quarantine is satisfied by the timeout
    /// itself (the entry is removed), so no earlier quarantine test ever
    /// consults this stream again from the old owner's side.
    /// Returns the number of read-backs recorded as stale credit by this
    /// timeout: the timed-out owner's packets that may still arrive.
    fn finish(&mut self, origin: (SourceId, Pid)) -> u64 {
        let outstanding = self
            .issued
            .saturating_sub(self.delivered)
            .saturating_sub(self.lost_count());
        self.stale = self.stale.saturating_add(outstanding);
        if outstanding > 0 && self.stale_origin.is_none() {
            self.stale_origin = Some(origin);
        }
        self.delivered = self.issued;
        self.lost.clear();
        outstanding
    }

    /// A `(source, pid)` was bound to the slot PID: stale credit left by a
    /// timed-out owner of another `(source, pid)` stays (its read-backs are
    /// still stale) but loses its origin; the same `(source, pid)` re-taking
    /// its own slot PID keeps it (#5115).
    fn note_bound(&mut self, source: SourceId, pid: Pid) {
        if self
            .stale_origin
            .is_some_and(|origin| origin != (source, pid))
        {
            self.stale_origin = None;
        }
    }
}

/// Per-slot-PID write sequence state (#5106, #5110).
///
/// Sequences are packed `(slot_pid, counter)`: within one slot PID's stream
/// the counter strictly increases in write order (seq `0` never names a
/// packet) and is 48 bits wide (see [`PacketSeq`]).
#[derive(Debug, Default)]
struct SeqStreams {
    streams: BTreeMap<Pid, StreamState>,
}

impl SeqStreams {
    /// Issue the next sequence for `slot_pid` (counter always >= 1).
    ///
    /// Returns `None` when the stream's 48-bit counter is exhausted: the
    /// counter would wrap onto an earlier sequence and make a loss or a
    /// watermark collide with a later packet, so the write is refused
    /// instead (`SequenceExhausted`).
    fn next(&mut self, slot_pid: Pid) -> Option<PacketSeq> {
        let entry = self.streams.entry(slot_pid).or_default();
        if entry.issued == SEQ_COUNTER_MAX {
            return None;
        }
        entry.issued += 1;
        Some(PacketSeq(pack_seq(slot_pid, entry.issued)))
    }

    /// The slot PID whose stream issued sequence `value`.
    fn slot_of(&self, value: u64) -> Pid {
        unpack_seq(value).0
    }

    /// Move `slot_pid`'s stream to a given 48-bit counter position
    /// (`delivered..=issued`) without writing packets: the test seam that
    /// makes [`SlotMuxError::SequenceExhausted`] reachable (the counter
    /// cannot be driven to `2^48 - 1` by writing). Advances the stream's
    /// issue counter monotonically, so a sequence already handed out is
    /// never re-issued. Test builds only (`cfg(any(test, feature =
    /// "test-seams"))`).
    #[cfg(any(test, feature = "test-seams"))]
    fn seed_counter(&mut self, slot_pid: Pid, issued: u64) {
        let issued = issued.min(SEQ_COUNTER_MAX);
        let entry = self.streams.entry(slot_pid).or_default();
        entry.issued = entry.issued.max(issued);
        if issued == SEQ_COUNTER_MAX {
            // The stream is at its counter maximum: no counter is left
            // outstanding to wait for, so the drain position is the maximum
            // too (a stream that reached the maximum by writing had read
            // back everything it wrote; the timeout's `stale` is zero).
            entry.delivered = SEQ_COUNTER_MAX;
            entry.lost.clear();
        }
    }

    /// Move `slot_pid`'s drain position back to `delivered` (at most its
    /// issue counter), undoing the maximum seed's `delivered = max`: the
    /// test seam for the timeout release of an exhausted stream, whose
    /// watermark (the maximum) did not drain so the timeout is the only
    /// release. Test builds only.
    #[cfg(any(test, feature = "test-seams"))]
    fn seed_drain(&mut self, slot_pid: Pid, delivered: u64) {
        let Some(entry) = self.streams.get_mut(&slot_pid) else {
            return;
        };
        entry.delivered = delivered.min(entry.issued);
        entry.settle();
    }

    /// Record one read-back on `slot_pid`: advances the drain position by
    /// exactly one sequence (or past a lost run it lands on, or consumes
    /// stale credit left by a timeout), never marking later in-flight packets
    /// delivered (#5110). Per read-back this is one map lookup and O(1)
    /// updates.
    #[cfg(test)]
    fn delivered(&mut self, slot_pid: Pid) {
        if let Some(stream) = self.streams.get_mut(&slot_pid) {
            stream.deliver_one();
        }
    }

    /// Whether `seq` names a packet of `slot_pid`'s stream this mux issued
    /// that is not already reported lost: `1 <= counter <= issued` and not
    /// inside a stored loss run. A loss of such a counter is accepted
    /// (`Ok(())`), whether the drain position is still behind it (it is
    /// recorded as a pending loss) or already past it (a late report of a
    /// packet the reader already saw; a no-op, safe because it cannot move
    /// `delivered` backwards -- see the proof in the module docs). Anything
    /// else is `StrayLoss`.
    fn is_issued(&self, slot_pid: Pid, seq: PacketSeq) -> bool {
        let counter = unpack_seq(seq.0).1;
        let Some(stream) = self.streams.get(&slot_pid) else {
            return false;
        };
        counter >= SEQ_COUNTER_FIRST && counter <= stream.issued && !stream.is_lost(counter)
    }

    /// Report the run `start..=end` lost on `slot_pid`'s stream. Both counters
    /// must already be validated as issued and not already reported lost by
    /// the caller (`packet_lost`/`packets_lost`).
    fn lose_run(&mut self, slot_pid: Pid, start: u64, end: u64) {
        let Some(stream) = self.streams.get_mut(&slot_pid) else {
            return;
        };
        // Only the part of the run still ahead of the drain position is
        // recorded: a late loss report of a packet already read back is a
        // no-op (it cannot move `delivered` backwards, safe direction).
        let start = start.max(stream.delivered.saturating_add(1));
        if start > end {
            return;
        }
        // Invariant: recorded loss runs lie strictly ahead of the drain
        // position; a counter at or below it is settled and must never be
        // inserted (it would merge with a pending run just ahead of the
        // position and fold the whole run into `delivered`).
        debug_assert!(start > stream.delivered);
        stream.insert_run(start, end);
        stream.settle();
    }

    /// The last issued counter for `slot_pid` (0 when the stream has issued
    /// nothing).
    fn issued_for(&self, slot_pid: Pid) -> u64 {
        self.streams.get(&slot_pid).map_or(0, |s| s.issued)
    }

    /// The drain position of `slot_pid`'s stream (0 when it has issued
    /// nothing). Test accessor for the unit tests below.
    #[cfg(test)]
    fn delivered_for(&self, slot_pid: Pid) -> u64 {
        self.streams.get(&slot_pid).map_or(0, |s| s.delivered)
    }

    /// The first counter in `start..=end` already recorded lost, if any
    /// (for the `StrayLoss` error of a repeated loss report). O(log runs +
    /// runs overlapped).
    fn first_already_lost(&self, slot_pid: Pid, start: u64, end: u64) -> Option<u64> {
        let stream = self.streams.get(&slot_pid)?;
        for run in &stream.lost {
            if run.end < start {
                continue;
            }
            if run.start > end {
                break;
            }
            return Some(run.start.max(start));
        }
        None
    }

    /// Whether every sequence for `slot_pid` up to `watermark` (a counter
    /// value) was delivered or lost. A watermark is stamped from this same
    /// stream's `issued` counter (`<= SEQ_COUNTER_MAX`), so it is always a
    /// valid `u64` counter and cannot fail to convert.
    fn is_drained(&self, slot_pid: Pid, watermark: Watermark) -> bool {
        let Some(stream) = self.streams.get(&slot_pid) else {
            return true;
        };
        stream.is_drained_to(watermark.0)
    }

    /// Retire the stream of a slot PID whose quarantine entry timed out (see
    /// [`StreamState::finish`], #5110 finding F1). Returns the stale credit
    /// the timeout recorded.
    fn finish_stream(&mut self, slot_pid: Pid, origin: (SourceId, Pid)) -> u64 {
        self.streams
            .get_mut(&slot_pid)
            .map_or(0, |stream| stream.finish(origin))
    }

    /// Take the read-back on `slot_pid`'s stream when it has one: the
    /// stream's verdict, with the timed-out owner's origin (while known) on a
    /// stale one (#5115).
    fn complete_read_back(
        &mut self,
        slot_pid: Pid,
        got: Option<PacketFingerprint>,
    ) -> Option<(ReadBackKind, Option<(SourceId, Pid)>)> {
        let stream = self.streams.get_mut(&slot_pid)?;
        let origin = stream.stale_origin;
        Some((stream.read_back(got), origin))
    }

    /// Record one written packet on `slot_pid`'s stream (creating the stream
    /// when needed): its fingerprint for the read-back check (#5122, #5123).
    /// `counter` is the sequence the write was issued, `index` the packet's
    /// position in a multi-packet emission and `count` its total length.
    fn record_write(&mut self, slot_pid: Pid, counter: u64, index: u8, count: u8, packet: &[u8]) {
        self.streams
            .entry(slot_pid)
            .or_default()
            .record_write(counter, index, count, packet);
    }

    /// A `(source, pid)` was bound to `slot_pid` (see
    /// [`StreamState::note_bound`]).
    fn note_bound(&mut self, slot_pid: Pid, source: SourceId, pid: Pid) {
        if let Some(stream) = self.streams.get_mut(&slot_pid) {
            stream.note_bound(source, pid);
        }
    }

    /// Reset an exhausted stream when its slot PID is released from quarantine
    /// (`SequenceExhausted` recovery, #5110 finding F6).
    fn reset_if_exhausted(&mut self, slot_pid: Pid) {
        if let Some(stream) = self.streams.get_mut(&slot_pid) {
            stream.reset_if_exhausted();
        }
    }
}

/// One quarantined slot PID: the `(source, pid)` it came from, the slot PID,
/// the watermark stamped at its release, and the caller-clock deadline after
/// which the timeout releases it regardless.
#[derive(Debug, Clone, Copy)]
struct QuarantineEntry {
    origin: (SourceId, Pid),
    watermark: Watermark,
    deadline: Duration,
}

/// One quarantined slot programme number: the `(source, program_number)` it
/// came from, the slot number, and the caller-clock deadline after which the
/// timeout releases it. A programme number carries no data-path sequence
/// stream, so it is released on the timeout only (its `ca_pmt` send is
/// synchronous on the control plane).
#[derive(Debug, Clone, Copy)]
struct ProgramQuarantineEntry {
    origin: (SourceId, ProgramNumber),
    deadline: Duration,
}

/// The state guarded by the mux's one internal lock: write sequences per slot
/// PID, the quarantine drain, and the CAT continuity counter (#5106).
///
/// Every `&self` data path takes this lock for a map lookup and a few integer
/// comparisons, never across a callback.
#[derive(Debug, Default)]
struct SharedDrain {
    seqs: SeqStreams,
    /// Quarantined slot PIDs, keyed by slot PID.
    pid_quarantine: BTreeMap<Pid, QuarantineEntry>,
    /// Quarantined slot programme numbers, keyed by slot number.
    program_quarantine: BTreeMap<u16, ProgramQuarantineEntry>,
    /// Reverse index of `pid_quarantine` by `(source, pid)`, for the same key
    /// re-taking its quarantined slot PID.
    pid_backref: BTreeMap<(SourceId, Pid), Pid>,
    /// Reverse index of `program_quarantine` by `(source, program_number)`.
    program_backref: BTreeMap<(SourceId, ProgramNumber), u16>,
    /// The slot's `0x0001` continuity counter.
    cat_cc: u8,
    /// Releases not yet reported by [`CiSlotMux::release_expired`] (#5110
    /// finding F2): every sweep records here (the packet and control paths
    /// release quarantine entries too), and only `release_expired` drains it,
    /// so a host that feeds the clock through `observe_clock` still sees the
    /// timeout report.
    ///
    /// The pending report is **bounded** (#5110 rev F-4):
    /// - `pending_drained`: a count (constant size);
    /// - `pending_gaps`: the real loss-reporting gaps (a tracked slot PID
    ///   whose watermark did not drain), one entry per slot PID (a map keyed
    ///   by slot PID, so repeated timeouts of one slot PID coalesce; bounded
    ///   by the 8192-user-PID space);
    /// - `pending_routine_program`: a count of the by-design timeouts (slot
    ///   programme numbers); it carries no per-identity detail in the pending
    ///   state, so a programme number released every removal cannot grow it.
    pending_drained: usize,
    pending_gaps: BTreeMap<Pid, (SourceId, Pid)>,
    pending_routine_program: usize,
}

impl SharedDrain {
    /// Whether a slot PID is quarantined (in use by a released mapping).
    fn is_pid_quarantined(&self, slot_pid: Pid) -> bool {
        self.pid_quarantine.contains_key(&slot_pid)
    }

    /// Release every quarantine entry whose watermark drained or whose timeout
    /// deadline has passed at `now`. Released identities accumulate in the
    /// pending report that only [`CiSlotMux::release_expired`] drains.
    fn take_drained(&mut self, now: Duration) {
        if self.pid_quarantine.is_empty() && self.program_quarantine.is_empty() {
            return;
        }
        // Collect the ready slots first (the predicate reads `self.seqs`
        // while the maps are borrowed mutably below), without allocating
        // when nothing is ready.
        let mut ready_pids: Vec<(Pid, bool)> = Vec::new();
        for (&slot, e) in &self.pid_quarantine {
            let drained = self.seqs.is_drained(slot, e.watermark);
            let timed_out = e.deadline <= now;
            if drained || timed_out {
                ready_pids.push((slot, !drained));
            }
        }
        for (slot, timed_out) in ready_pids {
            if let Some(e) = self.pid_quarantine.remove(&slot) {
                self.pid_backref.remove(&e.origin);
                if timed_out {
                    // The timed-out owner's outstanding packets may still come
                    // back: they become stale credit on the slot PID's stream
                    // (#5115), each such read-back reported stale and
                    // delivered to no current owner.
                    self.seqs.finish_stream(slot, e.origin);
                    // An exhausted stream (SequenceExhausted) is reset
                    // when its quarantine entry is released, whichever way
                    // it is released: on timeout too (#5110 finding F-3).
                    self.seqs.reset_if_exhausted(slot);
                    self.pending_gaps.insert(slot, e.origin);
                } else {
                    self.seqs.reset_if_exhausted(slot);
                    self.pending_drained += 1;
                }
            }
        }
        let mut ready_progs: Vec<u16> = Vec::new();
        for (&slot, e) in &self.program_quarantine {
            if e.deadline <= now {
                ready_progs.push(slot);
            }
        }
        for slot in ready_progs {
            if let Some(e) = self.program_quarantine.remove(&slot) {
                self.program_backref.remove(&e.origin);
                self.pending_routine_program += 1;
            }
        }
    }

    /// The read-back hook (#5110 finding F4, #5115): take the read-back on
    /// `slot_pid`'s stream and release its quarantine entry if the read-back
    /// drained its watermark. Only that one slot PID can newly drain on a
    /// read-back, so this is two `BTreeMap` lookups (the stream and its
    /// quarantine entry: O(log S + log Q) comparisons) plus the O(1) stream
    /// update; it does not walk the other quarantine entries or test timeouts
    /// (that is the control path's job). Measured 10-28 ns per read-back
    /// (release build, Q=0..4000), flat in Q.
    ///
    /// A stale read-back (a late packet of a timed-out owner) delivers
    /// nothing and can never drain a quarantine; it is only reported. An
    /// anomaly read-back beyond the issued position (#5117) likewise never
    /// drains a quarantine: it advanced no sequence, so it cannot complete
    /// the watermark, and it is reported as [`ReadBackVerdict::Overcount`].
    fn complete_read_back(
        &mut self,
        slot_pid: Pid,
        got: Option<PacketFingerprint>,
    ) -> ReadBackVerdict {
        let verdict = match self.seqs.complete_read_back(slot_pid, got) {
            Some((ReadBackKind::Delivered, _)) => ReadBackVerdict::Current,
            Some((ReadBackKind::Stale, origin)) => ReadBackVerdict::Stale(origin),
            Some((ReadBackKind::Overcount, _)) => ReadBackVerdict::Overcount,
            Some((ReadBackKind::Identity { expected, got }, _)) => {
                ReadBackVerdict::Identity { expected, got }
            }
            _ => ReadBackVerdict::Undelivered,
        };
        // A stale read-back (a timed-out owner's late packet), an overcount
        // anomaly (a read-back beyond the issued position) or an identity
        // anomaly (a counter that is not the written one) drains nothing, so
        // none can release the current owner's quarantine. Any other
        // read-back may be the one that completes the watermark.
        if !matches!(
            verdict,
            ReadBackVerdict::Stale(_)
                | ReadBackVerdict::Overcount
                | ReadBackVerdict::Identity { .. }
        ) {
            let drained = match self.pid_quarantine.get(&slot_pid) {
                Some(e) => self.seqs.is_drained(slot_pid, e.watermark),
                None => false,
            };
            if drained && let Some(e) = self.pid_quarantine.remove(&slot_pid) {
                self.pid_backref.remove(&e.origin);
                self.seqs.reset_if_exhausted(slot_pid);
                self.pending_drained += 1;
            }
        }
        verdict
    }

    /// Quarantine a released slot PID.
    fn quarantine_pid(
        &mut self,
        key: (SourceId, Pid),
        slot_pid: Pid,
        watermark: Watermark,
        deadline: Duration,
    ) {
        self.pid_backref.insert(key, slot_pid);
        self.pid_quarantine.insert(
            slot_pid,
            QuarantineEntry {
                origin: key,
                watermark,
                deadline,
            },
        );
    }

    /// Quarantine a released slot programme number.
    fn quarantine_program(
        &mut self,
        key: (SourceId, ProgramNumber),
        slot: u16,
        deadline: Duration,
    ) {
        self.program_backref.insert(key, slot);
        self.program_quarantine.insert(
            slot,
            ProgramQuarantineEntry {
                origin: key,
                deadline,
            },
        );
    }

    /// Take the quarantined slot PID `(source, pid)` would re-take, if any.
    fn reclaim_pid(&mut self, source: SourceId, pid: Pid) -> Option<Pid> {
        let slot = self.pid_backref.remove(&(source, pid))?;
        self.pid_quarantine.remove(&slot)?;
        self.seqs.reset_if_exhausted(slot);
        self.seqs.note_bound(slot, source, pid);
        Some(slot)
    }

    /// Take the quarantined slot programme number `(source, program_number)`
    /// would re-take, if any.
    fn reclaim_program(&mut self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        let slot = self.program_backref.remove(&(source, program_number))?;
        self.program_quarantine.remove(&slot)?;
        Some(slot)
    }

    /// The quarantine watermark of a slot PID, if it is quarantined.
    fn pid_watermark(&self, slot_pid: Pid) -> Option<Watermark> {
        self.pid_quarantine.get(&slot_pid).map(|e| e.watermark)
    }

    /// The last issued sequence for `slot_pid` (the value a removal stamps as
    /// its watermark).
    fn current_watermark(&self, slot_pid: Pid) -> Watermark {
        Watermark(
            self.seqs
                .streams
                .get(&slot_pid)
                .map_or(0, |stream| stream.issued),
        )
    }
}

/// A source's stored CAT entries and whether their EMM PIDs are bound in
/// the slot yet (#5110). `set_cat` on a source with no selection stores the
/// CAT without binding its EMM PIDs; the source's first committed selection
/// binds them, so an unselected tuned source contributes nothing to the
/// slot.
#[derive(Debug, Clone)]
struct SourceEmms {
    entries: Vec<CatCaEntry>,
    /// The EMM PIDs are bound in the slot (the source has been selected, or
    /// its CAT was registered while it had a selection).
    bound: bool,
}

/// Per-source state: whether it is closing, and the atomically-readable
/// "wanted PID" bitmap for the packet hot path.
#[derive(Debug)]
struct SourceState {
    closing: bool,
    wanted: Arc<SourceWanted>,
}

/// The per-source "wanted PID" bitmap behind [`CiSlotMux::source_wants`]: one
/// bit per 13-bit PID value, atomically read on the packet hot path.
#[derive(Debug)]
struct SourceWanted {
    bits: [std::sync::atomic::AtomicU64; WANTED_WORDS],
}

/// 13-bit PID space (ISO/IEC 13818-1 §2.4.3.3) over 64-bit words.
const WANTED_WORDS: usize = (1usize << 13) / 64;
/// Bits per word.
const WANTED_BITS: usize = 64;

impl Default for SourceWanted {
    fn default() -> Self {
        Self {
            bits: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl SourceWanted {
    /// Replace the whole set with `pids`.
    fn reset(&self, pids: &BTreeSet<Pid>) {
        for word in &self.bits {
            word.store(0, std::sync::atomic::Ordering::Release);
        }
        for &pid in pids {
            self.set(pid, true);
        }
    }

    fn set(&self, pid: Pid, on: bool) {
        let v = usize::from(pid.value());
        let word = v / WANTED_BITS;
        let bit = 1u64 << (v % WANTED_BITS);
        let slot = &self.bits[word];
        let old = slot.load(std::sync::atomic::Ordering::Relaxed);
        let new = if on { old | bit } else { old & !bit };
        slot.store(new, std::sync::atomic::Ordering::Release);
    }

    fn wants(&self, pid: Pid) -> bool {
        let v = usize::from(pid.value());
        let word = v / WANTED_BITS;
        let bit = 1u64 << (v % WANTED_BITS);
        self.bits[word].load(std::sync::atomic::Ordering::Acquire) & bit != 0
    }
}

/// The CI-slot multiplexer: services from several sources through one slot.
///
/// Sans-IO: the caller feeds packets into a buffer it owns
/// ([`write_packet_into`](Self::write_packet_into), a source CAT packet
/// through [`write_source_cat`](Self::write_source_cat); the allocating
/// [`write_packet`](Self::write_packet) wraps both), sends the `ca_pmt`s of
/// the `prepare_*` calls to the CAM control plane and commits the returned
/// [`PreparedCaPmt`] token, reports losses (`packet_lost`/`packets_lost`) and
/// feeds the read-back packets to a callback
/// ([`read_back_with`](Self::read_back_with); [`read_back`](Self::read_back)
/// collects them). The data paths and [`release_expired`](Self::release_expired)
/// take `&self` (the CAT continuity counter, the write sequences and the
/// drain state are behind one short-held lock); the control calls take
/// `&mut self`. Neither data path allocates per packet except the one shared
/// `Arc<[u8]>` each read-back delivers. See the module docs.
pub struct CiSlotMux {
    pid_map: SlotPidMap,
    program_map: ProgramNumberMap,
    /// Every source registered by `set_cat` or a select, with its state.
    sources: BTreeMap<SourceId, SourceState>,
    services: BTreeMap<ServiceKey, SelectedService>,
    source_emms: BTreeMap<SourceId, SourceEmms>,
    required_cache: BTreeMap<SourceId, BTreeSet<Pid>>,
    /// The synthesised slot CAT: its current content, version and sections.
    ///
    /// **Why the slot CAT PID (`0x0001`) is never quarantined (#5117).**
    /// Quarantine guards an *ownership change*: a slot PID is withheld until
    /// the previous owner's packets have drained because it may be handed to a
    /// different `(source, PID)`. The slot CAT is the opposite: one
    /// *synthesised* stream per slot, at a fixed well-known PID (`0x0001`,
    /// ISO/IEC 13818-1 §2.4.4.6) that the slot PID allocator never hands out
    /// to a source (`USER_PID_FIRST..=USER_PID_LAST` is `0x0020..=0x1FFE`; a
    /// source's own `0x0001` packet is consumed by `set_cat`/the source-CAT
    /// path and is never mapped). When a source's CAT changes, the slot CAT
    /// content changes - a `version_number` bump on the same stream, not a
    /// release and rebind. So there is no ownership change to guard and no
    /// quarantine entry for `0x0001`.
    ///
    /// Its packets are still tracked by write sequence: `0x0001` has its own
    /// stream (`seqs`) and its sequences keep their own slot PID (`0x0001`,
    /// no other stream shares it). A read-back on `0x0001` is never delivered
    /// to a holder and never counts toward any other slot PID's drain or
    /// stale credit.
    slot_cat_loop: Vec<u8>,
    slot_cat_version: Option<u8>,
    slot_cat_sections: Vec<Vec<u8>>,
    module_caids: BTreeSet<u16>,
    /// The one outstanding prepared transition's generation (#5106): `None`
    /// after a commit or abort.
    prepared: Option<u64>,
    /// Bumped by every prepare and every control call; a superseded token's
    /// generation no longer matches and `commit` refuses it.
    generation: u64,
    /// The caller's quarantine timeout (#5106).
    quarantine_timeout: QuarantineTimeout,
    /// The caller's last observed monotonic clock value; a removal stamps its
    /// quarantine deadlines from this.
    now: Duration,
    /// Data-path state shared with the `&self` paths (#5106).
    shared: Arc<Mutex<SharedDrain>>,
}

/// Lock a [`SharedDrain`], ignoring poisoning (the critical sections are
/// plain map operations that cannot leave it inconsistent).
fn lock_shared(mutex: &Mutex<SharedDrain>) -> MutexGuard<'_, SharedDrain> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl CiSlotMux {
    /// An empty multiplexer with the caller's quarantine timeout (#5106).
    ///
    /// This is the only constructor: the quarantine timeout is the caller's
    /// policy, with no library default. `timeout` is the fallback that
    /// releases a quarantined slot PID whose packets never come back (a
    /// module that swallows a packet); pass [`QuarantineTimeout::never`] to
    /// say explicitly that there is no timeout fallback. It is measured on
    /// the caller's monotonic clock value, supplied to
    /// [`observe_clock`](Self::observe_clock) and
    /// [`release_expired`](Self::release_expired).
    #[must_use]
    pub fn new_with(timeout: QuarantineTimeout) -> Self {
        Self {
            pid_map: SlotPidMap::new(),
            program_map: ProgramNumberMap::default(),
            sources: BTreeMap::new(),
            services: BTreeMap::new(),
            source_emms: BTreeMap::new(),
            required_cache: BTreeMap::new(),
            slot_cat_loop: Vec::new(),
            slot_cat_version: None,
            slot_cat_sections: Vec::new(),
            module_caids: BTreeSet::new(),
            prepared: None,
            generation: 0,
            quarantine_timeout: timeout,
            now: Duration::ZERO,
            shared: Arc::new(Mutex::new(SharedDrain::default())),
        }
    }

    /// Set the quarantine timeout (#5106). Applies to removals committed or
    /// applied after this call. There is no default.
    pub fn set_quarantine_timeout(&mut self, timeout: QuarantineTimeout) {
        self.quarantine_timeout = timeout;
    }

    /// The quarantine timeout currently in effect.
    #[must_use]
    pub fn quarantine_timeout(&self) -> QuarantineTimeout {
        self.quarantine_timeout
    }

    /// The caller's monotonic clock value the mux stamps quarantine deadlines
    /// from.
    pub fn observe_clock(&mut self, now: Duration) {
        self.now = now;
        self.apply_drained_locked(now);
    }

    /// Release every quarantined slot PID whose write-sequence watermark has
    /// drained (read back or reported lost) or whose timeout elapsed at
    /// `now`, and every quarantined slot programme number whose timeout
    /// elapsed (#5106), reporting what was released and why (#5110): a
    /// release by the timeout fallback means a packet never came back and
    /// was never reported lost, which is a gap in the host's loss reporting
    /// (see [`QuarantineRelease`]).
    ///
    /// Takes `&self`: a host polls this on a timer with its own monotonic
    /// clock. Read-back releases a drained entry itself (on the read-back
    /// path, `complete_read_back`); the control calls (`observe_clock`,
    /// `prepare_*`, `commit`, `set_cat`, `remove_source`) sweep the rest.
    /// The write path does not sweep (#5110 rev F-4/F-5): a host that never
    /// calls any control call or this poll keeps its quarantines until it
    /// does.
    ///
    /// The report accumulates releases since the previous call, whatever paths
    /// performed them (so a host that feeds the clock through `observe_clock`
    /// still sees the timeouts on its next poll; #5110 finding F2). Each
    /// timeout carries its [`TimeoutCause`]; [`QuarantineRelease::loss_gaps`]
    /// selects the real loss-reporting gaps.
    #[must_use]
    pub fn release_expired(&self, now: Duration) -> QuarantineRelease {
        let mut shared = lock_shared(&self.shared);
        shared.take_drained(now);
        let gaps: Vec<QuarantineTimeoutKey> = std::mem::take(&mut shared.pending_gaps)
            .into_values()
            .map(|(source, pid)| QuarantineTimeoutKey {
                identity: QuarantineKey::Pid { source, pid },
                cause: TimeoutCause::NotDrained,
            })
            .collect();
        QuarantineRelease {
            drained: std::mem::take(&mut shared.pending_drained),
            loss_gaps: gaps,
            routine_program: std::mem::take(&mut shared.pending_routine_program),
        }
    }

    /// Apply any drained quarantine entries to the bindable maps. The `&mut`
    /// control path; takes `now` (the caller's clock).
    fn apply_drained_locked(&mut self, now: Duration) {
        // Releases accumulate in the shared pending report (drained by
        // `release_expired`), so nothing is discarded here (#5110 finding F2).
        lock_shared(&self.shared).take_drained(now);
    }

    /// Advance the generation, superseding any prepared token.
    fn supersede(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.prepared = None;
    }

    /// Record the prepared token's generation as the one outstanding token and
    /// mint the token for the caller.
    fn mint(&mut self, op: PreparedOp, ca_pmt: Vec<u8>, commit: CommitOutcome) -> PreparedCaPmt {
        let generation = self.generation;
        self.prepared = Some(generation);
        let outcome = op.outcome();
        PreparedCaPmt {
            ca_pmt,
            outcome,
            generation,
            op: Box::new(op),
            commit,
        }
    }
}

impl CiSlotMux {
    /// Bind the slot PID for `(source, pid)`, re-taking its own quarantined
    /// slot PID if it has one, or allocating a fresh non-quarantined one.
    fn bind_pid(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        let reclaim = {
            let mut shared = lock_shared(&self.shared);
            shared.reclaim_pid(source, pid)
        };
        if let Some(slot) = reclaim {
            self.bind_known_pid(source, pid, slot);
            return Ok(slot);
        }
        let shared = Arc::clone(&self.shared);
        let slot = {
            // Hold the lock over allocation so a `&self` sweep cannot race
            // a slot PID into quarantine between choosing and binding it.
            let mut guard = lock_shared(&shared);
            let slot = self
                .pid_map
                .bind_free(source, pid, &|p| guard.is_pid_quarantined(p))?;
            // A slot PID allocated fresh may still owe stale read-backs to
            // an earlier owner's timeout (#5115): the late packets belong to
            // no current owner.
            guard.seqs.note_bound(slot, source, pid);
            slot
        };
        Ok(slot)
    }

    /// Bind `(source, pid)` to a known `slot` (planned or reclaimed) and tell
    /// the slot PID's stream: stale read-back credit left by a timed-out
    /// owner of another `(source, pid)` loses its origin (#5115).
    fn bind_known_pid(&mut self, source: SourceId, pid: Pid, slot: Pid) {
        self.pid_map.bind_known(source, pid, slot);
        lock_shared(&self.shared).seqs.note_bound(slot, source, pid);
    }

    /// Bind `pids` (EMM PIDs) under the `(source, PID)` rule, all-or-nothing:
    /// if one bind fails (`PidSpaceExhausted`), every PID bound so far is
    /// released again and the error returned.
    fn bind_emm_pids(
        &mut self,
        source: SourceId,
        pids: impl IntoIterator<Item = Pid>,
    ) -> Result<(), SlotMuxError> {
        let mut bound = Vec::new();
        for pid in pids {
            match self.bind_pid(source, pid) {
                Ok(_) => bound.push(pid),
                Err(err) => {
                    for pid in bound {
                        self.release_if_unused(source, pid);
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Bind the EMM PIDs of a source whose CAT was stored while it had no
    /// selection (#5110). Its first committed selection calls this, so the
    /// EMM PIDs enter the slot at the same moment the source does.
    ///
    /// The selection itself is already installed when this runs; a binding
    /// failure (`PidSpaceExhausted`) is returned so the caller sees it, and
    /// the CAT stays stored and unbound for the next selection change to
    /// retry.
    fn bind_source_emms_if_pending(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        let Some(emms) = self.source_emms.get(&source) else {
            return Ok(());
        };
        if emms.bound {
            return Ok(());
        }
        let pids: Vec<Pid> = emms.entries.iter().map(|e| e.ca_pid).collect();
        self.bind_emm_pids(source, pids)?;
        if let Some(emms) = self.source_emms.get_mut(&source) {
            emms.bound = true;
        }
        self.rebuild_slot_cat()?;
        Ok(())
    }

    /// Quarantine a released slot PID with the watermark stamped now: every
    /// slot PID carries a write sequence (the synthesised CAT and EMM PIDs
    /// included, #5115), so its quarantine drains when its watermark is
    /// delivered or lost, or on the caller's timeout.
    fn quarantine_pid(&self, key: (SourceId, Pid), slot_pid: Pid) {
        let mut shared = lock_shared(&self.shared);
        let watermark = shared.current_watermark(slot_pid);
        let deadline = self.now.saturating_add(self.quarantine_timeout.duration());
        shared.quarantine_pid(key, slot_pid, watermark, deadline);
    }

    /// Quarantine a released slot programme number with the watermark stamped
    /// now (and the caller's deadline).
    fn quarantine_program(&self, key: (SourceId, ProgramNumber), slot: u16) {
        let mut shared = lock_shared(&self.shared);
        let deadline = self.now.saturating_add(self.quarantine_timeout.duration());
        shared.quarantine_program(key, slot, deadline);
    }

    /// Whether `source` is registered (active or closing).
    fn is_known_source(&self, source: SourceId) -> bool {
        self.sources.contains_key(&source)
    }

    /// Whether `source` is active (known and not closing): writes accepted.
    fn is_active_source(&self, source: SourceId) -> bool {
        self.sources.get(&source).is_some_and(|s| !s.closing)
    }

    /// Whether `source` is closing (marked by `remove_source`).
    fn is_closing_source(&self, source: SourceId) -> bool {
        self.sources.get(&source).is_some_and(|s| s.closing)
    }

    /// Whether `source` has any selection.
    fn source_has_selection(&self, source: SourceId) -> bool {
        self.services.values().any(|s| s.identity.source == source)
    }

    /// Drop a closing source once it has no selection, with its CAT, EMM
    /// PIDs, required set and CAT contribution.
    fn drop_closing_source_if_empty(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        if !self.is_closing_source(source) || self.source_has_selection(source) {
            return Ok(());
        }
        self.drop_source(source)
    }

    /// Drop a source unconditionally: its CAT, EMM PIDs and PIDs it held, its
    /// committed slot CAT entry and its wanted bitmap.
    fn drop_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.sources.remove(&source);
        let old_emms: BTreeSet<Pid> = self
            .source_emms
            .remove(&source)
            .filter(|old| old.bound)
            .map(|old| old.entries.iter().map(|e| e.ca_pid).collect())
            .unwrap_or_default();
        for pid in old_emms {
            self.release_if_unused(source, pid);
        }
        self.required_cache.remove(&source);
        self.rebuild_wanted(source);
        self.rebuild_slot_cat()?;
        Ok(())
    }
}

impl CiSlotMux {
    /// Set the `CA_system_id`s the module supports, e.g. the ones its
    /// `ca_info` advertised (`Driver::cam_caids`). Every `ca_pmt` the mux
    /// builds from now on (selection, update, deselect) keeps only the
    /// programme-level and ES-level `CA_descriptor`s (ISO/IEC 13818-1 §2.6.16)
    /// whose `CA_system_id` is in the set, because a CICAM rejects a `ca_pmt`
    /// carrying a `CA_system_id` it does not support (#1067). An empty set
    /// (`&[]`) means unfiltered, every descriptor is carried.
    ///
    /// The synthesised slot CAT ([`slot_cat_packets`](Self::slot_cat_packets))
    /// is not filtered: it is the sources' union by definition. An
    /// already-sent `ca_pmt` is not re-sent by this call:
    /// [`reselect_ca_pmts`](Self::reselect_ca_pmts) rebuilds the current
    /// selection under a changed set.
    pub fn set_module_caids(&mut self, caids: &[u16]) {
        self.module_caids = caids.iter().copied().collect();
    }

    /// The `CA_system_id`s [`set_module_caids`](Self::set_module_caids) set,
    /// sorted; empty when `ca_pmt` building is unfiltered.
    #[must_use]
    pub fn module_caids(&self) -> Vec<u16> {
        self.module_caids.iter().copied().collect()
    }

    /// Build the `ca_pmt` projection of the mapped slot PMT, CAID-filtered to
    /// [`module_caids`](Self::module_caids) when that set is non-empty.
    fn build_slot_ca_pmt(
        &self,
        view: &PmtSection<'_>,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
    ) -> dvb_ci::builder::CaPmtBuilt {
        if self.module_caids.is_empty() {
            build_ca_pmt(view, list_management, cmd_id)
        } else {
            let allowed: Vec<u16> = self.module_caids.iter().copied().collect();
            build_ca_pmt_for_caids(view, &allowed, list_management, cmd_id)
        }
    }

    /// Register a source's CAT (ISO/IEC 13818-1 §2.4.4.7): its EMM PIDs take
    /// slot PIDs under the `(source, PID)` rule and its `CA_descriptor`s join
    /// the slot's synthesised CAT on PID 0x0001. The CAT PID itself is never
    /// mapped: source CAT packets are replaced by that synthesised CAT
    /// ([`Self::slot_cat_packets`]).
    ///
    /// A source's CAT survives its last service leaving (#5106): the EMM
    /// PIDs stay bound and the synthesised CAT keeps its entries until the
    /// source is dropped, so the next service on that source regains its EMM
    /// PIDs without waiting for a CAT version change. A source with no
    /// selection stores its CAT **without binding its EMM PIDs**: no slot
    /// PID is bound and the synthesised CAT carries no entry for it until the
    /// source's first committed selection binds them (#5110), so a tuned but
    /// unselected source contributes nothing to the slot. A source marked closing
    /// by [`remove_source`](Self::remove_source) is not re-registered by
    /// `set_cat` (the closing drop stands); a CAT that shrinks releases the
    /// dropped EMM PIDs through quarantine.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] on a full PID space;
    /// [`SlotMuxError::Cat`] when the descriptor loop carries a truncated
    /// `CA_descriptor`; [`SlotMuxError::CatSerialize`] when the union does
    /// not fit the section-number space.
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if self.is_closing_source(source) {
            return Ok(());
        }
        let entries = cat.ca_descriptors()?;
        let emms: BTreeSet<Pid> = entries.iter().map(|e| e.ca_pid).collect();
        let previous = self.source_emms.get(&source);
        let was_bound = previous.is_some_and(|old| old.bound);
        let old_emms: BTreeSet<Pid> = previous
            .filter(|old| old.bound)
            .map(|old| old.entries.iter().map(|e| e.ca_pid).collect())
            .unwrap_or_default();
        // A source with no selection and no bound CAT stores its CAT without
        // binding its EMM PIDs: the slot stays clear of every unselected
        // source's EMM PIDs, and the source's first committed selection
        // binds them (#5110).
        let bind_now = was_bound || self.source_has_selection(source);
        if bind_now {
            self.bind_emm_pids(source, emms.difference(&old_emms).copied())?;
        }
        self.sources.entry(source).or_insert_with(|| SourceState {
            closing: false,
            wanted: Arc::new(SourceWanted::default()),
        });
        self.source_emms.insert(
            source,
            SourceEmms {
                entries,
                bound: bind_now,
            },
        );
        if bind_now {
            for pid in old_emms.difference(&emms).copied() {
                self.release_if_unused(source, pid);
            }
        }
        self.rebuild_required();
        self.rebuild_slot_cat()?;
        Ok(())
    }

    /// Mark a source as closing (#5106): it stops taking writes and stops
    /// answering its CAT PID, and the mux drops it (its CAT, EMM PIDs and
    /// committed slot CAT entries) when its last selection leaves. While it
    /// still has a selection it stays registered, so the host can still
    /// deselect its services by the same source id.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownSource`] if `source` is not registered.
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let Some(state) = self.sources.get_mut(&source) else {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        };
        state.closing = true;
        self.drop_closing_source_if_empty(source)
    }

    /// A forced removal for a module pull (#5106): every selection of
    /// `source` is released at once with no CA_PMTs applied, the source and
    /// its CAT are dropped, and the selections' `not_selected` `ca_pmt`s are
    /// returned for the host to send if it will (a module pull sends none).
    /// The source must already be closing by
    /// [`remove_source`](Self::remove_source); otherwise
    /// [`SlotMuxError::NotAClosingSource`].
    ///
    /// Every selection's slot PIDs and programme number go to quarantine as
    /// an ordinary last-holder removal would, so a later re-add does not
    /// collide with the pulled selection's in-flight slot packets.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownSource`] if `source` is not registered;
    /// [`SlotMuxError::NotAClosingSource`] if it is not closing.
    pub fn force_remove_source(&mut self, source: SourceId) -> Result<Vec<Vec<u8>>, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if !self.is_known_source(source) {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        }
        if !self.is_closing_source(source) {
            return Err(SlotMuxError::NotAClosingSource { source_id: source });
        }
        let keys: Vec<ServiceKey> = self
            .services
            .keys()
            .filter(|k| k.source == source)
            .copied()
            .collect();
        // Build every `not_selected` `ca_pmt` first: building can fail
        // (a stored PMT no longer parses), and nothing may be mutated until
        // it has succeeded.
        let mut out = Vec::with_capacity(keys.len());
        for key in &keys {
            let Some(service) = self.services.get(key) else {
                continue;
            };
            out.push(self.not_selected_ca_pmt(service, *key)?);
        }
        for key in keys {
            if let Some(service) = self.services.remove(&key) {
                self.release_selection(key, &service);
            }
        }
        self.rebuild_required();
        self.drop_source(source)?;
        Ok(out)
    }

    /// Build the `not_selected` `ca_pmt` for a service record.
    fn not_selected_ca_pmt(
        &self,
        service: &SelectedService,
        key: ServiceKey,
    ) -> Result<Vec<u8>, SlotMuxError> {
        self.not_selected_from_pmt_raw(key, &service.pmt_raw)
    }

    /// Build the `not_selected` `ca_pmt` for `key` from raw PMT bytes,
    /// mapped through the current slot PID map.
    fn not_selected_from_pmt_raw(
        &self,
        key: ServiceKey,
        pmt_raw: &[u8],
    ) -> Result<Vec<u8>, SlotMuxError> {
        let pmt = PmtSection::parse(pmt_raw).map_err(CaError::PmtParse)?;
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        let mapped = MappedPmt::new(&pmt, key.source, slot_number.value(), &self.pid_map);
        let bytes = self
            .build_slot_ca_pmt(
                &mapped.view(),
                CaPmtListManagement::Update,
                CaPmtCmdId::NotSelected,
            )
            .to_bytes()?;
        Ok(bytes)
    }

    /// The `not_selected` `ca_pmt` a last-holder removal of `key` would
    /// emit, built from the selection's current stored PMT bytes and the
    /// current slot PID map; `None` when `key` is not selected. Mutates
    /// nothing.
    #[must_use]
    pub fn not_selected_ca_pmt_for(&self, key: ServiceKey) -> Option<Vec<u8>> {
        let service = self.services.get(&key)?;
        self.not_selected_ca_pmt(service, key).ok()
    }

    /// Release a selection's slot PIDs and programme number to quarantine.
    fn release_selection(&mut self, key: ServiceKey, service: &SelectedService) {
        self.release_service_pids(
            key.source,
            &service.es_pids,
            &service.ca_pids,
            service.pcr_pid,
        );
        if let Some(slot) = self.program_map.release(key.source, key.program_number) {
            self.quarantine_program((key.source, key.program_number), slot);
        }
    }
}

/// Reference `ca_pmt` mapping for the model test's byte-level invariant
/// (#5110 round 3): the mapping the mux applies to a stored PMT before a
/// `ca_pmt` is built, exposed so a test can rebuild the expected `ca_pmt`
/// bytes from its own copy of the raw PMT and the observable slot PID map.
/// Built only under `#[cfg(any(test, feature = "test-seams"))]`; not
/// public API outside a test or fuzz build.
#[cfg(any(test, feature = "test-seams"))]
#[doc(hidden)]
pub mod test_reference {
    use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
    use dvb_si::tables::pmt::PmtSection;
    use mpeg_ts::pid::Pid;
    use mpeg_ts::pid::well_known::NULL as NULL_PID;

    use crate::slot_mux::{MappedPmt, build_ca_pmt, build_ca_pmt_for_caids, rewrite_ca_loop};

    /// The `ca_pmt` bytes the mux would build for `pmt` (the source's own
    /// PMT parsed, the program number set to `slot_program_number`, every PID
    /// mapped through `lookup`), in the given `list_management` and `cmd_id`,
    /// filtered to `module_caids` when non-empty. Mirrors
    /// `CiSlotMux::build_ca_pmt_with_lookup` + `build_slot_ca_pmt`.
    #[must_use]
    pub fn reference_ca_pmt(
        pmt: &PmtSection<'_>,
        slot_program_number: u16,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
        module_caids: &[u16],
        lookup: &dyn Fn(Pid) -> Option<Pid>,
    ) -> Option<Vec<u8>> {
        let map_pid = |pid: Pid| lookup(pid).unwrap_or(pid);
        let program_ca = rewrite_ca_loop(&pmt.program_info, &map_pid);
        let es_ca: Vec<Vec<u8>> = pmt
            .streams
            .iter()
            .map(|s| rewrite_ca_loop(&s.es_info, &map_pid))
            .collect();
        let streams = pmt
            .streams
            .iter()
            .map(|s| (s.stream_type.to_u8(), map_pid(s.elementary_pid)))
            .collect();
        let reserved_es = pmt
            .streams
            .iter()
            .map(|s| (s.reserved_pid, s.reserved_es_info_length))
            .collect();
        let mapped = MappedPmt {
            program_ca,
            es_ca,
            program_number: slot_program_number,
            version_number: pmt.version_number,
            current_next_indicator: pmt.current_next_indicator,
            section_number: pmt.section_number,
            last_section_number: pmt.last_section_number,
            pcr_pid: if pmt.pcr_pid == NULL_PID {
                NULL_PID
            } else {
                map_pid(pmt.pcr_pid)
            },
            streams,
            bits: pmt.bits,
            reserved_pcr_pid: pmt.reserved_pcr_pid,
            reserved_program_info_length: pmt.reserved_program_info_length,
            reserved_es,
        };
        let view = mapped.view();
        let built = if module_caids.is_empty() {
            build_ca_pmt(&view, list_management, cmd_id)
        } else {
            build_ca_pmt_for_caids(&view, module_caids, list_management, cmd_id)
        };
        built.to_bytes().ok()
    }
}

impl SlotPidMap {
    /// Plan (without binding) the slot PID `(source, pid)` would get, taking
    /// `busy` into account and treating every already-planned `(key, slot)` in
    /// `taken` as bound. Returns the slot PID.
    fn plan_pid(
        &self,
        source: SourceId,
        pid: Pid,
        busy: &dyn Fn(Pid) -> bool,
        taken: &[(Pid, (SourceId, Pid))],
    ) -> Result<Pid, SlotMuxError> {
        if let Some(&slot) = self.forward.get(&(source, pid)) {
            return Ok(slot);
        }
        let is_taken = |p: Pid| self.reverse.contains_key(&p) || taken.iter().any(|(s, _)| *s == p);
        if (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value()) && !is_taken(pid) && !busy(pid) {
            return Ok(pid);
        }
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        let mut cursor = self.next_pid;
        for _ in 0..span {
            let c = cursor;
            cursor = if cursor == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                cursor + 1
            };
            let c = Pid::from_const(c);
            if !is_taken(c) && !busy(c) {
                return Ok(c);
            }
        }
        Err(SlotMuxError::PidSpaceExhausted)
    }
}

impl ProgramNumberMap {
    fn plan_program(
        &self,
        source: SourceId,
        program_number: ProgramNumber,
        busy: &dyn Fn(u16) -> bool,
        taken: &[(u16, (SourceId, ProgramNumber))],
    ) -> Result<u16, SlotMuxError> {
        if let Some(&slot) = self.forward.get(&(source, program_number)) {
            return Ok(slot);
        }
        let is_taken = |n: u16| self.reverse.contains_key(&n) || taken.iter().any(|(s, _)| *s == n);
        let value = program_number.value();
        if (PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&value)
            && !is_taken(value)
            && !busy(value)
        {
            return Ok(value);
        }
        let span = usize::from(PROGRAM_NUMBER_LAST - PROGRAM_NUMBER_FIRST) + 1;
        let mut cursor = if self.next_number < PROGRAM_NUMBER_FIRST {
            PROGRAM_NUMBER_FIRST
        } else {
            self.next_number
        };
        for _ in 0..span {
            let c = cursor;
            cursor = if cursor == PROGRAM_NUMBER_LAST {
                PROGRAM_NUMBER_FIRST
            } else {
                cursor + 1
            };
            if !is_taken(c) && !busy(c) {
                return Ok(c);
            }
        }
        Err(SlotMuxError::ProgramNumberSpaceExhausted)
    }
}

/// Snapshot of the quarantine busy sets, taken under the shared lock so the
/// planning closure does not hold it.
struct QuarantineSnap {
    pids: BTreeSet<Pid>,
    programs: BTreeSet<u16>,
    /// `(source, pid) -> slot_pid` for quarantined slot PIDs still held by
    /// their own key.
    pid_reclaim: BTreeMap<(SourceId, Pid), Pid>,
    /// `(source, program_number) -> slot` for quarantined programme numbers.
    program_reclaim: BTreeMap<(SourceId, ProgramNumber), u16>,
}

impl CiSlotMux {
    fn quarantine_snap(&self) -> QuarantineSnap {
        let shared = lock_shared(&self.shared);
        QuarantineSnap {
            pids: shared.pid_quarantine.keys().copied().collect(),
            programs: shared.program_quarantine.keys().copied().collect(),
            pid_reclaim: shared.pid_backref.clone(),
            program_reclaim: shared.program_backref.clone(),
        }
    }

    /// Extract the owned PMT facts (raw bytes and PIDs) from a PMT section.
    fn pmt_facts(&self, pmt: &PmtSection<'_>) -> Result<PmtFacts, SlotMuxError> {
        pmt_facts(pmt, &self.module_caids)
    }

    /// Plan the slot programme number and slot PIDs for a brand-new selection
    /// of `key`/`pmt` without mutating the maps.
    fn plan_new_selection(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<(u16, Vec<(Pid, Pid)>), SlotMuxError> {
        let snap = self.quarantine_snap();
        let program_number = ProgramNumber::new(pmt.program_number);
        let slot_program = match snap.program_reclaim.get(&(source, program_number)) {
            Some(&slot) => slot,
            None => self.program_map.plan_program(
                source,
                program_number,
                &|n| snap.programs.contains(&n),
                &[],
            )?,
        };
        let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
        let ca_pids = ca_pids_in_pmt(pmt);
        let pids = service_slot_pids(&es_pids, &ca_pids, pmt.pcr_pid);
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::with_capacity(pids.len());
        for orig in pids {
            if let Some(&slot) = snap.pid_reclaim.get(&(source, orig)) {
                taken.push((slot, (source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot = self
                .pid_map
                .plan_pid(source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (source, orig)));
            planned.push((orig, slot));
        }
        Ok((slot_program, planned))
    }

    /// Build the `ca_pmt` for a selection whose mappings are given by a
    /// closure `lookup(source, pid) -> Option<slot_pid>`.
    fn build_ca_pmt_with_lookup(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
        slot_program_number: u16,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
        lookup: &dyn Fn(SourceId, Pid) -> Option<Pid>,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let mapped = MappedPmt::new_with(pmt, source, slot_program_number, lookup);
        let bytes = self
            .build_slot_ca_pmt(&mapped.view(), list_management, cmd_id)
            .to_bytes()?;
        Ok(bytes)
    }

    /// The `list_management` for a selection added now: `only` for the first
    /// selected programme, `add` for every later one.
    fn add_list_management(&self) -> CaPmtListManagement {
        if self.services.is_empty() {
            CaPmtListManagement::Only
        } else {
            CaPmtListManagement::Add
        }
    }

    /// Prepare selecting `holder`'s `(source, pmt.program_number)` selection
    /// (#5106), mutating nothing.
    ///
    /// - A key not yet selected returns [`AddOutcome::Selected`] with an
    ///   `only`/`add` `ca_pmt`; its slot PIDs and programme number are bound
    ///   on commit.
    /// - A key already selected and `holder` not yet on it returns
    ///   [`AddOutcome::AlreadyHeld`] (same PMT, no `ca_pmt`) or
    ///   [`AddOutcome::Updated`] (changed PMT, an `update` `ca_pmt`).
    ///
    /// Send `ca_pmt` then call [`commit`](Self::commit) with the token, or
    /// drop the token to abort with no mux change.
    ///
    /// # Errors
    /// [`SlotMuxError::NoCaDescriptor`]; [`SlotMuxError::PidSpaceExhausted`] /
    /// [`SlotMuxError::ProgramNumberSpaceExhausted`]; [`SlotMuxError::DuplicateHolder`];
    /// [`SlotMuxError::PmtSerialize`]; [`SlotMuxError::Ca`]. None mutates the
    /// mux.
    pub fn prepare_add(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<AddOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        if self.services.contains_key(&key) {
            return self.prepare_add_to_selected(holder, source, pmt, &key);
        }
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = self.pmt_facts(pmt)?;
        let (slot_program, planned) = self.plan_new_selection(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let lm = self.add_list_management();
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_program,
            lm,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            new_program: Some(slot_program),
            new_pids: planned,
            change: ChangeKind::Update,
            content,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Added);
        Ok(AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        })
    }

    /// Prepare adding `holder` to an already-selected key.
    fn prepare_add_to_selected(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
        key: &ServiceKey,
    ) -> Result<AddOutcome, SlotMuxError> {
        let Some(service) = self.services.get(key) else {
            return Err(SlotMuxError::UnknownService { service: *key });
        };
        if service.holders.contains_key(&holder) {
            return Err(SlotMuxError::DuplicateHolder {
                holder,
                service: *key,
            });
        }
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = self.pmt_facts(pmt)?;
        let change = ChangeKind::of(&service.content, &content);
        if change == ChangeKind::Unchanged {
            // The holder joins the record with the same content; the record
            // still takes the latest PMT bytes (a re-encoded section at the
            // same content, e.g. a normalised version) so `reselect_ca_pmts`
            // and `not_selected_ca_pmt` never carry stale bytes (#5110
            // finding F-2 / F7(b)).
            let op = PreparedOp::Add {
                service: *key,
                holder,
                pmt_raw,
                es_pids: service.es_pids.clone(),
                ca_pids: service.ca_pids.clone(),
                pcr_pid: service.pcr_pid,
                new_program: None,
                new_pids: Vec::new(),
                change,
                content,
            };
            let token = self.mint(op, Vec::new(), CommitOutcome::AlreadyHeld);
            return Ok(AddOutcome::AlreadyHeld { prepared: token });
        }
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        // Plan any new PIDs (the update will bind them on commit).
        let planned = self.plan_update_pids(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_number.value(),
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: *key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            new_program: None,
            new_pids: planned,
            change,
            content,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Updated);
        Ok(AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        })
    }

    /// Prepare an `update` for `key`: `holder` may or may not already hold
    /// it; the PMT is treated as changed. Always returns an `update` `ca_pmt`
    /// and a token that replaces the service record and this holder's PMT.
    fn prepare_update_selected(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
        key: &ServiceKey,
    ) -> Result<AddOutcome, SlotMuxError> {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = self.pmt_facts(pmt)?;
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        let planned = self.plan_update_pids(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_number.value(),
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: *key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            new_program: None,
            new_pids: planned,
            change: ChangeKind::Update,
            content,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Updated);
        Ok(AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        })
    }

    /// Plan the slot PIDs needed for an update of a selected key's PMT that
    /// are not yet bound.
    fn plan_update_pids(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<Vec<(Pid, Pid)>, SlotMuxError> {
        self.plan_update_pids_releasing(source, pmt, &BTreeSet::new())
    }

    /// [`plan_update_pids`](Self::plan_update_pids), treating the PIDs in
    /// `releasing` as not bound: they are about to be released by the commit
    /// of a reprogramme that removes the old key, so an update joining the
    /// target must plan a slot for them like a new selection does.
    fn plan_update_pids_releasing(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
        releasing: &BTreeSet<Pid>,
    ) -> Result<Vec<(Pid, Pid)>, SlotMuxError> {
        let snap = self.quarantine_snap();
        let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
        let ca_pids = ca_pids_in_pmt(pmt);
        let pids = service_slot_pids(&es_pids, &ca_pids, pmt.pcr_pid);
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::new();
        for orig in pids {
            if !releasing.contains(&orig) && self.pid_map.lookup(source, orig).is_some() {
                continue;
            }
            if let Some(&slot) = snap.pid_reclaim.get(&(source, orig)) {
                taken.push((slot, (source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot = self
                .pid_map
                .plan_pid(source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (source, orig)));
            planned.push((orig, slot));
        }
        Ok(planned)
    }

    /// Prepare updating `holder`'s (or the sole holder's) selected key with a
    /// changed PMT (#5106), mutating nothing. Returns the `update` `ca_pmt`
    /// and token; commit applies it. Equivalent to [`CiSlotMux::prepare_add`] for a
    /// holder already on the key.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if the key is not selected;
    /// otherwise as [`prepare_add`](Self::prepare_add).
    pub fn prepare_update(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<AddOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if !self.services.contains_key(&key) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        self.prepare_update_selected(holder, source, pmt, &key)
    }

    /// Prepare removing `holder` from `key` (#5106), mutating nothing.
    ///
    /// - Other holders remain: [`RemoveOutcome::StillHeld`] (no `ca_pmt`,
    ///   commit only drops the holder).
    /// - The last holder: [`RemoveOutcome::Released`] with the `not_selected`
    ///   `ca_pmt`; commit releases the slot PIDs and programme number to
    ///   quarantine. A closing source's last selection leaving also drops the
    ///   source.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if `key` is not selected or `holder`
    /// does not hold it; [`SlotMuxError::Ca`] / [`SlotMuxError::PmtSerialize`].
    pub fn prepare_remove(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
    ) -> Result<RemoveOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let Some(service) = self.services.get(&key) else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        if !service.holders.contains_key(&holder) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        let last = service.holders.len() == 1;
        let op = PreparedOp::Remove {
            service: key,
            holder,
            last,
            es_pids: service.es_pids.clone(),
            ca_pids: service.ca_pids.clone(),
            pcr_pid: service.pcr_pid,
        };
        if last {
            let bytes = self.not_selected_ca_pmt(service, key)?;
            let token = self.mint(op, bytes.clone(), CommitOutcome::Released);
            return Ok(RemoveOutcome::Released {
                ca_pmt: bytes,
                prepared: token,
            });
        }
        let token = self.mint(op, Vec::new(), CommitOutcome::StillHeld);
        Ok(RemoveOutcome::StillHeld { prepared: token })
    }
}

/// The owned PMT facts: raw bytes, ES PIDs, CA PIDs, PCR PID.
#[derive(Debug, Clone)]
struct PmtFacts {
    pmt_raw: Vec<u8>,
    es_pids: Vec<Pid>,
    ca_pids: Vec<Pid>,
    pcr_pid: Pid,
    content: PmtContent,
}

fn pmt_facts(pmt: &PmtSection<'_>, module_caids: &BTreeSet<u16>) -> Result<PmtFacts, SlotMuxError> {
    let mut pmt_raw = vec![0u8; pmt.serialized_len()];
    let n = pmt
        .serialize_into(&mut pmt_raw)
        .map_err(|_| SlotMuxError::PmtSerialize)?;
    pmt_raw.truncate(n);
    let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
    let ca_pids = ca_pids_in_pmt(pmt);
    Ok(PmtFacts {
        pmt_raw,
        es_pids,
        ca_pids,
        pcr_pid: pmt.pcr_pid,
        content: PmtContent::of(pmt, module_caids),
    })
}

impl CiSlotMux {
    /// Prepare a programme-number change (#5106): move `holder`'s selection
    /// of `key` to `new_program_number` with the new PMT `pmt`, as one
    /// prepared transition that mutates nothing.
    ///
    /// - If the old key has no other holders, [`ChangeOutcome::Reprogrammed`]
    ///   carries two `ca_pmt`s: the `not_selected` for the old programme and
    ///   the `add` for the new one. Commit applies both atomically; an abort
    ///   leaves the old selection, PIDs and number intact.
    /// - If the old key is still held by another holder, the old programme
    ///   stays held, no `not_selected` is produced, and
    ///   [`ChangeOutcome::OldStaysHeld`] carries only the `add` for the new
    ///   number; commit adds the new selection and leaves the old one shared.
    ///   This is preparable while the old key is shared.
    ///
    /// `new_program_number` must be a valid `ca_pmt` programme number other
    /// than the old one.
    ///
    /// If the new key is already selected for the same source (#5110), the
    /// new key gains `holder` instead of being overwritten: its record (slot
    /// programme number, bound PIDs and other holders) stays, and `holder`
    /// joins it -- with an `update` `ca_pmt` when the new PMT differs from
    /// the target's content, with no `ca_pmt` when it is the same. The old
    /// key still follows the usual rules (`Reprogrammed` with the
    /// `not_selected`, or `OldStaysHeld` when shared). A holder already on
    /// the new key is [`SlotMuxError::DuplicateHolder`].
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if `key` is not selected or `holder`
    /// does not hold it; [`SlotMuxError::DuplicateHolder`] if `holder`
    /// already holds the new key; [`SlotMuxError::NoCaDescriptor`];
    /// [`SlotMuxError::BadProgramNumber`] / [`SlotMuxError::SameProgramNumber`];
    /// a space exhaustion; the serialization error.
    pub fn prepare_reprogram(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
        new_program_number: ProgramNumber,
        pmt: &PmtSection<'_>,
    ) -> Result<ChangeOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if new_program_number.value() == key.program_number.value() {
            return Err(SlotMuxError::SameProgramNumber {
                program_number: new_program_number,
            });
        }
        if !(PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&new_program_number.value()) {
            return Err(SlotMuxError::BadProgramNumber {
                program_number: new_program_number,
            });
        }
        let Some(service) = self.services.get(&key) else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        if !service.holders.contains_key(&holder) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if pmt.program_number != key.program_number.value()
            && pmt.program_number != new_program_number.value()
        {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        let target_key = ServiceKey::new(key.source, new_program_number);
        if self.services.contains_key(&target_key) {
            return self.prepare_reprogram_onto_selected(holder, key, target_key, pmt);
        }
        let old_stays_held = service.holders.len() > 1;
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = self.pmt_facts(pmt)?;
        // Plan the new selection's programme number and PIDs (the new key is
        // (source, new_program_number)); the old key stays bound until commit
        // releases it, so the plan sees the old key's PIDs as bound (a
        // collision will simply allocate fresh ones).
        let new_key = ServiceKey::new(key.source, new_program_number);
        let snap = self.quarantine_snap();
        let slot_program_new = match snap
            .program_reclaim
            .get(&(new_key.source, new_key.program_number))
        {
            Some(&slot) => slot,
            None => self.program_map.plan_program(
                new_key.source,
                new_key.program_number,
                &|n| snap.programs.contains(&n),
                &[],
            )?,
        };
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::new();
        for orig in service_slot_pids(&es_pids, &ca_pids, pcr_pid) {
            if let Some(&slot) = snap.pid_reclaim.get(&(new_key.source, orig)) {
                taken.push((slot, (new_key.source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot =
                self.pid_map
                    .plan_pid(new_key.source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (new_key.source, orig)));
            planned.push((orig, slot));
        }
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == new_key.source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let new_ca = self.build_ca_pmt_with_lookup(
            key.source,
            pmt,
            slot_program_new,
            self.add_list_management(),
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let target = ReprogramTarget::New {
            slot_program: slot_program_new,
            planned_pids: planned,
        };
        if old_stays_held {
            let op = PreparedOp::Reprogram {
                old_service: key,
                holder,
                new_program_number,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                content,
                old_stays_held: true,
                target,
            };
            let token = self.mint(op, new_ca.clone(), CommitOutcome::Reprogrammed);
            return Ok(ChangeOutcome::OldStaysHeld {
                ca_pmt: new_ca,
                target: TargetChange::Added,
                prepared: token,
            });
        }
        let old_ca = self.not_selected_ca_pmt(service, key)?;
        let op = PreparedOp::Reprogram {
            old_service: key,
            holder,
            new_program_number,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
            old_stays_held: false,
            target,
        };
        let token = self.mint(op, new_ca.clone(), CommitOutcome::Reprogrammed);
        Ok(ChangeOutcome::Reprogrammed {
            ca_pmts: vec![old_ca, new_ca],
            target: TargetChange::Added,
            prepared: token,
        })
    }

    /// Prepare a programme-number change onto a key the same source already
    /// has selected (#5110). The new key keeps its record (its slot
    /// programme number, its bound PIDs and its other holders); `holder`
    /// joins it instead of overwriting it:
    ///
    /// - the new key's PMT content is the same: `holder` is added with no
    ///   `ca_pmt` (`adds` empty), its existing record untouched;
    /// - the new key's PMT content changed: an `update` `ca_pmt` naming the
    ///   new ES set, committing the update as [`prepare_update`] would.
    ///
    /// The old key follows the ordinary reprogramme rules: sole holder gives
    /// a `not_selected` ([`ChangeOutcome::Reprogrammed`], the old programme
    /// released to quarantine); shared gives no `not_selected`
    /// ([`ChangeOutcome::OldStaysHeld`], the old key stays held).
    fn prepare_reprogram_onto_selected(
        &mut self,
        holder: HolderId,
        old_key: ServiceKey,
        new_key: ServiceKey,
        pmt: &PmtSection<'_>,
    ) -> Result<ChangeOutcome, SlotMuxError> {
        let Some(old_service) = self.services.get(&old_key) else {
            return Err(SlotMuxError::UnknownService { service: old_key });
        };
        let old_stays_held = old_service.holders.len() > 1;
        let Some(target) = self.services.get(&new_key) else {
            return Err(SlotMuxError::UnknownService { service: new_key });
        };
        if target.holders.contains_key(&holder) {
            return Err(SlotMuxError::DuplicateHolder {
                holder,
                service: new_key,
            });
        }
        let target_content = target.content.clone();
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = self.pmt_facts(pmt)?;
        let target_slot_program = self
            .program_map
            .lookup(new_key.source, new_key.program_number)
            .ok_or(SlotMuxError::UnknownService { service: new_key })?;
        let change = ChangeKind::of(&target_content, &content);
        // When the old key is removed by this reprogramme, the PIDs only it
        // holds are released at commit: a joining update must plan slots for
        // those as it would for a new selection (#5110 rev, model test).
        let mut releasing: BTreeSet<Pid> = BTreeSet::new();
        if !old_stays_held {
            for pid in service_slot_pids(
                &old_service.es_pids,
                &old_service.ca_pids,
                old_service.pcr_pid,
            ) {
                let held_elsewhere = self.services.iter().any(|(k, s)| {
                    k.source == old_key.source
                        && *k != old_key
                        && (s.es_pids.contains(&pid)
                            || s.ca_pids.contains(&pid)
                            || (s.pcr_pid != NULL_PID && s.pcr_pid == pid))
                });
                if !held_elsewhere {
                    releasing.insert(pid);
                }
            }
        }
        let mut new_pids: Vec<(Pid, Pid)> = Vec::new();
        let mut join_ca: Option<Vec<u8>> = None;
        if change.is_update() {
            new_pids = self.plan_update_pids_releasing(new_key.source, pmt, &releasing)?;
            let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
                self.pid_map.lookup(s, p).or_else(|| {
                    if s == new_key.source {
                        new_pids
                            .iter()
                            .find(|(o, _)| *o == p)
                            .map(|(_, slot)| *slot)
                    } else {
                        None
                    }
                })
            };
            join_ca = Some(self.build_ca_pmt_with_lookup(
                new_key.source,
                pmt,
                target_slot_program,
                CaPmtListManagement::Update,
                CaPmtCmdId::OkDescrambling,
                &lookup,
            )?);
        }
        let old_ca = if old_stays_held {
            None
        } else {
            Some(self.not_selected_ca_pmt(old_service, old_key)?)
        };
        let op = PreparedOp::Reprogram {
            old_service: old_key,
            holder,
            new_program_number: new_key.program_number,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
            old_stays_held,
            target: ReprogramTarget::Join {
                change,
                planned_pids: new_pids,
            },
        };
        let mut ca_pmts = Vec::new();
        if let Some(ca) = old_ca {
            ca_pmts.push(ca);
        }
        if let Some(ca) = join_ca {
            ca_pmts.push(ca);
        }
        let target_change = match change {
            ChangeKind::Unchanged => TargetChange::Unchanged,
            ChangeKind::Update => TargetChange::Updated,
        };
        if old_stays_held {
            let ca_pmt = ca_pmts.pop().unwrap_or_default();
            let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Reprogrammed);
            Ok(ChangeOutcome::OldStaysHeld {
                ca_pmt,
                target: target_change,
                prepared: token,
            })
        } else {
            let token = self.mint(
                op,
                ca_pmts.last().cloned().unwrap_or_default(),
                CommitOutcome::Reprogrammed,
            );
            Ok(ChangeOutcome::Reprogrammed {
                ca_pmts,
                target: target_change,
                prepared: token,
            })
        }
    }

    /// Commit a prepared change (#5106): apply its mux mutation.
    ///
    /// Call after the host has sent the `ca_pmt` the prepare returned. A token
    /// whose prepare was superseded by a later prepare or control call is
    /// refused with [`SlotMuxError::StaleToken`] and applies nothing.
    ///
    /// # Errors
    /// [`SlotMuxError::StaleToken`]; [`SlotMuxError::PidSpaceExhausted`]
    /// binding the selected source's stored CAT EMM PIDs (the selection is
    /// installed and the CAT stays stored and unbound for the next selection
    /// change to retry, #5110); an internal [`SlotMuxError::Ca`] /
    /// [`SlotMuxError::CatSerialize`] rebuilding the synthesised CAT (the
    /// selection state is consistent before that happens).
    pub fn commit(&mut self, token: PreparedCaPmt) -> Result<CommitOutcome, SlotMuxError> {
        if self.prepared != Some(token.generation) || token.generation != self.generation {
            return Err(SlotMuxError::StaleToken);
        }
        self.prepared = None;
        match *token.op {
            PreparedOp::Add {
                service: key,
                holder,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                new_program,
                new_pids,
                change,
                content,
            } => {
                self.commit_add(
                    key,
                    holder,
                    PmtFacts {
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                        content,
                    },
                    new_program,
                    new_pids,
                    change,
                )?;
                Ok(token.commit)
            }
            PreparedOp::Remove {
                service: key,
                holder,
                last,
                es_pids,
                ca_pids,
                pcr_pid,
            } => {
                self.commit_remove(key, holder, last, &es_pids, &ca_pids, pcr_pid)?;
                Ok(token.commit)
            }
            PreparedOp::Reprogram {
                old_service,
                holder,
                new_program_number,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                content,
                old_stays_held,
                target,
            } => {
                self.commit_reprogram(
                    old_service,
                    holder,
                    new_program_number,
                    PmtFacts {
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                        content,
                    },
                    old_stays_held,
                    target,
                )?;
                Ok(token.commit)
            }
        }
    }
}

impl CiSlotMux {
    /// Install planned bindings for a brand-new key (programme + PIDs).
    fn install_new_key(
        &mut self,
        source: SourceId,
        program_number: ProgramNumber,
        new_program: u16,
        new_pids: &[(Pid, Pid)],
    ) {
        {
            let mut shared = lock_shared(&self.shared);
            if shared.program_backref.get(&(source, program_number)) == Some(&new_program) {
                shared.reclaim_program(source, program_number);
            }
            for &(orig, slot) in new_pids {
                if shared.pid_backref.get(&(source, orig)) == Some(&slot) {
                    shared.reclaim_pid(source, orig);
                }
            }
        }
        self.program_map
            .bind_known(source, program_number, new_program);
        for &(orig, slot) in new_pids {
            self.bind_known_pid(source, orig, slot);
        }
    }

    fn commit_add(
        &mut self,
        key: ServiceKey,
        holder: HolderId,
        facts: PmtFacts,
        new_program: Option<u16>,
        new_pids: Vec<(Pid, Pid)>,
        change: ChangeKind,
    ) -> Result<(), SlotMuxError> {
        // Make sure the source is registered and active (a selection implies
        // a live source).
        self.sources
            .entry(key.source)
            .or_insert_with(|| SourceState {
                closing: false,
                wanted: Arc::new(SourceWanted::default()),
            });
        if self.services.contains_key(&key) {
            // Already selected: the prepare made the one content comparison
            // (#5110); commit applies its decision through the same join a
            // reprogramme onto the key uses.
            self.join_selected(key, holder, facts, change, &new_pids);
        } else {
            // Brand-new selection: install the planned bindings.
            let Some(slot_program) = new_program else {
                return Err(SlotMuxError::UnknownService { service: key });
            };
            self.install_new_key(key.source, key.program_number, slot_program, &new_pids);
            let mut holders = BTreeMap::new();
            holders.insert(holder, facts.pmt_raw.clone());
            self.services.insert(
                key,
                SelectedService {
                    identity: key,
                    pmt_raw: facts.pmt_raw,
                    es_pids: facts.es_pids,
                    ca_pids: facts.ca_pids,
                    pcr_pid: facts.pcr_pid,
                    holders,
                    content: facts.content,
                },
            );
        }
        self.bind_source_emms_if_pending(key.source)?;
        self.rebuild_required();
        Ok(())
    }

    fn commit_remove(
        &mut self,
        key: ServiceKey,
        holder: HolderId,
        last: bool,
        es_pids: &[Pid],
        ca_pids: &[Pid],
        pcr_pid: Pid,
    ) -> Result<(), SlotMuxError> {
        if let Some(service) = self.services.get_mut(&key) {
            service.holders.remove(&holder);
        }
        if last {
            if let Some(service) = self.services.remove(&key) {
                let _ = (es_pids, ca_pids, pcr_pid);
                self.release_selection(key, &service);
            }
            self.rebuild_required();
            self.drop_closing_source_if_empty(key.source)?;
        }
        Ok(())
    }

    fn commit_reprogram(
        &mut self,
        old_service: ServiceKey,
        holder: HolderId,
        new_program_number: ProgramNumber,
        facts: PmtFacts,
        old_stays_held: bool,
        target: ReprogramTarget,
    ) -> Result<(), SlotMuxError> {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = facts;
        let new_key = ServiceKey::new(old_service.source, new_program_number);
        if !old_stays_held {
            if let Some(service) = self.services.remove(&old_service) {
                self.release_selection(old_service, &service);
            }
        } else if let Some(service) = self.services.get_mut(&old_service) {
            service.holders.remove(&holder);
        }
        self.sources
            .entry(new_key.source)
            .or_insert_with(|| SourceState {
                closing: false,
                wanted: Arc::new(SourceWanted::default()),
            });
        match target {
            ReprogramTarget::New {
                slot_program,
                planned_pids,
            } => {
                self.install_new_key(
                    new_key.source,
                    new_key.program_number,
                    slot_program,
                    &planned_pids,
                );
                let mut holders = BTreeMap::new();
                holders.insert(holder, pmt_raw.clone());
                self.services.insert(
                    new_key,
                    SelectedService {
                        identity: new_key,
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                        holders,
                        content,
                    },
                );
            }
            ReprogramTarget::Join {
                change,
                planned_pids,
            } => {
                self.join_selected(
                    new_key,
                    holder,
                    PmtFacts {
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                        content,
                    },
                    change,
                    &planned_pids,
                );
            }
        }
        self.bind_source_emms_if_pending(new_key.source)?;
        self.rebuild_required();
        Ok(())
    }

    /// Record `holder` on an already-selected `key`. The service always
    /// takes the latest PMT bytes and content key (`pmt_raw`, `content`),
    /// whatever `change` is; `change` ([`ChangeKind`]) governs only the side
    /// effects: an `Update` also replaces the ES/CA/PCR record and binds
    /// `planned_pids` (releasing the dropped slot PIDs to quarantine), an
    /// `Unchanged` leaves the bound record alone. Keeping the stored PMT
    /// equal to the latest one sent is what makes `not_selected_ca_pmt` and
    /// `reselect_ca_pmts` later build from current bytes (#5110 finding
    /// F7). The one implementation both
    /// [`prepare_add`](Self::prepare_add) on a selected key and
    /// [`prepare_reprogram`](Self::prepare_reprogram) joining a selected key
    /// commit through.
    fn join_selected(
        &mut self,
        key: ServiceKey,
        holder: HolderId,
        facts: PmtFacts,
        change: ChangeKind,
        planned_pids: &[(Pid, Pid)],
    ) {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            content,
        } = facts;
        let Some(service) = self.services.get_mut(&key) else {
            return;
        };
        service.holders.insert(holder, pmt_raw.clone());
        service.pmt_raw = pmt_raw;
        service.content = content;
        if !change.is_update() {
            return;
        }
        let old_es = std::mem::replace(&mut service.es_pids, es_pids);
        let old_ca = std::mem::replace(&mut service.ca_pids, ca_pids);
        let old_pcr = std::mem::replace(&mut service.pcr_pid, pcr_pid);
        let source = key.source;
        // A planned PID may be the key's own quarantined slot PID (reclaimed,
        // `plan_update_pids`): take that quarantine entry out before binding
        // it, exactly as `install_new_key` does, or the slot PID would be
        // bound and quarantined at once and its timeout would retire a live
        // stream (#5110 rev, model test).
        {
            let mut shared = lock_shared(&self.shared);
            for &(orig, slot) in planned_pids {
                if shared.pid_backref.get(&(source, orig)) == Some(&slot) {
                    shared.reclaim_pid(source, orig);
                }
            }
        }
        for &(orig, slot) in planned_pids {
            self.bind_known_pid(source, orig, slot);
        }
        self.release_service_pids(source, &old_es, &old_ca, old_pcr);
    }
}

impl CiSlotMux {
    /// The `ca_pmt`s for the current selection, for a CA session reopened
    /// with the module's programme list empty: the first selected service as
    /// `list_management = only` and every later one as `add`, each with
    /// `ok_descrambling` (EN 50221 §8.4.3.4 Table 25), while every PID,
    /// programme-number and quarantine mapping is left exactly as it is. In
    /// `ServiceKey` order; an empty selection gives an empty list.
    ///
    /// # Errors
    /// [`SlotMuxError::Ca`] wrapping [`CaError::PmtParse`] or
    /// [`CaError::Serialize`] if a selected service's stored PMT no longer
    /// builds.
    pub fn reselect_ca_pmts(&self) -> Result<Vec<Vec<u8>>, SlotMuxError> {
        let mut out = Vec::with_capacity(self.services.len());
        for (i, (key, service)) in self.services.iter().enumerate() {
            let list_management = if i == 0 {
                CaPmtListManagement::Only
            } else {
                CaPmtListManagement::Add
            };
            let pmt = PmtSection::parse(&service.pmt_raw).map_err(CaError::PmtParse)?;
            let slot_number = self
                .program_map
                .lookup(key.source, key.program_number)
                .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
            let lookup = |s: SourceId, p: Pid| self.pid_map.lookup(s, p);
            let bytes = self.build_ca_pmt_with_lookup(
                key.source,
                &pmt,
                slot_number.value(),
                list_management,
                CaPmtCmdId::OkDescrambling,
                &lookup,
            )?;
            out.push(bytes);
        }
        Ok(out)
    }

    /// The `ca_pmt` [`reselect_ca_pmts`](Self::reselect_ca_pmts) would build
    /// for `key` in its position (its `list_management`), from the
    /// selection's current stored PMT bytes; `None` when `key` is not
    /// selected. Mutates nothing.
    #[must_use]
    pub fn reselect_ca_pmt_for(&self, key: ServiceKey) -> Option<Vec<u8>> {
        let index = self.services.keys().position(|k| *k == key)?;
        self.reselect_ca_pmts().ok()?.into_iter().nth(index)
    }

    /// The slot's synthesised CAT as whole 188-byte TS packets on PID 0x0001
    /// (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7) as they would be emitted next,
    /// with the next continuity counter on 0x0001. Empty when no source has a
    /// CAT.
    #[must_use]
    pub fn slot_cat_packets(&self) -> Vec<u8> {
        let Some(mut packetiser) = self.cat_packetiser() else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        self.extend_cat(&mut packetiser, &mut bytes);
        bytes
    }

    /// A packetiser on 0x0001 carrying the current continuity counter, or
    /// `None` when no source has a CAT.
    fn cat_packetiser(&self) -> Option<SectionPacketiser> {
        if self.slot_cat_sections.is_empty() {
            return None;
        }
        let cc = lock_shared(&self.shared).cat_cc;
        Some(SectionPacketiser::with_continuity(
            CAT_PID,
            ContinuityCounter::from_wire_masked(cc),
        ))
    }

    /// Append the whole slot CAT set (every section, back to back) to `out`.
    fn extend_cat(&self, packetiser: &mut SectionPacketiser, out: &mut Vec<u8>) {
        let sections: Vec<&[u8]> = self.slot_cat_sections.iter().map(Vec::as_slice).collect();
        let mut packets = Vec::new();
        packetiser.packetise_into(&sections, &mut packets);
        for packet in &packets {
            out.extend_from_slice(packet);
        }
    }

    /// Packetise the current slot CAT set into `out` and advance the 0x0001
    /// continuity counter past the emitted packets, under one lock so
    /// concurrent writers never emit the same counter twice. `false` (and
    /// `out` untouched) when no source has a CAT.
    fn emit_slot_cat_into(&self, out: &mut Vec<u8>) -> bool {
        if self.slot_cat_sections.is_empty() {
            return false;
        }
        let mut shared = lock_shared(&self.shared);
        let mut packetiser = SectionPacketiser::with_continuity(
            CAT_PID,
            ContinuityCounter::from_wire_masked(shared.cat_cc),
        );
        self.extend_cat(&mut packetiser, out);
        shared.cat_cc = packetiser.continuity_counter().value();
        true
    }

    /// Release `(source, pid)` when nothing in the slot still holds it: no
    /// selected service of the source lists it (ES, ECM or dedicated PCR) and
    /// it is not one of the source's EMM PIDs. The released slot PID is
    /// quarantined with the current watermark (#5106).
    fn release_if_unused(&mut self, source: SourceId, pid: Pid) {
        let held_elsewhere = self.services.values().any(|s| {
            s.identity.source == source
                && (s.es_pids.contains(&pid)
                    || s.ca_pids.contains(&pid)
                    || (s.pcr_pid != NULL_PID && s.pcr_pid == pid))
        }) || self.is_emm(source, pid);
        if !held_elsewhere && let Some(slot) = self.pid_map.release(source, pid) {
            self.quarantine_pid((source, pid), slot);
        }
    }

    fn is_emm(&self, source: SourceId, pid: Pid) -> bool {
        self.source_emms
            .get(&source)
            .is_some_and(|emms| emms.bound && emms.entries.iter().any(|e| e.ca_pid == pid))
    }

    /// Whether `(source, pid)` is the CAM's own input rather than a service's
    /// PID: the synthesised CAT (`0x0001`, emitted in place of a source CAT
    /// packet) or one of the source's EMM PIDs. Such a packet is written to
    /// the slot with its write sequence like any other (#5115) and is read
    /// back on a loop-through interface, where it advances the slot PID's
    /// drain position, but it is never delivered to a service.
    fn is_cam_input(&self, source: SourceId, pid: Pid) -> bool {
        pid == CAT_PID || self.is_emm(source, pid)
    }

    /// Release every PID a service being removed or updated held a reference
    /// to, after its record was taken out of `services`.
    fn release_service_pids(
        &mut self,
        source: SourceId,
        es_pids: &[Pid],
        ca_pids: &[Pid],
        pcr_pid: Pid,
    ) {
        for pid in service_slot_pids(es_pids, ca_pids, pcr_pid) {
            self.release_if_unused(source, pid);
        }
    }

    /// Recompute the per-source `required_pids` cache and the wanted-PID
    /// bitmaps after a control change.
    fn rebuild_required(&mut self) {
        let sources: Vec<SourceId> = self.sources.keys().copied().collect();
        for source in sources {
            let pids = self.compute_required(source);
            if pids.is_empty() {
                self.required_cache.remove(&source);
            } else {
                self.required_cache.insert(source, pids.clone());
            }
            self.rebuild_wanted(source);
        }
        self.required_cache
            .retain(|s, _| self.sources.contains_key(s));
    }

    /// Rebuild `source`'s wanted bitmap from its `required_pids`.
    fn rebuild_wanted(&mut self, source: SourceId) {
        let pids = self.compute_required(source);
        if let Some(state) = self.sources.get(&source) {
            state.wanted.reset(&pids);
        }
    }

    /// `ES ∪ ECM ∪ dedicated PCR ∪ EMM ∪ CAT` for one source (CAT only for an
    /// active source that has something to carry).
    fn compute_required(&self, source: SourceId) -> BTreeSet<Pid> {
        let mut pids = BTreeSet::new();
        for service in self
            .services
            .values()
            .filter(|s| s.identity.source == source)
        {
            pids.extend(service.es_pids.iter().copied());
            pids.extend(service.ca_pids.iter().copied());
            if service.pcr_pid != NULL_PID {
                pids.insert(service.pcr_pid);
            }
        }
        if let Some(emms) = self.source_emms.get(&source)
            && emms.bound
        {
            pids.extend(emms.entries.iter().map(|e| e.ca_pid));
        }
        if self.is_known_source(source) {
            pids.insert(CAT_PID);
        }
        pids
    }

    /// Whether a source's CAT packets are answered with the slot's
    /// synthesised CAT: an active source with a registered CAT.
    fn slot_cat_required(&self, source: SourceId) -> bool {
        self.is_active_source(source)
            && self.source_emms.get(&source).is_some_and(|emms| emms.bound)
    }

    /// Rebuild the slot's synthesised CAT section when its content changed;
    /// its `version_number` increments on each change.
    fn rebuild_slot_cat(&mut self) -> Result<(), SlotMuxError> {
        let mut seen: BTreeSet<(u16, Pid)> = BTreeSet::new();
        let mut loop_bytes: Vec<u8> = Vec::new();
        for (source, emms) in &self.source_emms {
            if !emms.bound {
                continue;
            }
            for entry in &emms.entries {
                let Some(slot_pid) = self.pid_map.lookup(*source, entry.ca_pid) else {
                    continue;
                };
                if !seen.insert((entry.ca_system_id, slot_pid)) {
                    continue;
                }
                let ca = CaDescriptor::new(entry.ca_system_id, slot_pid, &entry.private_data);
                loop_bytes
                    .extend_from_slice(&ca.try_to_bytes().map_err(SlotMuxError::CatSerialize)?);
            }
        }
        if loop_bytes == self.slot_cat_loop {
            return Ok(());
        }
        let next_version = match self.slot_cat_version {
            None => CAT_VERSION_FIRST,
            Some(v) => (v + 1) & CAT_VERSION_MASK,
        };
        let sections = build_cat_sections(&loop_bytes, next_version)?;
        self.slot_cat_loop = loop_bytes;
        self.slot_cat_version = Some(next_version);
        self.slot_cat_sections = sections;
        Ok(())
    }

    /// The PIDs a source needs on the slot: its selected services' ES PIDs,
    /// ECM PIDs (programme and ES level combined) and dedicated PCR PIDs
    /// (ISO/IEC 13818-1 §2.4.4.9, excluding `0x1FFF`), its EMM PIDs from its
    /// CAT (ISO/IEC 13818-1 §2.4.4.7) and its CAT PID (`0x0001`), sorted.
    /// Empty for an unknown source.
    #[must_use]
    pub fn required_pids(&self, source: SourceId) -> Vec<Pid> {
        self.required_cache
            .get(&source)
            .map(|pids| pids.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The cheap packet-hot-path query: does `source` want `pid` in the slot
    /// (#5106)? `true` when `pid` is in the source's [`required_pids`](Self::required_pids)
    /// (its selected services' ES/ECM/dedicated PCR PIDs, its EMM PIDs, its
    /// own CAT PID). Lock-free: reads the per-source atomically swapped
    /// bitmap, so a host can filter source packets before
    /// [`write_packet_into`](Self::write_packet_into) without copying the
    /// required-PID set. `false` for an unknown source.
    #[must_use]
    pub fn source_wants(&self, source: SourceId, pid: Pid) -> bool {
        self.sources
            .get(&source)
            .is_some_and(|state| state.wanted.wants(pid))
    }

    /// The slot PID for `(source, pid)`, if bound.
    #[must_use]
    pub fn slot_pid(&self, source: SourceId, pid: Pid) -> Option<Pid> {
        self.pid_map.lookup(source, pid)
    }

    /// The `(source, original pid)` a slot PID was taken from.
    #[must_use]
    pub fn inverse_pid(&self, slot_pid: Pid) -> Option<(SourceId, Pid)> {
        self.pid_map.inverse(slot_pid)
    }

    /// Whether a slot PID is in quarantine (released, waiting for its packets
    /// to drain or its timeout).
    #[must_use]
    pub fn is_pid_quarantined(&self, slot_pid: Pid) -> bool {
        lock_shared(&self.shared).is_pid_quarantined(slot_pid)
    }

    /// The quarantine watermark of a released slot PID, if it is quarantined:
    /// every sequence issued under that slot PID up to this value must be
    /// read back or reported lost before the entry is released. `None` if
    /// not quarantined.
    #[must_use]
    pub fn pid_watermark(&self, slot_pid: Pid) -> Option<Watermark> {
        lock_shared(&self.shared).pid_watermark(slot_pid)
    }

    /// Whether a slot programme number is in quarantine.
    #[must_use]
    pub fn is_program_quarantined(&self, slot_program_number: u16) -> bool {
        lock_shared(&self.shared)
            .program_quarantine
            .contains_key(&slot_program_number)
    }

    /// The `ca_pmt` programme number a selected service is sent under.
    #[must_use]
    pub fn slot_program_number(&self, key: ServiceKey) -> Option<ProgramNumber> {
        self.program_map
            .lookup(key.source, key.program_number)
            .map(ProgramNumber::new)
    }

    /// The selected service a slot programme number names: the reverse of
    /// [`slot_program_number`](Self::slot_program_number), for a
    /// `ca_pmt_reply` (EN 50221 §8.4.3.5). `None` for a number no selected
    /// service holds, including one quarantined after a deselect.
    #[must_use]
    pub fn service_for_slot_program(&self, slot_program_number: u16) -> Option<ServiceKey> {
        let (source, program_number) = self.program_map.key_for_slot(slot_program_number)?;
        let key = ServiceKey::new(source, program_number);
        self.services.contains_key(&key).then_some(key)
    }

    /// The selected services, in `ServiceKey` order.
    pub fn services(&self) -> impl Iterator<Item = ServiceKey> + '_ {
        self.services.keys().copied()
    }

    /// Seed an existing slot PID's write sequence stream to the 48-bit
    /// counter `issued` (the counter only moves forward, so a sequence
    /// already handed out is never re-issued). The test seam that makes
    /// [`SlotMuxError::SequenceExhausted`] reachable: at `2^48 - 1` the next
    /// write on the stream is refused with `SequenceExhausted`, and a
    /// quarantine release resets the stream to a fresh one. At the maximum
    /// the drain position is the maximum too (a stream that got there by
    /// writing had read everything back), so a quarantine entry is released
    /// by its timeout. Built only under `#[cfg(any(test, feature =
    /// "test-seams"))]`.
    #[cfg(any(test, feature = "test-seams"))]
    #[doc(hidden)]
    pub fn seed_stream_counter(&mut self, slot_pid: Pid, issued: u64) {
        lock_shared(&self.shared)
            .seqs
            .seed_counter(slot_pid, issued);
    }

    /// The model's probe: the highest counter `slot_pid`'s stream has
    /// issued (`0` when it has no stream). Exposed under
    /// `#[cfg(any(test, feature = "test-seams"))]` so the model can assert
    /// its accounting against the mux's actual stream state after every
    /// step (a stream the model believes exhausted is at the maximum, a
    /// fresh one is at its first counter).
    #[cfg(any(test, feature = "test-seams"))]
    #[doc(hidden)]
    #[must_use]
    pub fn stream_issued(&self, slot_pid: Pid) -> u64 {
        lock_shared(&self.shared).seqs.issued_for(slot_pid)
    }

    /// Put the drain position of an exhausted `slot_pid` stream short of its
    /// issue counter (`delivered`, at most `issued`), as it is when the
    /// stream reached the maximum with its last packet still outstanding: a
    /// quarantine entry at the stream's watermark (the maximum) cannot drain
    /// then (the counters `delivered+1..=max` were never reported lost), so
    /// the timeout is the release and the F-3 reset path. Built only under
    /// `#[cfg(any(test, feature = "test-seams"))]`.
    #[cfg(any(test, feature = "test-seams"))]
    #[doc(hidden)]
    pub fn seed_stream_delivered(&mut self, slot_pid: Pid, delivered: u64) {
        lock_shared(&self.shared)
            .seqs
            .seed_drain(slot_pid, delivered);
    }

    /// The holders currently holding `key`, in `HolderId` order.
    pub fn holders(&self, key: ServiceKey) -> Vec<HolderId> {
        self.services
            .get(&key)
            .map(|s| s.holders.keys().copied().collect())
            .unwrap_or_default()
    }
}

impl CiSlotMux {
    /// Issue the next sequence for `slot_pid` under the shared lock: the
    /// write path does **not** sweep the quarantine (that walk is O(Q) per
    /// packet when anything is quarantined, measured in µs at Q=4000; #5110
    /// rev F-5). Drains from read-back are released by `complete_read_back`
    /// on the read-back path itself, and timeout releases by the caller's
    /// `observe_clock` / `release_expired` poll (or a control call). The
    /// write path is one map lookup and an increment.
    fn issue_seq(&self, slot_pid: Pid) -> Option<PacketSeq> {
        lock_shared(&self.shared).seqs.next(slot_pid)
    }

    /// Record the identity of every packet written under the write sequence
    /// `seq` on `slot_pid`: `written` is the bytes actually handed to the
    /// module, one or more 188-byte TS packets. A single-packet write
    /// records one fingerprint; a multi-packet emission (the synthesised CAT
    /// set, which is one write sequence spanning several 0x0001 packets)
    /// records a fingerprint for **each** packet, indexed in write order
    /// within that sequence, so a conforming module that returns the whole
    /// emission is matched packet by packet in order (#5123) rather than
    /// against its last packet alone. A slot PID other than the null PID
    /// (which has no CC continuity) only.
    fn record_write_identity(&self, slot_pid: Pid, seq: PacketSeq, written: &[u8]) {
        if slot_pid == NULL_PID {
            return;
        }
        let packets = written.len() / TS_PACKET_SIZE;
        let count = u8::try_from(packets).unwrap_or(u8::MAX);
        let mut shared = lock_shared(&self.shared);
        for (index, packet) in written.chunks_exact(TS_PACKET_SIZE).enumerate() {
            let index = u8::try_from(index).unwrap_or(u8::MAX);
            shared
                .seqs
                .record_write(slot_pid, seq.counter(), index, count, packet);
        }
    }

    /// Write one packet from `source` for the CAM without allocating: the
    /// source's PID must be in its [`required_pids`](Self::required_pids),
    /// else the packet is filtered out (`WriteOutcome::Filtered`, `out`
    /// untouched, `Ok(None)`); otherwise `out` receives the whole 188-byte
    /// packet with its header PID rewritten to the slot PID (ISO/IEC 13818-1
    /// §2.4.3.2 Table 2-2; §2.4.3.3) and the result is `Ok(Some(seq))`: the
    /// monotonic write sequence in that slot PID's stream (#5106). Every
    /// forwarded PID carries a sequence, an EMM PID included: a loop-through
    /// CI interface returns every packet written, so EMM (and CAT, through
    /// [`write_source_cat`](Self::write_source_cat)) packets are read back
    /// like ES packets (#5115).
    ///
    /// The host writes the packet to the slot itself (exactly once, see the
    /// module docs) and reports **only losses** with
    /// [`packet_lost`](Self::packet_lost) / [`packets_lost`](Self::packets_lost);
    /// deliveries are inferred from [`read_back_with`](Self::read_back_with).
    ///
    /// A source marked closing by [`remove_source`](Self::remove_source)
    /// refuses packets with [`SlotMuxError::StrayPacket`]. A source CAT packet
    /// (PID 0x0001) is filtered here: use [`write_source_cat`](Self::write_source_cat).
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::StrayPacket`],
    /// [`SlotMuxError::UnboundPid`].
    pub fn write_packet_into(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut [u8; TS_PACKET_SIZE],
    ) -> Result<Option<PacketSeq>, SlotMuxError> {
        let (outcome, seq) = self.write_packet_into_outcome(source, packet, out)?;
        Ok(match outcome {
            WriteOutcome::Written { .. } => seq,
            _ => None,
        })
    }

    /// The core of the write path: rewrite the packet into `out` (untouched
    /// when filtered) and report the [`WriteOutcome`] with the packet's
    /// sequence.
    fn write_packet_into_outcome(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut [u8; TS_PACKET_SIZE],
    ) -> Result<(WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        let pid = header.pid;
        if pid == CAT_PID || !self.pid_required(source, pid) {
            return Ok((WriteOutcome::Filtered, None));
        }
        let slot_pid = self.slot_pid_for(source, pid)?;
        rewrite_pid_into(packet, header.clone(), slot_pid, out);
        let Some(seq) = self.issue_seq(slot_pid) else {
            return Err(SlotMuxError::SequenceExhausted { slot_pid });
        };
        self.record_write_identity(slot_pid, seq, &out[..TS_PACKET_SIZE]);
        Ok((WriteOutcome::Written { slot_pid }, Some(seq)))
    }

    /// Write one packet from `source` for the CAM: the allocating convenience
    /// over [`write_packet_into`](Self::write_packet_into) and
    /// [`write_source_cat`](Self::write_source_cat). Returns the packet bytes
    /// to write to the slot (empty when filtered) with the write sequence
    /// (`Some(seq)`) of a forwarded packet.
    ///
    /// # Errors
    /// As [`write_packet_into`](Self::write_packet_into) and
    /// [`write_source_cat`](Self::write_source_cat).
    pub fn write_packet(
        &self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<(Vec<u8>, WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        if header.pid == CAT_PID {
            let mut out = Vec::new();
            let (outcome, seq) = self.emit_source_cat_with_seq(source, header, &mut out)?;
            return Ok((out, outcome, seq));
        }
        let mut out = [0u8; TS_PACKET_SIZE];
        match self.write_packet_into_outcome(source, packet, &mut out)? {
            (WriteOutcome::Written { slot_pid }, seq) => {
                Ok((out.to_vec(), WriteOutcome::Written { slot_pid }, seq))
            }
            (outcome, seq) => Ok((Vec::new(), outcome, seq)),
        }
    }

    /// The slot's synthesised CAT in place of a source CAT packet (PID
    /// 0x0001) from `source`, extending `out` with every 188-byte TS packet
    /// of the current CAT set on PID 0x0001 and returning
    /// `WriteOutcome::Written { slot_pid: 0x0001 }` with the write sequence
    /// (#5106). A source with no CAT, a closing source, or a source CAT packet
    /// without `payload_unit_start_indicator` is `WriteOutcome::Filtered` and
    /// `out` is untouched.
    ///
    /// The sequence is in the `0x0001` stream; report its loss with
    /// [`packet_lost`](Self::packet_lost) if the write fails.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::StrayPacket`].
    pub fn write_source_cat(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        self.emit_source_cat_with_seq(source, header, out)
    }

    /// The slot's synthesised CAT set emitted in place of a source CAT packet.
    fn emit_source_cat_with_seq(
        &self,
        source: SourceId,
        header: TsHeader,
        out: &mut Vec<u8>,
    ) -> Result<(WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        if !self.slot_cat_required(source) || !header.pusi {
            return Ok((WriteOutcome::Filtered, None));
        }
        if !self.emit_slot_cat_into(out) {
            return Ok((WriteOutcome::Filtered, None));
        }
        let Some(seq) = self.issue_seq(CAT_PID) else {
            return Err(SlotMuxError::SequenceExhausted { slot_pid: CAT_PID });
        };
        self.record_write_identity(CAT_PID, seq, out);
        Ok((WriteOutcome::Written { slot_pid: CAT_PID }, Some(seq)))
    }

    /// Report that the packet with write sequence `seq` never reached the
    /// module (a writer-queue overflow: the packet was refused at submit)
    /// (#5106).
    ///
    /// The mux infers delivery from read-back, so the host reports **only
    /// losses**; never report a delivery. The slot PID stream `seq` belongs to
    /// is the one whose quarantine watermark this may satisfy.
    ///
    /// Report a loss before any later packet on the same slot PID is read
    /// back (the host ordering contract; see the module docs): a late report
    /// under-counts the drain (safe: never early) and the entry waits out its
    /// timeout. A loss for a counter this mux issued that was already
    /// delivered is accepted as a no-op (a reader/writer race).
    ///
    /// # Errors
    /// [`SlotMuxError::StrayLoss`] if `seq` was never issued by this mux or
    /// is already a pending loss (a configuration error: the host passed a
    /// wrong sequence).
    pub fn packet_lost(&self, seq: PacketSeq) -> Result<(), SlotMuxError> {
        let mut shared = lock_shared(&self.shared);
        let slot_pid = shared.seqs.slot_of(seq.value());
        if !shared.seqs.is_issued(slot_pid, seq) {
            return Err(SlotMuxError::StrayLoss { seq });
        }
        let counter = seq.counter();
        shared.seqs.lose_run(slot_pid, counter, counter);
        Ok(())
    }

    /// Report that a contiguous run of write sequences `range` (inclusive,
    /// start <= end) never reached the module (a failed batched write to
    /// ci0) (#5106). Every sequence in the range must belong to the same slot
    /// PID stream; one out of range or already a pending loss is
    /// [`SlotMuxError::StrayLoss`]. Validation walks the stored loss runs,
    /// never one step per counter, so a range of any length (up to the full
    /// 48-bit counter space) is checked in bounded time (#5110 item 4).
    ///
    /// Same ordering contract as [`packet_lost`](Self::packet_lost): report
    /// before any later packet on that slot PID is read back.
    ///
    /// # Errors
    /// [`SlotMuxError::StrayLoss`] naming the first offending sequence.
    pub fn packets_lost(
        &self,
        range: std::ops::RangeInclusive<PacketSeq>,
    ) -> Result<(), SlotMuxError> {
        let mut shared = lock_shared(&self.shared);
        let start = range.start().value();
        let end = range.end().value();
        let start_pid = shared.seqs.slot_of(start);
        if start > end || start_pid != shared.seqs.slot_of(end) {
            return Err(SlotMuxError::StrayLoss {
                seq: *range.start(),
            });
        }
        let start_counter = start & SEQ_COUNTER_MASK;
        let end_counter = end & SEQ_COUNTER_MASK;
        let issued = shared.seqs.issued_for(start_pid);
        if start_counter == 0 || end_counter < start_counter || end_counter > issued {
            return Err(SlotMuxError::StrayLoss {
                seq: *range.start(),
            });
        }
        // Every sequence in the range must be one this mux issued and not
        // already reported lost. This walks the stored loss runs (O(log runs
        // + overlapped runs)), never one step per counter, so a range of any
        // length is validated in bounded time.
        if let Some(counter) = shared
            .seqs
            .first_already_lost(start_pid, start_counter, end_counter)
        {
            return Err(SlotMuxError::StrayLoss {
                seq: PacketSeq(pack_seq(start_pid, counter)),
            });
        }
        shared.seqs.lose_run(start_pid, start_counter, end_counter);
        Ok(())
    }

    /// Read back one descrambled packet from the slot without allocating a
    /// per-packet services list and say what it became ([`ReadBack`], #5115,
    /// #5117, #5122).
    ///
    /// The read-back is recorded against the slot PID's write sequence
    /// first: read-back is in write order per slot PID, so the next
    /// undelivered sequence is delivered (skipping counters already reported
    /// lost) and no later in-flight sequence is marked delivered (#5106,
    /// #5110). This is how quarantine drain is followed. A slot PID read
    /// back while a timed-out owner still owes read-backs consumes one unit
    /// of that stale credit and is returned as [`ReadBack::Stale`]: a late
    /// packet of a previous owner, delivered to **no** service even when the
    /// slot PID now carries another selection (#5115).
    ///
    /// **The drain position never advances past what was issued** (#5117):
    /// after the slot PID has drained every write it issued, a further
    /// read-back is an anomaly -- the module returned more packets than it
    /// was given (TS 103 205 §5.2) -- returned as [`ReadBack::Overcount`]: it
    /// is delivered to **no** service and advances nothing, so a quarantine
    /// it would otherwise have released early stays held.
    ///
    /// **The returned packet's identity is checked against the written
    /// stream** (#5122, #5123, #5124): the identity the module wrote for the
    /// sequence (and packet position within it) a read-back would deliver is
    /// compared with the packet's. The identity is the fields a conforming
    /// module returns unchanged: the `continuity_counter` (ISO/IEC 13818-1
    /// §2.4.3.3), `payload_unit_start_indicator`, `transport_priority`,
    /// `adaptation_field_control`, the `PID`, whether the packet carries a
    /// non-empty adaptation field, and the five adaptation-field signal flags
    /// (`discontinuity_indicator`, `random_access_indicator`,
    /// `elementary_stream_priority_indicator`, `splicing_point_flag`,
    /// `transport_private_data_flag`); the payload,
    /// `transport_scrambling_control` and the fields a conforming module may
    /// alter (the PCR and OPCR, `splice_countdown`, the private-data bytes,
    /// the adaptation-field extension, the clock flags, the adaptation-field
    /// length and the stuffing) are not compared (§2.4.3.4/§2.4.3.5). A
    /// mismatch in any kept field is [`ReadBack::Identity`], delivered to
    /// **no** service and advancing nothing, so a module whose duplicate and
    /// drop keep the count equal is still caught when the returned packet
    /// differs in a kept field. The identity is compared with the bytes
    /// **written** for the sequence, so the rules of §2.4.3.3 and §2.4.3.5
    /// are honoured by construction: a no-payload packet does not increment
    /// the counter, a writer duplicate with the same counter is legal once,
    /// the null PID has no continuity, and a signalled discontinuity is
    /// written as-is. Every packet of a multi-packet write sequence (the
    /// synthesised CAT set) is recorded and matched in order. **The window
    /// and the residual:** the identity is remembered for the last 16
    /// written packets by write order; a sequence that has aged out is
    /// unknown, not a mismatch -- its read-back is delivered, advances the
    /// drain and is never reported `Identity` (#5124). Inside the window a
    /// duplicate and a compensating drop more than 16 packets apart stay
    /// invisible only when the returned packet matches the write it replaces
    /// in every kept field (same counter a multiple of 16 apart, same flags,
    /// PID, adaptation-field presence and signal flags).
    ///
    /// Otherwise the slot PID is resolved through the inverse map, the
    /// original PID restored in the header, and `on_delivery` is called once
    /// for each selected service of that source that lists the PID (its ES,
    /// ECM or dedicated PCR PID), in `ServiceKey` order; the result is
    /// [`ReadBack::Delivered`]. The CAT and a source's EMM PIDs are the CAM's
    /// own input and are never delivered to a service (they still advance the
    /// slot PID's drain position and are reported `ReadBack::Delivered`,
    /// without the `on_delivery` call). A slot PID no selected service lists
    /// (or a quarantined one) produces no call.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back_into(
        &self,
        packet: &[u8],
        mut on_delivery: impl FnMut(ServiceDelivery),
    ) -> Result<ReadBack, SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        let raw: &[u8; TS_PACKET_SIZE] = packet
            .try_into()
            .map_err(|_| SlotMuxError::NotAligned { len: packet.len() })?;
        let got = PacketFingerprint::of(raw);
        let verdict = lock_shared(&self.shared).complete_read_back(header.pid, got);
        let verdict = match verdict {
            ReadBackVerdict::Stale(origin) => {
                return Ok(ReadBack::Stale {
                    slot_pid: header.pid,
                    origin,
                });
            }
            ReadBackVerdict::Overcount => {
                return Ok(ReadBack::Overcount {
                    slot_pid: header.pid,
                });
            }
            ReadBackVerdict::Identity { expected, got } => {
                return Ok(ReadBack::Identity {
                    slot_pid: header.pid,
                    expected,
                    got,
                });
            }
            ReadBackVerdict::Current => ReadBack::Delivered,
            ReadBackVerdict::Undelivered => return Ok(ReadBack::Undelivered),
        };
        // #5117 property (a): a read-back on the synthesised CAT (`0x0001`)
        // is never delivered to any holder as a service packet. It is stated
        // here rather than left to the fact that `0x0001` is not in the PID
        // map: the CAT is the slot's own synthesised stream (never a source's
        // slot PID), and a late CAT version read back after a content change
        // must reach no service. Property (b): the read-back above
        // (`complete_read_back`) touches only `0x0001`'s own write-sequence
        // stream - its sequences carry slot PID `0x0001`, which no other slot
        // PID shares - so it never counts toward another slot PID's drain or
        // stale credit.
        if header.pid == CAT_PID {
            return Ok(verdict);
        }
        // A write of the current owner (the slot PID's own binding, which a
        // removed selection's quarantine still holds): deliver it to the
        // source's selected services that list the PID. The CAM's own input
        // (the synthesised CAT, EMM PIDs) reaches none.
        let Some((source, original_pid)) = self.pid_map.inverse(header.pid) else {
            return Ok(verdict);
        };
        if self.is_cam_input(source, original_pid) {
            return Ok(verdict);
        }
        if !self
            .services
            .values()
            .any(|s| s.identity.source == source && service_lists(s, original_pid))
        {
            return Ok(verdict);
        }
        let restored: Arc<[u8]> = if original_pid == header.pid {
            Arc::from(packet)
        } else {
            Arc::from(rewrite_pid_owned(packet, header, original_pid))
        };
        for service in self
            .services
            .values()
            .filter(|s| s.identity.source == source && service_lists(s, original_pid))
        {
            on_delivery(ServiceDelivery {
                service: service.identity,
                pid: original_pid,
                packet: Arc::clone(&restored),
            });
        }
        Ok(ReadBack::Delivered)
    }

    /// [`read_back_into`](Self::read_back_into) for a caller that only wants
    /// the deliveries.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back_with(
        &self,
        packet: &[u8],
        on_delivery: impl FnMut(ServiceDelivery),
    ) -> Result<(), SlotMuxError> {
        self.read_back_into(packet, on_delivery).map(|_| ())
    }

    /// Read back one descrambled packet from the slot, collecting its
    /// [`ServiceDelivery`] values. Wraps [`read_back_into`](Self::read_back_into):
    /// a stale or undelivered packet collects nothing.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back(&self, packet: &[u8]) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = Vec::new();
        let _ = self.read_back_into(packet, |d| out.push(d))?;
        Ok(out)
    }

    /// Check the packet length, sync byte and that `source` is registered and
    /// not closing; returns the parsed transport header.
    fn check_source(&self, source: SourceId, packet: &[u8]) -> Result<TsHeader, SlotMuxError> {
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        match self.sources.get(&source) {
            None => Err(SlotMuxError::UnknownSource { source_id: source }),
            Some(state) if state.closing => Err(SlotMuxError::StrayPacket { source_id: source }),
            Some(_) => Ok(header),
        }
    }

    /// Whether a source PID is in the source's cached `required_pids`.
    fn pid_required(&self, source: SourceId, pid: Pid) -> bool {
        self.required_cache
            .get(&source)
            .is_some_and(|pids| pids.contains(&pid))
    }

    /// The slot PID bound for `(source, pid)`.
    fn slot_pid_for(&self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        self.pid_map
            .lookup(source, pid)
            .ok_or(SlotMuxError::UnboundPid {
                source_id: source,
                pid,
            })
    }
}

/// Why a packet was not written to the CAM by
/// [`CiSlotMux::write_packet_into`], [`CiSlotMux::write_source_cat`] or
/// [`CiSlotMux::write_packet`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteOutcome {
    /// The packet's `(source, PID)` is not in the source's `required_pids`
    /// (or the source has no CAT to emit the synthesised CAT for) and was
    /// filtered out.
    Filtered,
    /// The packet was written to the slot, its header PID rewritten to this
    /// slot PID.
    #[non_exhaustive]
    Written {
        /// The slot PID on the packet as written.
        slot_pid: Pid,
    },
}

/// Whether a service's own PID list (ES, ECM or dedicated PCR) contains
/// `pid`.
fn service_lists(service: &SelectedService, pid: Pid) -> bool {
    service.es_pids.contains(&pid)
        || service.ca_pids.contains(&pid)
        || (service.pcr_pid != NULL_PID && service.pcr_pid == pid)
}

/// The `(source, PID)` pairs a service holds a slot mapping for: its ES and
/// ECM PIDs plus its dedicated PCR PID (when not `0x1FFF`), deduplicated and
/// in a stable order.
fn service_slot_pids(es_pids: &[Pid], ca_pids: &[Pid], pcr_pid: Pid) -> Vec<Pid> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for pid in es_pids.iter().chain(ca_pids.iter()).copied() {
        if seen.insert(pid) {
            out.push(pid);
        }
    }
    if pcr_pid != NULL_PID && seen.insert(pcr_pid) {
        out.push(pcr_pid);
    }
    out
}
/// Maximum descriptor-loop bytes in one CAT section: `section_length` is
/// capped at 1021 (ISO/IEC 13818-1 §2.4.4.6), less the 5-byte extension
/// header (`table_id_extension` .. `last_section_number`) and 4-byte CRC
/// (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/psi_section.md`), as
/// [`dvb_si::tables::descriptor_section`] enforces on serialize.
const CAT_SECTION_LOOP_MAX: usize = 1012;
/// `last_section_number` is an 8-bit field (ISO/IEC 13818-1 §2.4.4.6), so a
/// table has at most 256 sections, numbered `0..=255`.
const CAT_SECTION_COUNT_MAX: usize = 256;

/// Split the slot CAT descriptor union into whole CAT sections of one
/// `version_number` (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7): each section takes
/// whole `CA_descriptor`s in union order up to `CAT_SECTION_LOOP_MAX` bytes,
/// `section_number` runs 0..=`last_section_number`. Empty loop, empty set.
///
/// # Errors
/// [`SlotMuxError::CatSerialize`] from the CAT serializer, or with
/// [`broadcast_core::error::LimitExceeded`] when the union needs more than
/// `CAT_SECTION_COUNT_MAX` sections, or a single re-encoded `CA_descriptor`
/// longer than one section.
fn build_cat_sections(loop_bytes: &[u8], version: u8) -> Result<Vec<Vec<u8>>, SlotMuxError> {
    if loop_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let too_short = |need: usize, have: usize, what: &'static str| {
        SlotMuxError::CatSerialize(dvb_si::error::Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(need, have, what),
        ))
    };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos < loop_bytes.len() {
        let header_end = pos + CA_DESCRIPTOR_HEADER_LEN;
        if header_end > loop_bytes.len() {
            return Err(too_short(
                CA_DESCRIPTOR_HEADER_LEN,
                loop_bytes.len() - pos,
                "slot CAT CA_descriptor header",
            ));
        }
        let end = header_end + usize::from(loop_bytes[pos + 1]);
        if end > loop_bytes.len() {
            return Err(too_short(
                end - pos,
                loop_bytes.len() - pos,
                "slot CAT CA_descriptor",
            ));
        }
        if end - start > CAT_SECTION_LOOP_MAX {
            if pos == start {
                return Err(SlotMuxError::CatSerialize(
                    dvb_si::error::Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                        "CAT section descriptor loop",
                        CAT_SECTION_LOOP_MAX as u64,
                        (end - start) as u64,
                    )),
                ));
            }
            ranges.push((start, pos));
            start = pos;
            continue;
        }
        pos = end;
    }
    ranges.push((start, loop_bytes.len()));
    let Ok(last_section_number) = u8::try_from(ranges.len() - 1) else {
        return Err(SlotMuxError::CatSerialize(
            dvb_si::error::Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                "CAT last_section_number",
                (CAT_SECTION_COUNT_MAX - 1) as u64,
                (ranges.len() - 1) as u64,
            )),
        ));
    };
    let mut sections = Vec::with_capacity(ranges.len());
    for (section_number, (start, end)) in (0u8..).zip(ranges) {
        let section = CatSection::new(
            version,
            true,
            section_number,
            last_section_number,
            DescriptorLoop::new(&loop_bytes[start..end]),
        );
        sections.push(section.try_to_bytes().map_err(SlotMuxError::CatSerialize)?);
    }
    Ok(sections)
}

/// Descriptor header bytes (tag + length) in a descriptor loop.
const CA_DESCRIPTOR_HEADER_LEN: usize = 2;

/// Copy `packet` with its transport header PID replaced by `pid`.
fn rewrite_pid_owned(packet: &[u8], header: TsHeader, pid: Pid) -> Vec<u8> {
    let mut out = packet.to_vec();
    let mut rewritten = header;
    rewritten.pid = pid;
    out[..TsHeader::serialized_len()].copy_from_slice(&rewritten.to_bytes());
    out
}

/// Copy `packet` into `out` with its transport header PID replaced by `pid`.
fn rewrite_pid_into(packet: &[u8], header: TsHeader, pid: Pid, out: &mut [u8; TS_PACKET_SIZE]) {
    out.copy_from_slice(packet);
    let mut rewritten = header;
    rewritten.pid = pid;
    out[..TsHeader::serialized_len()].copy_from_slice(&rewritten.to_bytes());
}

fn check_packet(packet: &[u8]) -> Result<&[u8], SlotMuxError> {
    if packet.len() != TS_PACKET_SIZE {
        return Err(SlotMuxError::NotAligned { len: packet.len() });
    }
    if packet[0] != TS_SYNC_BYTE {
        return Err(SlotMuxError::BadSync { sync: packet[0] });
    }
    Ok(packet)
}

/// A PMT whose programme number, ES PIDs, PCR PID and `CA_descriptor`
/// `CA_PID`s (programme and ES level) are rewritten to the slot's numbers, so
/// [`dvb_ci::builder::build_ca_pmt`] projects a `ca_pmt` naming the PIDs the
/// CAM actually receives. Holds the owned rewritten descriptor loops the
/// mapped PMT borrows from.
struct MappedPmt {
    program_ca: Vec<u8>,
    es_ca: Vec<Vec<u8>>,
    program_number: u16,
    version_number: u8,
    current_next_indicator: bool,
    section_number: u8,
    last_section_number: u8,
    pcr_pid: Pid,
    streams: Vec<(u8, Pid)>,
    bits: SectionBits,
    reserved_pcr_pid: ReservedOnes<PMT_RESERVED_PID_BITS>,
    reserved_program_info_length: ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
    reserved_es: Vec<(
        ReservedOnes<PMT_RESERVED_PID_BITS>,
        ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
    )>,
}

impl MappedPmt {
    fn new(
        pmt: &PmtSection<'_>,
        source: SourceId,
        slot_program_number: u16,
        pid_map: &SlotPidMap,
    ) -> Self {
        let lookup = |s: SourceId, p: Pid| pid_map.lookup(s, p);
        Self::new_with(pmt, source, slot_program_number, &lookup)
    }

    fn new_with(
        pmt: &PmtSection<'_>,
        source: SourceId,
        slot_program_number: u16,
        lookup: &dyn Fn(SourceId, Pid) -> Option<Pid>,
    ) -> Self {
        let map_pid = |pid: Pid| lookup(source, pid).unwrap_or(pid);
        let program_ca = rewrite_ca_loop(&pmt.program_info, &map_pid);
        let es_ca: Vec<Vec<u8>> = pmt
            .streams
            .iter()
            .map(|s| rewrite_ca_loop(&s.es_info, &map_pid))
            .collect();
        let streams = pmt
            .streams
            .iter()
            .map(|s| (s.stream_type.to_u8(), map_pid(s.elementary_pid)))
            .collect();
        let reserved_es = pmt
            .streams
            .iter()
            .map(|s| (s.reserved_pid, s.reserved_es_info_length))
            .collect();
        Self {
            program_ca,
            es_ca,
            program_number: slot_program_number,
            version_number: pmt.version_number,
            current_next_indicator: pmt.current_next_indicator,
            section_number: pmt.section_number,
            last_section_number: pmt.last_section_number,
            pcr_pid: if pmt.pcr_pid == NULL_PID {
                NULL_PID
            } else {
                map_pid(pmt.pcr_pid)
            },
            streams,
            bits: pmt.bits,
            reserved_pcr_pid: pmt.reserved_pcr_pid,
            reserved_program_info_length: pmt.reserved_program_info_length,
            reserved_es,
        }
    }

    fn view(&self) -> PmtSection<'_> {
        let program_info = if self.program_ca.is_empty() {
            DescriptorLoop::new(&[])
        } else {
            DescriptorLoop::new(self.program_ca.as_slice())
        };
        let streams = self
            .streams
            .iter()
            .enumerate()
            .map(|(i, (stream_type, elementary_pid))| {
                let es_info = if self.es_ca[i].is_empty() {
                    DescriptorLoop::new(&[])
                } else {
                    DescriptorLoop::new(self.es_ca[i].as_slice())
                };
                let mut out =
                    PmtStream::new(StreamType::from_u8(*stream_type), *elementary_pid, es_info);
                out.reserved_pid = self.reserved_es[i].0;
                out.reserved_es_info_length = self.reserved_es[i].1;
                out
            })
            .collect();
        let mut section = PmtSection::new(
            self.program_number,
            SectionVersion::new(
                self.version_number,
                self.current_next_indicator,
                self.section_number,
                self.last_section_number,
            ),
            self.pcr_pid,
            program_info,
            streams,
        );
        section.bits = self.bits;
        section.reserved_pcr_pid = self.reserved_pcr_pid;
        section.reserved_program_info_length = self.reserved_program_info_length;
        section
    }
}

/// Re-emit a descriptor loop keeping only its `CA_descriptor`s (tag `0x09`,
/// ISO/IEC 13818-1 §2.6.16) with each `CA_PID` mapped through `map_pid`; every
/// other descriptor is dropped (the `ca_pmt` carries only CA descriptors,
/// EN 50221 §8.4.3.4).
fn rewrite_ca_loop(loop_: &DescriptorLoop<'_>, map_pid: &dyn Fn(Pid) -> Pid) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, body) in loop_.raw_tags() {
        if tag != CA_DESCRIPTOR_TAG {
            continue;
        }
        let Ok(ca) = CaDescriptor::from_body(body) else {
            continue;
        };
        let mut mapped = CaDescriptor::new(ca.ca_system_id, map_pid(ca.ca_pid), ca.private_data);
        mapped.reserved = ca.reserved;
        let mut buf = vec![0u8; mapped.serialized_len()];
        if let Ok(n) = mapped.serialize_into(&mut buf) {
            buf.truncate(n);
            out.extend_from_slice(&buf);
        }
    }
    out
}

fn has_ca_descriptor(pmt: &PmtSection<'_>) -> bool {
    has_ca(&pmt.program_info) || pmt.streams.iter().any(|s| has_ca(&s.es_info))
}

fn has_ca(loop_: &DescriptorLoop<'_>) -> bool {
    loop_.raw_tags().any(|(tag, _)| tag == CA_DESCRIPTOR_TAG)
}

fn ca_pids_in(loop_: &DescriptorLoop<'_>) -> Vec<Pid> {
    loop_
        .raw_tags()
        .filter(|(tag, _)| *tag == CA_DESCRIPTOR_TAG)
        .filter_map(|(_, body)| CaDescriptor::from_body(body).ok())
        .map(|ca| ca.ca_pid)
        .collect()
}

fn ca_pids_in_pmt(pmt: &PmtSection<'_>) -> Vec<Pid> {
    let mut pids = ca_pids_in(&pmt.program_info);
    for s in &pmt.streams {
        pids.extend(ca_pids_in(&s.es_info));
    }
    pids
}

/// A multiplexer bound to one slot's control and data planes: a [`Driver`]
/// (control plane, `caM`) and a [`CiDataDevice`] (data plane, `ciM`), the same
/// pair [`CaDescrambler`](crate::descrambler::CaDescrambler) wraps.
///
/// The control-plane `ca_pmt`s go out on the driver: each control call runs
/// the mux's two-phase sequence ([`CiSlotMux::prepare_add`],
/// [`CiSlotMux::prepare_remove`] and friends, then [`CiSlotMux::commit`] after
/// the send succeeds) so a failed send changes nothing (#5106). Each packet
/// fed with [`feed_packet`](Self::feed_packet) goes to the data device once
/// and the descrambled packets are read back and delivered per service; a
/// failed write is reported to the mux as a lost sequence.
pub struct SlotMuxIo<D: CaDevice, C: CiDataDevice> {
    mux: CiSlotMux,
    driver: Driver<D>,
    ci: C,
    max_stalled_writes: u32,
    undelivered: Vec<u8>,
}

impl<D: CaDevice, C: CiDataDevice> SlotMuxIo<D, C> {
    /// New slot I/O over an already-built control-plane `driver` and
    /// data-plane `ci` device, with the caller's quarantine timeout (no
    /// library default; pass [`QuarantineTimeout::never`] for no timeout
    /// fallback).
    #[must_use]
    pub fn new(
        driver: Driver<D>,
        ci: C,
        max_stalled_writes: u32,
        timeout: QuarantineTimeout,
    ) -> Self {
        Self::with_mux(driver, ci, max_stalled_writes, CiSlotMux::new_with(timeout))
    }

    /// New slot I/O over an already-built `mux`, `driver` and data-plane `ci`
    /// device.
    #[must_use]
    pub fn with_mux(driver: Driver<D>, ci: C, max_stalled_writes: u32, mux: CiSlotMux) -> Self {
        Self {
            mux,
            driver,
            ci,
            max_stalled_writes,
            undelivered: Vec::new(),
        }
    }

    /// Borrow the multiplexer.
    #[must_use]
    pub fn mux(&self) -> &CiSlotMux {
        &self.mux
    }

    /// Mutably borrow the multiplexer.
    pub fn mux_mut(&mut self) -> &mut CiSlotMux {
        &mut self.mux
    }

    /// Borrow the control-plane [`Driver`].
    #[must_use]
    pub fn driver(&self) -> &Driver<D> {
        &self.driver
    }

    /// Mutably borrow the control-plane [`Driver`].
    pub fn driver_mut(&mut self) -> &mut Driver<D> {
        &mut self.driver
    }

    /// Borrow the data-plane [`CiDataDevice`].
    #[must_use]
    pub fn ci(&self) -> &C {
        &self.ci
    }

    /// Mutably borrow the data-plane [`CiDataDevice`].
    pub fn ci_mut(&mut self) -> &mut C {
        &mut self.ci
    }

    /// Register a source's CAT with the multiplexer.
    ///
    /// # Errors
    /// See [`CiSlotMux::set_cat`].
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        self.mux.set_cat(source, cat)
    }

    /// Mark a source as closing.
    ///
    /// # Errors
    /// See [`CiSlotMux::remove_source`].
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.mux.remove_source(source)
    }

    /// Select `holder`'s service and send its `ca_pmt` to the CAM. The mux
    /// mutates only after the send succeeds: a failed send leaves it unchanged
    /// (#5106).
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_add`] and [`CaError`].
    pub fn add_service(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        let outcome = self.mux.prepare_add(holder, source, pmt)?;
        self.send_and_commit_add(outcome)
    }

    /// Send the `ca_pmt` an add/update prepared (if any) and commit its
    /// token, returning the token-free outcome. A send failure drops the
    /// token, so the mux is unchanged.
    fn send_and_commit_add(
        &mut self,
        outcome: AddOutcome,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        match outcome {
            AddOutcome::Selected { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Added)
            }
            AddOutcome::AlreadyHeld { prepared } => {
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::AlreadyHeld)
            }
            AddOutcome::Updated { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Updated)
            }
        }
    }

    /// Update `holder`'s selected service and send its `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_update`] and [`CaError`].
    pub fn update_service(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        let outcome = self.mux.prepare_update(holder, source, pmt)?;
        self.send_and_commit_add(outcome)
    }

    /// Deselect `holder`'s service and send its `not_selected` `ca_pmt` to
    /// the CAM when the last holder leaves.
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_remove`] and [`CaError`].
    pub fn remove_service(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        match self.mux.prepare_remove(holder, key)? {
            RemoveOutcome::StillHeld { prepared } => {
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::StillHeld)
            }
            RemoveOutcome::Released { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Released)
            }
        }
    }

    /// Re-send a `ca_pmt` for every currently selected service after a CA
    /// session reopen, when the module's programme list is empty and `update`
    /// would be invalid (EN 50221 §8.4.3.4): builds
    /// [`CiSlotMux::reselect_ca_pmts`] with the driver's current `ca_info`
    /// CAIDs applied and sends each through [`Driver::send_ca_pmt_checked`],
    /// leaving every map and quarantine entry untouched.
    ///
    /// # Errors
    /// See [`CiSlotMux::reselect_ca_pmts`] and [`CaError`].
    pub fn reselect(&mut self) -> Result<(), SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        for ca_pmt in self.mux.reselect_ca_pmts()? {
            self.driver.send_ca_pmt_checked(&ca_pmt)?;
        }
        Ok(())
    }

    /// Drain notifications collected from the control plane.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        self.driver.take_notifications()
    }

    /// Pump the control plane once.
    ///
    /// # Errors
    /// See [`Driver::pump`].
    pub fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        self.driver.pump(timeout)
    }

    /// Take the descrambled TS an earlier failed [`feed_packet`](Self::feed_packet)
    /// had already drained from the device before its error.
    pub fn take_undelivered(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.undelivered)
    }

    /// Write one packet from `source` to the CAM data device and return the
    /// descrambled packets read back so far, delivered per service. A failed
    /// device write reports the packets it did not accept lost to the mux by
    /// write sequence, so their quarantine drains on the loss report.
    ///
    /// A read-back that is a late packet of a timed-out previous owner of
    /// its slot PID is not returned: it is stale, belongs to no selected
    /// service, and is dropped here ([`CiSlotMux::read_back_into`] reports
    /// it; a host feeding read-back itself decides what to do with one). An
    /// overcount read-back (a module returning more packets than it was
    /// given, [`ReadBack::Overcount`], #5117) and an identity anomaly (a
    /// returned continuity counter that is not the written one,
    /// [`ReadBack::Identity`], #5122) are likewise not returned and dropped
    /// here.
    ///
    /// # Errors
    /// See [`CiSlotMux::write_packet_into`], [`CiSlotMux::write_source_cat`],
    /// [`SlotMuxError::DataWrite`] (the device failed; `written` is the bytes
    /// it accepted) and [`SlotMuxError::Io`] (a read-back error).
    pub fn feed_packet(
        &mut self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = std::mem::take(&mut self.undelivered);
        let mut single = [0u8; TS_PACKET_SIZE];
        let mut cat = Vec::new();
        let (mapped, seqs): (&[u8], Vec<PacketSeq>) =
            match self.mux.write_packet_into(source, packet, &mut single) {
                Ok(Some(seq)) => (&single, vec![seq]),
                Ok(None) => match self.mux.write_source_cat(source, packet, &mut cat)? {
                    (WriteOutcome::Written { .. }, seq) => (
                        &cat,
                        // A multi-section CAT set is several 0x0001 packets;
                        // its emission is one write on the CAT stream.
                        seq.into_iter().collect(),
                    ),
                    _ => return self.deliver_into(out),
                },
                Err(e) => return Err(e),
            };
        match write_and_drain_progress(&mut self.ci, mapped, &mut out, self.max_stalled_writes) {
            Ok(_) => self.deliver_into(out),
            Err((e, accepted)) => {
                // Every sequence not covered by the bytes the device accepted
                // never reached the module: report each lost so its
                // quarantine drains on the loss report rather than timing out.
                // The CAT emission is one sequence for its whole set; a write
                // that took some of its packets still lost the sequence (the
                // set is atomic on the stream), so it is reported lost too.
                let whole_packets = accepted / TS_PACKET_SIZE;
                for (i, seq) in seqs.into_iter().enumerate() {
                    if i >= whole_packets {
                        let _ = self.mux.packet_lost(seq);
                    }
                }
                let (written, requested) = write_progress(&e).unwrap_or((accepted, mapped.len()));
                self.deliver_into(out)?;
                Err(SlotMuxError::DataWrite {
                    written,
                    requested,
                    source: e,
                })
            }
        }
    }

    /// Deliver every whole packet in `bytes` back to its services; a trailing
    /// partial packet stays in `undelivered`. A stale read-back (a late
    /// packet of a timed-out owner) returns no delivery and is dropped.
    fn deliver_into(&mut self, bytes: Vec<u8>) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let whole = bytes.len() - bytes.len() % TS_PACKET_SIZE;
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < whole {
            let result = self
                .mux
                .read_back_into(&bytes[pos..pos + TS_PACKET_SIZE], |delivery| {
                    out.push(delivery);
                });
            if let Err(err) = result {
                self.undelivered = bytes[pos..].to_vec();
                return Err(err);
            }
            pos += TS_PACKET_SIZE;
        }
        if pos < bytes.len() {
            self.undelivered = bytes[pos..].to_vec();
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: Pid = Pid::from_const(0x0100);

    /// A returned fingerprint for the `SeqStreams` unit tests, which write no
    /// packet records: the identity check is unconstrained (`started ==
    /// false`), so any fingerprint passes.
    fn untracked_cc() -> Option<PacketFingerprint> {
        None
    }

    /// Record the written packet of a sequence issued by `seqs.next` on
    /// `slot_pid`: one 188-byte payload packet carrying `cc`, as the write
    /// path records it. The unit tests below issue sequences directly (no
    /// write path), so the identity ring holds nothing for them unless this
    /// is called; without a written packet a sequence is *unknown* to the
    /// identity check (#5124) and a read-back is delivered without
    /// advancing.
    fn record_written(seqs: &mut SeqStreams, slot_pid: Pid, counter: u64, cc: u8) {
        let mut packet = vec![0x11u8; TS_PACKET_SIZE];
        packet[TS_HEADER_FLAGS_BYTE] = 0x40 | ((slot_pid.value() >> 8) as u8 & FP_PID_HI_MASK);
        packet[TS_HEADER_PID_LO_BYTE] = slot_pid.value() as u8;
        packet[TS_HEADER_CC_BYTE] = 0x10 | (cc & FP_CC_MASK);
        seqs.record_write(slot_pid, counter, 0, 1, &packet);
    }

    /// One read-back advances the drain position by exactly one sequence,
    /// however many packets are in flight.
    #[test]
    fn read_back_advances_one_sequence() {
        let mut seqs = SeqStreams::default();
        for _ in 0..10 {
            seqs.next(SLOT).unwrap();
        }
        for expected in 1..=10u64 {
            seqs.delivered(SLOT);
            assert_eq!(seqs.delivered_for(SLOT), expected);
        }
        // Nothing outstanding: a read-back for an exhausted stream does not
        // move past what was issued.
        seqs.delivered(SLOT);
        assert_eq!(seqs.delivered_for(SLOT), 10);
    }

    /// A long lost run is one range, not one entry per packet, and a read-back
    /// that lands on it steps over the range in O(1).
    #[test]
    fn lost_run_is_one_range_and_skipped_in_one_step() {
        let mut seqs = SeqStreams::default();
        for _ in 0..1000 {
            seqs.next(SLOT).unwrap();
        }
        seqs.lose_run(SLOT, 1, 900);
        let stream = &seqs.streams[&SLOT];
        // The run starts right at the drain position + 1: contiguous losses
        // drain the stream with no read-back and keep NO per-packet entries.
        assert_eq!(stream.delivered, 900);
        assert!(
            stream.lost.is_empty(),
            "a contiguous run is folded, not stored"
        );
        assert!(seqs.is_drained(SLOT, Watermark(900)));
        assert!(!seqs.is_drained(SLOT, Watermark(901)));
        // One read-back delivers 901.
        seqs.delivered(SLOT);
        assert_eq!(seqs.delivered_for(SLOT), 901);
        assert!(seqs.is_drained(SLOT, Watermark(901)));
    }

    /// A lost run that does NOT start at the drain position + 1 stays one
    /// range, and a read-back that reaches it steps over it in one go.
    #[test]
    fn lost_run_ahead_is_kept_as_one_range_and_stepped_over() {
        let mut seqs = SeqStreams::default();
        for _ in 0..10 {
            seqs.next(SLOT).unwrap();
        }
        seqs.lose_run(SLOT, 4, 7);
        let stream = &seqs.streams[&SLOT];
        assert_eq!(stream.lost, vec![LostRun { start: 4, end: 7 }]);
        assert_eq!(stream.delivered, 0);
        for expected in 1..=3u64 {
            seqs.delivered(SLOT);
            assert_eq!(seqs.delivered_for(SLOT), expected);
        }
        // The next read-back returns counter 8 (4..=7 never come back): the
        // whole run is stepped over in one read-back, O(1).
        seqs.delivered(SLOT);
        assert_eq!(seqs.delivered_for(SLOT), 8);
        assert!(seqs.streams[&SLOT].lost.is_empty());
        assert!(seqs.is_drained(SLOT, Watermark(8)));
        assert!(!seqs.is_drained(SLOT, Watermark(9)));
    }

    /// Adjacent and overlapping loss reports merge into one range (in place).
    #[test]
    fn adjacent_losses_merge() {
        let mut stream = StreamState {
            issued: 20,
            ..StreamState::default()
        };
        stream.insert_run(2, 4);
        stream.insert_run(5, 7);
        stream.insert_run(6, 9);
        stream.insert_run(12, 12);
        assert_eq!(
            stream.lost,
            vec![LostRun { start: 2, end: 9 }, LostRun { start: 12, end: 12 }]
        );
        stream.insert_run(10, 11);
        assert_eq!(stream.lost, vec![LostRun { start: 2, end: 12 }]);
        stream.insert_run(1, 1);
        assert_eq!(stream.lost, vec![LostRun { start: 1, end: 12 }]);
        stream.insert_run(20, 20);
        assert_eq!(
            stream.lost,
            vec![
                LostRun { start: 1, end: 12 },
                LostRun { start: 20, end: 20 }
            ]
        );
    }

    /// `is_issued` accepts an issued counter that is not already lost, and
    /// nothing else; a late report of an already-delivered counter is still
    /// "issued" (the loss is then a no-op in `lose_run`).
    #[test]
    fn issued_excludes_only_unknown_and_already_lost() {
        let mut seqs = SeqStreams::default();
        for _ in 0..5 {
            seqs.next(SLOT).unwrap();
        }
        seqs.delivered(SLOT); // counter 1 delivered
        seqs.lose_run(SLOT, 3, 4);
        let seq = |c: u64| PacketSeq::from_raw(pack_seq(SLOT, c));
        assert!(
            seqs.is_issued(SLOT, seq(1)),
            "delivered: a late report is allowed"
        );
        assert!(seqs.is_issued(SLOT, seq(2)));
        assert!(!seqs.is_issued(SLOT, seq(3)), "lost");
        assert!(!seqs.is_issued(SLOT, seq(4)), "lost");
        assert!(seqs.is_issued(SLOT, seq(5)));
        assert!(
            !seqs.is_issued(SLOT, seq(0)),
            "counter 0 never names a packet"
        );
        assert!(!seqs.is_issued(SLOT, seq(6)), "never issued");
        assert_eq!(seqs.first_already_lost(SLOT, 2, 5), Some(3));
        assert_eq!(seqs.first_already_lost(SLOT, 5, 5), None);
    }

    /// `finish_stream` on a timeout leaves the outstanding packets as `stale`
    /// read-back credit: the old owner's late packets consume `stale` and do
    /// not advance the new owner's drain position (#5110 finding F1).
    #[test]
    fn finish_records_stale_credit_for_late_read_backs() {
        let mut seqs = SeqStreams::default();
        for _ in 0..3 {
            seqs.next(SLOT).unwrap();
        }
        seqs.delivered(SLOT); // 1 delivered, 2..=3 outstanding
        seqs.lose_run(SLOT, 3, 3); // 3 reported lost: only 2 may still arrive
        seqs.finish_stream(SLOT, (SourceId::new(1), Pid::from_const(0x0100)));
        {
            let stream = &seqs.streams[&SLOT];
            assert_eq!(stream.delivered, 3, "timeout retires the stream");
            assert_eq!(
                stream.stale, 1,
                "the lost counter 3 is NOT stale credit: only counter 2 may arrive"
            );
            assert!(stream.lost.is_empty());
        }
        assert!(seqs.is_drained(SLOT, Watermark(3)));
        // A new owner writes one packet: counter 4 (the old owner's packet 2
        // was written before it, so read-back returns 2 first). Record the
        // written packet as the write path does, so the new owner's sequence
        // is in the identity ring.
        seqs.next(SLOT).unwrap();
        record_written(&mut seqs, SLOT, 4, 0);
        // The first read-back is the old owner's stale packet 2: it consumes
        // `stale` and does not advance `delivered` past 3, and is reported
        // stale (delivered to no current owner, #5115).
        let origin = (SourceId::new(1), Pid::from_const(0x0100));
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, Some(origin)))
        );
        assert_eq!(seqs.streams[&SLOT].stale, 0);
        assert_eq!(seqs.delivered_for(SLOT), 3);
        // The next read-back is the new owner's packet 4.
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Delivered, None))
        );
        assert_eq!(seqs.delivered_for(SLOT), 4);
        assert!(seqs.is_drained(SLOT, Watermark(4)));
    }

    /// #5110 rev F-1: `stale` is the number of read-backs that may still
    /// arrive from the old owner. Counters reported lost above `delivered`
    /// are NOT stale credit (the review's repro: 5 written; 1,2 read back;
    /// 4 lost; timeout -> stale must be 2 (3 and 5), not 3).
    #[test]
    fn stale_credit_excludes_lost_counters_above_delivered() {
        let mut seqs = SeqStreams::default();
        for _ in 0..5 {
            seqs.next(SLOT).unwrap();
        }
        seqs.delivered(SLOT);
        seqs.delivered(SLOT); // 1, 2 delivered
        seqs.lose_run(SLOT, 4, 4); // 4 reported lost, not adjacent to 3
        seqs.finish_stream(SLOT, (SourceId::new(1), Pid::from_const(0x0100)));
        let stream = &seqs.streams[&SLOT];
        assert_eq!(stream.stale, 2, "only counters 3 and 5 may still arrive");
        assert_eq!(stream.delivered, 5);
        // The review's repro: new owner writes counter 6 and removes (w=6).
        seqs.next(SLOT).unwrap();
        assert_eq!(seqs.issued_for(SLOT), 6);
        // The old owner's two real stale packets arrive: consume stale only.
        let origin = (SourceId::new(1), Pid::from_const(0x0100));
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, Some(origin)))
        );
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, Some(origin)))
        );
        assert_eq!(seqs.streams[&SLOT].stale, 0);
        assert_eq!(
            seqs.delivered_for(SLOT),
            5,
            "did not swallow the new owner's read-back"
        );
        // The new owner's own packet 6 comes back: delivered.
        seqs.delivered(SLOT);
        assert_eq!(seqs.delivered_for(SLOT), 6);
        assert!(seqs.is_drained(SLOT, Watermark(6)));
    }

    /// #5115: a timed-out owner's stale packets come back **before** the
    /// new owner's write (they were written first; the slot is loop-through
    /// and returns packets in write order). Each one is reported `Stale`
    /// (delivered to no current owner) and consumes one unit of credit;
    /// the new owner's own read-back then answers its write, and nothing
    /// else is owed.
    #[test]
    fn stale_credit_comes_back_before_the_current_owner_and_is_reported() {
        let mut seqs = SeqStreams::default();
        let origin = (SourceId::new(1), Pid::from_const(0x0100));
        for _ in 0..2 {
            seqs.next(SLOT).unwrap();
        }
        seqs.finish_stream(SLOT, origin);
        assert_eq!(seqs.streams[&SLOT].stale, 2);
        // A new owner takes the slot PID and writes: counter 3.
        seqs.note_bound(SLOT, SourceId::new(2), Pid::from_const(0x0100));
        assert_eq!(seqs.streams[&SLOT].stale_origin, None, "another owner");
        seqs.next(SLOT).unwrap();
        record_written(&mut seqs, SLOT, 3, 0);
        // The old owner's two stale packets, then the new owner's write.
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, None))
        );
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, None))
        );
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Delivered, None))
        );
        assert_eq!(seqs.delivered_for(SLOT), 3);
        // A same-owner reclaim keeps the origin.
        let mut seqs = SeqStreams::default();
        seqs.next(SLOT).unwrap();
        seqs.finish_stream(SLOT, origin);
        seqs.note_bound(SLOT, origin.0, origin.1);
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Stale, Some(origin)))
        );
        // The stream issued one write and delivered it; a further read-back
        // on it is an anomaly, not an undelivered packet (#5117).
        assert_eq!(
            seqs.complete_read_back(SLOT, untracked_cc()),
            Some((ReadBackKind::Overcount, None))
        );
    }

    /// Finding F6: the 48-bit counter is effectively unreachable, but if a
    /// stream ever reaches the maximum, `next` refuses with `None`
    /// (`SequenceExhausted`) rather than wrapping; releasing the slot PID
    /// from quarantine resets the exhausted stream so it can be re-bound as
    /// a fresh one.
    #[test]
    fn exhausted_stream_refuses_writes_and_release_recovers_it() {
        let mut seqs = SeqStreams::default();
        seqs.next(SLOT).unwrap();
        // Simulate the stream at the maximum (cannot be reached by writing).
        seqs.streams.get_mut(&SLOT).unwrap().issued = SEQ_COUNTER_MAX;
        assert!(seqs.next(SLOT).is_none(), "exhausted: no wrap, refused");
        assert_eq!(seqs.issued_for(SLOT), SEQ_COUNTER_MAX);
        // Release from quarantine recovers it to a fresh stream.
        seqs.reset_if_exhausted(SLOT);
        let first = seqs.next(SLOT).unwrap();
        assert_eq!(first.counter(), 1, "a fresh stream starts at 1 again");
    }

    /// #5110 rev F-3: SequenceExhausted recovery fires on the **timeout**
    /// release path too (the only reachable release for an exhausted stream:
    /// its watermark is the maximum, so it cannot drain). A tracked slot PID
    /// whose stream is exhausted and whose quarantine entry times out comes
    /// back as a fresh stream.
    #[test]
    fn exhausted_stream_recovers_on_timeout_release() {
        let mut shared = SharedDrain::default();
        shared.seqs.next(SLOT).unwrap();
        {
            let stream = shared.seqs.streams.get_mut(&SLOT).unwrap();
            stream.issued = SEQ_COUNTER_MAX;
            // delivered below issued: the timeout has outstanding packets.
            stream.delivered = SEQ_COUNTER_MAX - 1;
        }
        assert!(shared.seqs.next(SLOT).is_none(), "exhausted: refused");
        // A tracked quarantine entry at the maximum watermark, past its deadline.
        shared.quarantine_pid(
            (SourceId::new(1), Pid::from_const(0x0100)),
            SLOT,
            Watermark(SEQ_COUNTER_MAX),
            Duration::from_secs(10),
        );
        shared.take_drained(Duration::from_secs(11));
        assert!(!shared.is_pid_quarantined(SLOT), "released by the timeout");
        assert_eq!(shared.pending_gaps.len(), 1, "one loss gap recorded");
        let first = shared.seqs.next(SLOT).expect("recovered to a fresh stream");
        assert_eq!(first.counter(), 1, "a fresh stream starts at 1 again");
    }

    /// #5110 rev F-4: the pending timeout report is bounded: routine
    /// programme-number timeouts are counts, and a repeated timeout of one
    /// slot PID coalesces into one loss-gap entry.
    #[test]
    fn pending_timeout_report_is_bounded() {
        let mut shared = SharedDrain::default();
        // Repeated programme-number quarantines: one count, constant memory.
        for i in 0..100u16 {
            shared.quarantine_program(
                (SourceId::new(1), ProgramNumber::new(i + 1)),
                i,
                Duration::from_secs(10),
            );
        }
        shared.take_drained(Duration::from_secs(11));
        assert_eq!(shared.pending_routine_program, 100);
        assert!(shared.program_quarantine.is_empty());
        // Repeated timeouts of one slot PID coalesce to one map entry.
        for _ in 0..50 {
            shared.seqs.next(SLOT).unwrap();
            shared.quarantine_pid(
                (SourceId::new(1), Pid::from_const(0x0100)),
                SLOT,
                Watermark(SEQ_COUNTER_MAX),
                Duration::from_secs(0),
            );
            shared.take_drained(Duration::from_secs(1));
        }
        assert_eq!(shared.pending_gaps.len(), 1, "one entry per slot PID");
        assert!(shared.pending_gaps.contains_key(&SLOT));
    }

    /// A read-back path with no quarantine entry never touches `sweep_shared`
    /// allocations: `take_drained` on empty maps returns without pushing into
    /// the pending report.
    #[test]
    fn empty_sweep_pushes_nothing() {
        let mut shared = SharedDrain::default();
        shared.take_drained(Duration::from_secs(100));
        assert_eq!(shared.pending_drained, 0);
        assert!(shared.pending_gaps.is_empty());
        assert_eq!(shared.pending_routine_program, 0);
    }
}
