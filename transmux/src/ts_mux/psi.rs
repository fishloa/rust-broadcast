use super::*;

/// Serialize a dvb-si section into TS-ready bytes with this crate's typed
/// buffer-cap error. PAT and PMT share this so the cap mapping lives once.
fn finish_psi(
    what: &'static str,
    result: core::result::Result<Vec<u8>, dvb_si::Error>,
) -> Result<Vec<u8>> {
    result.map_err(|error| match error {
        dvb_si::Error::LimitExceeded(exceeded) => {
            let Ok(cap) = usize::try_from(exceeded.limit) else {
                return Error::InvalidInput(what);
            };
            Error::BufferCapExceeded {
                what: exceeded.what,
                cap,
            }
        }
        _ => Error::InvalidInput(what),
    })
}

/// Build a PAT section (one program → `pmt_pid`) with its trailing CRC_32.
/// ISO/IEC 13818-1 §2.4.4.4.
pub(super) fn build_pat_section(pmt_pid: Pid) -> Result<Vec<u8>> {
    let pat = dvb_si::tables::pat::PatSection::new(
        1, // transport_stream_id
        0, // version_number
        true,
        0, // section_number
        0, // last_section_number
        alloc::vec![dvb_si::tables::pat::PatEntry::new(PROGRAM_NUMBER, pmt_pid)],
    );
    finish_psi("dvb-si PAT serialize", pat.try_to_bytes())
}

/// Build a PMT section listing every planned elementary stream, with its
/// trailing CRC_32. ISO/IEC 13818-1 §2.4.4.9.
///
/// Each ES's `ES_info` descriptor loop carries its already-merged
/// [`EsPlan::descriptors`] verbatim — every track kind, not only an opaque
/// [`EsKind::Data`] one, per the module doc's ES_info passthrough policy
/// (issue #775) — so a receiver can recover e.g. a DVB subtitling/teletext
/// descriptor (issue #576) or an audio track's language (issue #775) after a
/// re-mux. `program_info` stays empty (no program-level descriptors are
/// modelled).
#[cfg(test)]
pub(super) fn build_pmt_section(pcr_pid: Pid, plans: &[EsPlan], version: u8) -> Result<Vec<u8>> {
    let entries: Vec<PmtEntry> = plans.iter().map(PmtEntry::from_plan).collect();
    build_pmt_section_entries(pcr_pid, &entries, version)
}

/// One PMT elementary-stream entry: its `stream_type` byte, PID and verbatim
/// `ES_info` descriptor-loop bytes (ISO/IEC 13818-1 §2.4.4.9).
#[derive(Debug, Clone)]
pub(super) struct PmtEntry {
    pub(super) stream_type: u8,
    pub(super) pid: Pid,
    pub(super) descriptors: Vec<u8>,
}

impl PmtEntry {
    pub(super) fn from_plan(plan: &EsPlan) -> Self {
        Self {
            stream_type: plan.kind.stream_type(),
            pid: plan.pid,
            descriptors: plan.descriptors.clone(),
        }
    }
}

/// Build a PMT section from explicit entries (track plans plus any declared
/// component). `entries` keeps the order it is given.
pub(super) fn build_pmt_section_entries(
    pcr_pid: Pid,
    entries: &[PmtEntry],
    version: u8,
) -> Result<Vec<u8>> {
    let mut streams = Vec::with_capacity(entries.len());
    for entry in entries {
        let es_info = dvb_si::descriptors::any::DescriptorLoop::from(entry.descriptors.as_slice());
        streams.push(dvb_si::tables::pmt::PmtStream::new(
            dvb_si::tables::pmt::StreamType::from_u8(entry.stream_type),
            entry.pid,
            es_info,
        ));
    }
    let program_info = dvb_si::descriptors::any::DescriptorLoop::from(&[][..]);
    let pmt = dvb_si::tables::pmt::PmtSection::new(
        PROGRAM_NUMBER,
        dvb_si::tables::SectionVersion::new(version, true, 0, 0),
        pcr_pid,
        program_info,
        streams,
    );
    finish_psi("dvb-si PMT serialize", pmt.try_to_bytes())
}

/// Packetise one complete PSI section into 188-byte TS packets on `pid`.
/// A single PUSI packet with a `pointer_field = 0` prefix, 0xFF-stuffed
/// (all this crate's sections fit one packet); multi-packet continuation is
/// handled by the generic loop for safety. ISO/IEC 13818-1 §2.4.4.
pub(super) fn packetise_section(
    pid: Pid,
    section: &[u8],
    start_cc: u8,
) -> Vec<[u8; TS_PACKET_SIZE]> {
    SectionPacketiser::with_continuity(pid, ContinuityCounter::from_wire_masked(start_cc))
        .packetise(&[section])
}

/// Bytes of a packet's payload region an adaptation field costs: its
/// `adaptation_field_length` byte and the flags byte after it (§2.4.3.4).
pub(super) const AF_PAYLOAD_OVERHEAD: usize = 1 + 1;

/// Give the first packet of a section-carried elementary stream's batch the
/// adaptation-field `discontinuity_indicator` (§2.4.3.5).
///
/// The section packetiser emits payload-only packets, so the mark brings an
/// adaptation field of its own and the payload moves back by the length and
/// flags bytes that costs — possible while the first packet's `pointer_field`
/// plus `section_len` bytes leave that much trailing stuffing. A section that
/// fills the packet leaves no room, and the flag then rides an
/// adaptation-field-only packet written ahead of the batch instead (§2.4.3.3:
/// a packet with no payload does not advance the continuity counter).
pub(super) fn mark_section_packets(
    packets: &mut Vec<[u8; TS_PACKET_SIZE]>,
    pid: Pid,
    cc: u8,
    section_len: usize,
) {
    let Some(first) = packets.first_mut() else {
        return;
    };
    // `pointer_field` (1) + the section bytes this packet carries.
    let used = TS_HEADER_LEN + 1 + section_len.min(TS_PAYLOAD_CAPACITY - 1);
    if used + AF_PAYLOAD_OVERHEAD > TS_PACKET_SIZE {
        let mut marker = [STUFFING_BYTE; TS_PACKET_SIZE];
        write_discontinuity_only_packet(&mut marker, pid, cc);
        packets.insert(0, marker);
        return;
    }
    first.copy_within(TS_HEADER_LEN..used, AF_FLAGS_OFFSET + 1);
    first[CC_OFFSET] |= AF_CTRL_ADAPTATION;
    first[AF_LENGTH_OFFSET] = 1;
    let mut field = AdaptationField::new();
    field.discontinuity_indicator = true;
    field
        .serialize_into(&mut first[AF_FLAGS_OFFSET..])
        .expect("adaptation field fits the packet");
}
