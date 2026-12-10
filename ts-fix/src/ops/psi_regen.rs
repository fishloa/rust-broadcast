//! PAT regeneration operation.
//!
//! Rebuilds the Program Association Table (PAT) so the program table is
//! consistent with the Program Map Tables (PMTs) actually present in the
//! stream — independent of whether the original PAT is present or valid.
//!
//! # How it works (PMT scan is the authoritative source)
//!
//! A PAT maps `program_number → PMT PID`, but a corrupt or stripped PAT can't
//! be trusted to supply that mapping.  Instead, every PMT section (table_id
//! `0x02`, ISO/IEC 13818-1 §2.4.4.9) carries its own `program_number` in its
//! body and arrives on a known PID.  This op therefore *discovers* the mapping
//! by scanning sections:
//!
//! - Candidate PIDs (any non-PAT, non-null PID whose first section begins with
//!   the PMT `table_id`) are reassembled with [`mpeg_ts::ts::SectionReassembler`].
//! - Each completed section is parsed with [`dvb_si::tables::pmt::PmtSection`];
//!   on success the pair `(pmt.program_number → arriving PID)` is recorded.
//! - The regenerated PAT is built from THAT mapping (via the dvb-si
//!   [`PatSection`] builder + [`mpeg_ts::mux::SectionPacketiser`]), so even a
//!   destroyed PAT can be rebuilt as long as the PMTs are present.
//!
//! The original PAT is still observed as a *hint* for the `transport_stream_id`
//! and `network_PID` (neither is derivable from the PMTs), but the PMT scan is
//! authoritative for the program mapping. The original PAT is reassembled
//! across TS packets with [`mpeg_ts::ts::SectionReassembler`], so a
//! multi-packet PAT supplies its hints too.
//!
//! ## Unknown `transport_stream_id`
//!
//! While PAT slots exist but the original PAT has not parsed (it may still be
//! arriving across packets), nothing is emitted in position: the op does not
//! guess. Only when the original is unobservable does it fall back to
//! `transport_stream_id` 0, and only with programs to list: a stream with no
//! PAT slot at all (fully stripped, emitted early), or at end of stream when
//! PAT slots never parsed (corrupt PAT, emitted at flush). A program-less PAT
//! with an unknown `transport_stream_id` is never emitted.
//!
//! # Emit position (in-position, not at flush)
//!
//! The regenerated PAT replaces the original PAT **in position**:
//!
//! - Each incoming PAT repetition is replaced by the regenerated PAT section
//!   set built from the PMT-derived mapping, *once the mapping is known*. A
//!   PUSI that clearly starts a later section does not emit another set; a
//!   damaged first packet still does, so a bad slot cannot lose a repetition.
//! - If the stream has **no** PAT packets at all (fully stripped), the
//!   regenerated PAT is emitted once early — as soon as the mapping is first
//!   resolved.
//!
//! ## Single-pass limitation
//!
//! This op is single-pass and streaming.  PAT slots that arrive **before** the
//! first PMT section has been seen cannot be replaced (the mapping is not yet
//! known) and are dropped; the regenerated PAT then appears at the first PAT
//! slot following the PMT, or — if the PAT was stripped — immediately after the
//! mapping resolves.  In practice broadcast muxes cycle the PAT ahead of and
//! alongside the PMTs, so at least one PAT slot follows the PMT.
//!
//! # No surviving PMT (e.g. `--keep-pids` that drops every PMT)
//!
//! A PAT slot seen and no PMT section ever *seen* means the mapping is
//! genuinely empty. (A PMT that began but failed to reassemble or parse is a
//! parse failure, not an empty mapping: no PAT is emitted then.)
//! The op then emits, at end of stream, a **program-less PAT** (ITU-T H.222.0
//! (08/2023) Table 2-30, PDF p. 76 (printed p. 54; verified on the rendered page): the program loop `N` is unconstrained and
//! `network_PID` is optional) carrying the original `transport_stream_id` and
//! any `network_PID` entry, instead of silently dropping the PAT. It never
//! lists a PMT PID that is not in the output. Tradeoff: this is emitted at
//! flush, not in position (the op is single-pass and cannot know a PMT will not
//! follow); a stream with no PAT slot and no PMT still gets no PAT.
//!
//! # Spec
//!
//! ISO/IEC 13818-1 (= ITU-T H.222.0) §2.4.4.4 (PAT) / §2.4.4.9 (PMT).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use mpeg_ts::pid::Pid;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::WireError;
use broadcast_core::traits::{Parse, Serialize};
use dvb_si::tables::pat::{self, PatEntry, PatSection};
use dvb_si::tables::pmt::{self, PmtSection};
use dvb_si::tables::psi_split::{PAT_ENTRY_BYTES, PAT_SECTION_FIXED_BYTES, split_psi_loop};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::ts::{SectionReassembler, TS_PACKET_SIZE, TsHeader, extract_ts_payload};

use crate::ops::{Op, StreamModel};

/// PAT well-known PID (ISO/IEC 13818-1 §2.4.4.4).
const PAT_PID: Pid = Pid::from_const(0x0000);
/// Null-packet PID (ISO/IEC 13818-1 §2.4.1).
const NULL_PID: Pid = Pid::from_const(0x1FFF);

/// Mask of the 5 high PID bits in a TS packet header's second byte
/// (ISO/IEC 13818-1 §2.4.3.2).
const TS_PID_HIGH_MASK: u8 = 0x1F;
/// Shift of those 5 high PID bits above the low byte.
const TS_PID_HIGH_SHIFT: u16 = 8;
/// Byte offset of the low byte of the 13-bit PID.
const TS_PID_LOW_OFFSET: usize = 2;
/// Byte offset of `section_number` in a long-form section.
const SECTION_NUMBER_OFFSET: usize = 6;
/// CRC-32 trailer of a long PSI section.
const PSI_CRC_LEN: usize = 4;
/// `version_number` is 5 bits (ISO/IEC 13818-1 §2.4.4.9), so it wraps here.
const VERSION_NUMBER_WRAP: u8 = 32;

// ── The operation ──────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct PmtProbe {
    version: u8,
    content_crc: u32,
}

/// PAT regeneration operation.
///
/// Discovers the program → PMT-PID mapping by scanning PMT sections, then
/// emits a freshly-built PAT in the position of the original PAT packets.
pub(crate) struct PsiRegenOp {
    /// Authoritative mapping: program_number → PMT PID, derived from parsed PMT
    /// sections (each PMT carries its own program_number in its body).
    pmt_programs: BTreeMap<u16, Pid>,
    /// Per-PID section reassemblers for candidate PMT PIDs.
    pmt_reasm: BTreeMap<Pid, SectionReassembler>,
    /// Per-PID cache of the last PMT content probed against the PSI cap.
    pmt_probes: BTreeMap<(Pid, u16), PmtProbe>,
    /// transport_stream_id hint, copied from the original PAT once a complete
    /// PAT section has parsed. Not derivable from PMTs. `None` means the
    /// original PAT has not (yet) been observed; see the module docs for what
    /// the op does then (it never silently invents one when a PAT slot exists).
    transport_stream_id: Option<u16>,
    /// Section reassembler for the original PAT (PID 0x0000), so a PAT that
    /// spans several TS packets is parsed as one section, not per packet.
    pat_reasm: SectionReassembler,
    /// network_pid hint (the PAT entry with `program_number == 0`,
    /// ISO/IEC 13818-1 §2.4.4.4), copied from the original PAT if one carries
    /// one. Not derivable from PMTs, so a regenerated PAT would otherwise
    /// silently drop this entry.
    network_pid: Option<Pid>,
    /// Whether an original PAT section has already been successfully parsed
    /// for hints — guards against re-parsing every single PAT slot forever
    /// when the original PAT genuinely carries no network_pid entry.
    pat_hints_observed: bool,
    /// Whether any PAT slot (PID 0x0000) has been seen.  If so we replace slots
    /// in-position; if not (fully stripped) we early-emit on PMT-cycle wrap.
    seen_pat_slot: bool,
    /// Whether a regenerated PAT has already been emitted (so the stripped-PAT
    /// early-emit path fires at most once).
    emitted_pat: bool,
    /// Persistent packetiser for the regenerated PAT (PID 0x0000): reused
    /// across every emission so `continuity_counter` increments normally
    /// instead of restarting at 0 on each PAT slot.
    pat_packetiser: SectionPacketiser,
    /// 5-bit `version_number` of the last-built PAT section (ISO/IEC 13818-1
    /// §2.4.4.4): bumped only when the discovered mapping actually changes,
    /// not on every re-emission of an unchanged mapping.
    version_number: u8,
    /// The program-number→PID entries of the last PAT actually built, used to
    /// detect a real mapping change and decide whether to bump
    /// `version_number`. `None` before the first build.
    last_entries: Option<Vec<PatEntry>>,
}

impl PsiRegenOp {
    pub(crate) fn new() -> Self {
        Self {
            pmt_programs: BTreeMap::new(),
            pmt_reasm: BTreeMap::new(),
            pmt_probes: BTreeMap::new(),
            transport_stream_id: None,
            pat_reasm: SectionReassembler::default(),
            network_pid: None,
            pat_hints_observed: false,
            seen_pat_slot: false,
            emitted_pat: false,
            pat_packetiser: SectionPacketiser::new(PAT_PID),
            version_number: 0,
            last_entries: None,
        }
    }

    /// Extract payload and PUSI from a raw 188-byte packet, or `None` if it has no payload.
    fn ts_payload_and_pusi(packet: &[u8]) -> Option<(&[u8], bool)> {
        let header = TsHeader::parse(&packet[..4]).ok()?;
        let payload = extract_ts_payload(packet)?;
        Some((payload, header.pusi))
    }

    /// Extract the PID from a TS packet header (bytes 1-2).
    fn pid_from_packet(packet: &[u8]) -> Pid {
        Pid::from_wire_masked(
            (((packet[1] & TS_PID_HIGH_MASK) as u16) << TS_PID_HIGH_SHIFT)
                | packet[TS_PID_LOW_OFFSET] as u16,
        )
    }

    /// The `table_id` a PUSI section payload begins with, if any.
    ///
    /// On a PUSI packet, `payload[0]` is the pointer_field; the section's
    /// `table_id` is the byte immediately after it.
    fn pusi_table_id(payload: &[u8]) -> Option<u8> {
        let pointer = *payload.first()? as usize;
        payload.get(1 + pointer).copied()
    }

    /// True unless this PUSI clearly starts a later section of a PAT set.
    ///
    /// A damaged first packet is still a repetition and must be replaced;
    /// only an unmistakable `section_number != 0` means another packet in the
    /// same set should follow.
    fn pat_repetition_starts(payload: &[u8]) -> bool {
        let pointer = payload.first().copied().unwrap_or(0) as usize;
        let start = 1 + pointer;
        if payload.get(start) != Some(&pat::TABLE_ID) {
            return true;
        }
        payload.get(start + SECTION_NUMBER_OFFSET) == Some(&0)
    }

    /// Observe the original PAT only to capture hints not derivable from the
    /// PMT scan: the `transport_stream_id` and the `network_pid` entry
    /// (`program_number == 0`, ISO/IEC 13818-1 §2.4.4.4).
    fn observe_pat_hints(&mut self, payload: &[u8], pusi: bool) {
        if self.pat_hints_observed {
            return;
        }
        // Reassemble across packets: a PAT with many programs spans several
        // TS packets and does not parse from any single one.
        self.pat_reasm.feed(payload, pusi);
        while let Some(section) = self.pat_reasm.pop_section() {
            if let Ok(pat) = PatSection::parse(&section) {
                self.transport_stream_id = Some(pat.transport_stream_id);
                self.network_pid = pat
                    .entries
                    .iter()
                    .find(|e| e.program_number == dvb_si::tables::pat::PROGRAM_NUMBER_NIT)
                    .map(|e| e.pid);
                self.pat_hints_observed = true;
                break;
            }
        }
    }

    fn report_pmt_refusal(
        &mut self,
        exceeded: broadcast_core::error::LimitExceeded,
        model: &mut StreamModel,
    ) {
        model.reports.push(
            Damage::new(
                DamageKind::MetadataUninterpreted,
                Severity::Informational,
                "PMT section over the H.222.0 PSI cap: forwarded unchanged",
            )
            .with_cause(WireError::LimitExceeded(exceeded)),
        );
    }

    /// Feed a candidate PID's payload into its reassembler and record any PMT.
    ///
    /// Returns `true` if a PMT was parsed for a `program_number` already in the
    /// map — i.e. the PMT cycle has wrapped, signalling that the mapping is
    /// complete (every program's PMT has been seen at least once).
    fn scan_pmt(&mut self, pid: Pid, payload: &[u8], pusi: bool, model: &mut StreamModel) -> bool {
        // Only start tracking a PID once we see a section beginning with the PMT
        // table_id (bounds memory: we don't reassemble every PID in the mux).
        let reasm = match self.pmt_reasm.entry(pid) {
            alloc::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            alloc::collections::btree_map::Entry::Vacant(slot) => {
                if !pusi {
                    return false;
                }
                match Self::pusi_table_id(payload) {
                    Some(tid) if tid == pmt::TABLE_ID => {}
                    _ => return false,
                }
                slot.insert(SectionReassembler::default())
            }
        };
        reasm.feed(payload, pusi);

        let mut cycle_wrapped = false;
        let mut refused = None;
        while let Some(section) = reasm.pop_section() {
            if let Ok(p) = PmtSection::parse(&section) {
                let probe_key = (pid, p.program_number);
                let content_crc =
                    broadcast_common::crc32_mpeg2::compute(&section[..section.len() - PSI_CRC_LEN]);
                let changed = self.pmt_probes.get(&probe_key).is_none_or(|probe| {
                    probe.version != p.version_number || probe.content_crc != content_crc
                });
                if changed {
                    let refusal = match p.try_to_bytes() {
                        Err(dvb_si::Error::LimitExceeded(exceeded)) => Some(exceeded),
                        _ => None,
                    };
                    self.pmt_probes.insert(
                        probe_key,
                        PmtProbe {
                            version: p.version_number,
                            content_crc,
                        },
                    );
                    if let Some(exceeded) = refusal {
                        refused = Some(exceeded);
                    }
                }
                // (program_number from the PMT body → the PID it arrived on).
                let prev = self.pmt_programs.insert(p.program_number, pid);
                if prev.is_some() {
                    cycle_wrapped = true;
                }
            }
        }
        if let Some(exceeded) = refused {
            self.report_pmt_refusal(exceeded, model);
        }
        cycle_wrapped
    }

    /// Build the PAT entries for the current mapping: the PMT-derived
    /// program entries plus the original PAT's `network_pid` entry
    /// (`program_number == 0`), if one was observed — ISO/IEC 13818-1
    /// §2.4.4.4. Returns `None` if no programs have been discovered yet,
    /// unless `allow_empty` (end of stream, a PAT slot seen, and no PMT
    /// candidate left unresolved) in which case a program-less PAT — the loop
    /// count `N` of Table 2-30 is unconstrained — is built.
    fn current_entries(&self, allow_empty: bool) -> Option<Vec<PatEntry>> {
        if self.pmt_programs.is_empty() && !allow_empty {
            return None;
        }

        let mut entries: Vec<PatEntry> = Vec::with_capacity(self.pmt_programs.len() + 1);
        if let Some(pid) = self.network_pid {
            entries.push(PatEntry::new(dvb_si::tables::pat::PROGRAM_NUMBER_NIT, pid));
        }
        entries.extend(
            self.pmt_programs
                .iter()
                .map(|(&program_number, &pmt_pid)| PatEntry::new(program_number, pmt_pid)),
        );
        Some(entries)
    }

    /// Build the regenerated PAT sections from the PMT-derived mapping,
    /// splitting a program list too long for one section (§2.4.4.4). Bumps
    /// `version_number` (mod 32) only when the entries actually differ from
    /// the last mapping built — not on every re-emission.
    ///
    /// Returns `None` when there is nothing trustworthy to emit: no programs
    /// discovered yet (and `!allow_empty`), or the `transport_stream_id` is
    /// unknown while PAT slots exist and this is not the end-of-stream
    /// `final_flush` (the original PAT may simply still be arriving across
    /// packets). The 0 fallback applies only when the original PAT is
    /// unobservable: no PAT slot at all (stripped), or `final_flush` with
    /// programs to list but a PAT that never parsed. A program-less PAT with an
    /// unknown `transport_stream_id` is never emitted.
    fn rebuild_pat(
        &mut self,
        allow_empty: bool,
        final_flush: bool,
    ) -> Result<Option<Vec<Vec<u8>>>, dvb_si::Error> {
        let transport_stream_id = match self.transport_stream_id {
            Some(id) => id,
            None if self.seen_pat_slot && !final_flush => return Ok(None),
            None if self.pmt_programs.is_empty() => return Ok(None),
            None => 0,
        };
        let entries = match self.current_entries(allow_empty) {
            Some(entries) => entries,
            None => return Ok(None),
        };

        let version = if self.last_entries.as_ref() == Some(&entries) {
            self.version_number
        } else if self.last_entries.is_some() {
            (self.version_number + 1) % VERSION_NUMBER_WRAP
        } else {
            self.version_number
        };

        let sections = split_psi_loop(
            &entries,
            PAT_SECTION_FIXED_BYTES,
            |_| PAT_ENTRY_BYTES,
            |slice, number, last| {
                PatSection::new(
                    transport_stream_id,
                    version,
                    true,
                    number,
                    last,
                    slice.to_vec(),
                )
                .try_to_bytes()
            },
        )?;
        self.version_number = version;
        self.last_entries = Some(entries);
        Ok(Some(sections))
    }

    /// Emit the regenerated PAT (packetised onto PID 0x0000), if a mapping
    /// exists. Every section of a split PAT is carried. Reuses
    /// `self.pat_packetiser` so `continuity_counter` increments across every
    /// emission instead of restarting at 0.
    fn emit_regen_pat(
        &mut self,
        out: &mut dyn FnMut(&[u8]),
        allow_empty: bool,
        final_flush: bool,
        model: &mut StreamModel,
    ) {
        match self.rebuild_pat(allow_empty, final_flush) {
            Ok(Some(sections)) => {
                let views: alloc::vec::Vec<&[u8]> = sections.iter().map(Vec::as_slice).collect();
                for pkt in self.pat_packetiser.packetise(&views) {
                    out(&pkt);
                }
                self.emitted_pat = true;
            }
            Ok(None) => {}
            Err(dvb_si::Error::LimitExceeded(exceeded)) => model.reports.push(
                Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    "regenerated PAT exceeds the section-count limit: not emitted",
                )
                .with_cause(WireError::LimitExceeded(exceeded)),
            ),
            Err(_) => model.reports.push(Damage::new(
                DamageKind::MetadataUninterpreted,
                Severity::Informational,
                "regenerated PAT could not be built: not emitted",
            )),
        }
    }
}

impl Op for PsiRegenOp {
    fn process(&mut self, packet: &[u8], model: &mut StreamModel, out: &mut dyn FnMut(&[u8])) {
        if packet.len() != TS_PACKET_SIZE {
            // Should not happen (engine validated), but be safe.
            out(packet);
            return;
        }

        let pid = Self::pid_from_packet(packet);

        // PAT slot: observe hints from every packet, but emit one regenerated
        // section set per repetition (the packet whose PUSI starts section 0).
        // A slot before the first PMT has no mapping and is dropped; the next
        // repetition carries the full mapping.
        if pid == PAT_PID {
            self.seen_pat_slot = true;
            if let Some((payload, pusi)) = Self::ts_payload_and_pusi(packet) {
                self.observe_pat_hints(payload, pusi);
                if pusi && Self::pat_repetition_starts(payload) {
                    self.emit_regen_pat(out, false, false, model);
                }
            }
            return;
        }

        // Null packets pass through untouched (not a PMT candidate).
        if pid == NULL_PID {
            out(packet);
            return;
        }

        // Scan this PID for PMT sections (authoritative mapping source).
        if let Some((payload, pusi)) = Self::ts_payload_and_pusi(packet) {
            let cycle_wrapped = self.scan_pmt(pid, payload, pusi, model);
            // Stripped-PAT early-emit: when the stream carries NO PAT slot to
            // replace, emit the regenerated PAT as soon as the PMT cycle wraps
            // (every program's PMT has been seen → mapping complete), before
            // forwarding this packet so the PAT precedes the following data.
            if !self.seen_pat_slot && !self.emitted_pat && cycle_wrapped {
                self.emit_regen_pat(out, false, false, model);
            }
        }

        // Pass through the original non-PAT packet.
        out(packet);
    }

    fn flush(&mut self, model: &mut StreamModel, out: &mut dyn FnMut(&[u8])) {
        // Fallback: if a mapping was discovered but no PAT was ever emitted
        // (e.g. the stream was stripped and the PMT cycle never wrapped within
        // the capture), emit one now so the regenerated PAT is never lost.
        //
        // If the stream carried PAT slots but no PMT ever survived (e.g. a PID
        // filter dropped every PMT), the PAT is regenerated as a program-less
        // PAT (plus the original network_PID entry, if any) rather than
        // dropped: Table 2-30's program loop may be empty, so a PAT that lists
        // exactly the PMTs present is valid and downstream demuxers keep a PAT.
        //
        // A PMT candidate that began but never parsed (`pmt_reasm` non-empty
        // while no program resolved) is a parse failure, not "no programs":
        // claiming an empty program loop would be wrong, so nothing is emitted.
        if !self.emitted_pat {
            let allow_empty = self.seen_pat_slot && self.pmt_reasm.is_empty();
            self.emit_regen_pat(out, allow_empty, true, model);
        }
    }
}
