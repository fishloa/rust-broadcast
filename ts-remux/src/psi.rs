//! Regenerated and rewritten sections, as pure functions over `dvb-si`'s typed tables.
//!
//! Nothing here frames a section by hand: every table is parsed with `dvb-si`, edited through its
//! public fields and serialised again, so the CRC is sealed by the library and the reserved bits of
//! the input survive.
//!
//! Spec: ITU-T H.222.0 clauses 2.4.4.3 (PAT), 2.4.4.8 (PMT), 2.4.4.7 (CAT); ETSI EN 300 468 clauses
//! 5.2.3 (SDT) and 5.2.4 (EIT); section length limits per `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/psi_section.md`.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use broadcast_core::error::LimitExceeded;
use broadcast_core::{Parse, Serialize};
use dvb_si::descriptors::any::DescriptorLoop;
use dvb_si::descriptors::ca;
use dvb_si::tables::SectionVersion;
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::eit::EitSection;
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::PmtSection;
use dvb_si::tables::psi_split::{
    CAT_SECTION_FIXED_BYTES, PAT_ENTRY_BYTES, PAT_SECTION_FIXED_BYTES, split_psi_loop,
};
use dvb_si::tables::sdt::{SdtKind, SdtSection, SdtService};
use mpeg_ts::descriptor_loop::DESCRIPTOR_HEADER_LEN;
use mpeg_ts::pid::{Pid, well_known};

use crate::pidwalk::{Finding, walk};

/// A table the typed model could not read or write back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unbuildable;

impl From<LimitExceeded> for Unbuildable {
    fn from(_: LimitExceeded) -> Self {
        Self
    }
}

/// The longest PSI or SDT section on the wire: `section_length` is at most 1021 plus its three
/// header bytes (ITU-T H.222.0 clause 2.4.4,
/// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/psi_section.md`).
pub(crate) const MAX_SECTION_BYTES: usize = 1024;

pub(crate) type PidMap = BTreeMap<Pid, Pid>;

pub(crate) fn mapped(map: &PidMap, wire: u16) -> u16 {
    map.get(&Pid::from_wire_masked(wire))
        .map_or(wire, |out| out.value())
}

/// The PIDs a PMT names: the PCR PID first, then every elementary PID, then those its descriptors
/// carry.
pub(crate) struct PmtPids {
    pub(crate) pcr: Pid,
    pub(crate) pids: Vec<Pid>,
    pub(crate) findings: Vec<Finding>,
}

pub(crate) fn pmt_pids(section: &[u8]) -> Result<PmtPids, Unbuildable> {
    let pmt = PmtSection::parse(section).map_err(|_| Unbuildable)?;
    let mut pids = Vec::new();
    let mut findings = Vec::new();
    let mut record = |p: u16| {
        pids.push(Pid::from_wire_masked(p));
        p
    };
    findings.extend(walk(pmt.program_info.raw(), &mut record).findings);
    for stream in &pmt.streams {
        record(stream.elementary_pid.value());
        findings.extend(walk(stream.es_info.raw(), &mut record).findings);
    }
    Ok(PmtPids {
        pcr: pmt.pcr_pid,
        pids,
        findings,
    })
}

pub(crate) fn program_number(section: &[u8]) -> Option<u16> {
    PmtSection::parse(section).ok().map(|p| p.program_number)
}

pub(crate) fn build_pmt(
    section: &[u8],
    out_programme: u16,
    version: u8,
    map: &PidMap,
) -> Result<Vec<u8>, Unbuildable> {
    let parsed = PmtSection::parse(section).map_err(|_| Unbuildable)?;
    let mut remap = |p: u16| mapped(map, p);
    let program_info = walk(parsed.program_info.raw(), &mut remap);
    let es_infos: Vec<_> = parsed
        .streams
        .iter()
        .map(|s| walk(s.es_info.raw(), &mut remap))
        .collect();
    let mut pmt = parsed.clone();
    pmt.program_number = out_programme;
    pmt.version_number = version;
    pmt.current_next_indicator = true;
    pmt.pcr_pid = Pid::from_wire_masked(mapped(map, parsed.pcr_pid.value()));
    pmt.program_info = DescriptorLoop::new(&program_info.bytes);
    for (stream, info) in pmt.streams.iter_mut().zip(&es_infos) {
        stream.elementary_pid = Pid::from_wire_masked(mapped(map, stream.elementary_pid.value()));
        stream.es_info = DescriptorLoop::new(&info.bytes);
    }
    pmt.try_to_bytes().map_err(|_| Unbuildable)
}

pub(crate) fn build_pat(
    transport_stream_id: u16,
    version: u8,
    programmes: &[(u16, Pid)],
    network_pid: Option<Pid>,
) -> Result<Vec<Vec<u8>>, Unbuildable> {
    let mut entries: Vec<PatEntry> = Vec::new();
    if let Some(nit) = network_pid {
        entries.push(PatEntry::new(0, nit));
    }
    entries.extend(programmes.iter().map(|(n, p)| PatEntry::new(*n, *p)));
    split_psi_loop(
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
            .map_err(|_| Unbuildable)
        },
    )
}

pub(crate) fn cat_pids(section: &[u8]) -> Vec<Pid> {
    let Ok(cat) = CatSection::parse(section) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    let mut record = |p: u16| {
        pids.push(Pid::from_wire_masked(p));
        p
    };
    walk(cat.descriptors.raw(), &mut record);
    pids
}

/// One CAT from the union of the descriptors of `parts` (each an input's CAT with its PID map),
/// each descriptor once. Split into in-cap sections when the union is long.
pub(crate) fn build_cat(
    parts: &[(&[Vec<u8>], &PidMap)],
    version: u8,
) -> Result<Option<Vec<Vec<u8>>>, Unbuildable> {
    let mut descriptors: Vec<Vec<u8>> = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for (sections, map) in parts {
        for section in *sections {
            let Ok(cat) = CatSection::parse(section) else {
                continue;
            };
            let walked = walk(cat.descriptors.raw(), &mut |p| mapped(map, p));
            for (tag, body) in DescriptorLoop::new(&walked.bytes).raw_tags() {
                let mut one = Vec::with_capacity(body.len() + DESCRIPTOR_HEADER_LEN);
                one.push(tag);
                one.push(u8::try_from(body.len()).map_err(|_| Unbuildable)?);
                one.extend_from_slice(body);
                if tag == ca::TAG && !seen.contains(&one) {
                    descriptors.push(one.clone());
                    seen.push(one);
                }
            }
        }
    }
    if descriptors.is_empty() {
        return Ok(None);
    }
    let views: Vec<&[u8]> = descriptors.iter().map(Vec::as_slice).collect();
    let sections = split_psi_loop(
        &views,
        CAT_SECTION_FIXED_BYTES,
        |descriptor| descriptor.len(),
        |slice, number, last| {
            let mut loop_bytes = Vec::new();
            for descriptor in slice {
                loop_bytes.extend_from_slice(descriptor);
            }
            CatSection::new(
                version,
                true,
                number,
                last,
                DescriptorLoop::new(&loop_bytes),
            )
            .try_to_bytes()
            .map_err(|_| Unbuildable)
        },
    )?;
    Ok(Some(sections))
}

/// The services of an SDT section as `(original_network_id, services)`.
pub(crate) fn sdt_services(section: &[u8]) -> Option<(u16, Vec<SdtService<'_>>)> {
    let sdt = SdtSection::parse(section).ok()?;
    (sdt.kind == SdtKind::Actual).then_some((sdt.original_network_id, sdt.services))
}

/// Pack `services` into SDT sections of at most [`MAX_SECTION_BYTES`].
pub(crate) fn build_sdt(
    transport_stream_id: u16,
    original_network_id: u16,
    version: u8,
    services: &[SdtService<'_>],
) -> Result<Vec<Vec<u8>>, Unbuildable> {
    let mut groups: Vec<Vec<SdtService<'_>>> = Vec::new();
    for service in services {
        let fits = |group: &Vec<SdtService<'_>>| {
            let mut probe = group.clone();
            probe.push(service.clone());
            section_for(
                transport_stream_id,
                original_network_id,
                version,
                0,
                0,
                probe,
            )
            .serialized_len()
                <= MAX_SECTION_BYTES
        };
        match groups.last_mut() {
            Some(group) if fits(group) => group.push(service.clone()),
            _ => groups.push(alloc::vec![service.clone()]),
        }
    }
    let last = u8::try_from(groups.len().saturating_sub(1)).map_err(|_| Unbuildable)?;
    groups
        .into_iter()
        .enumerate()
        .map(|(i, group)| {
            let number = u8::try_from(i).map_err(|_| Unbuildable)?;
            section_for(
                transport_stream_id,
                original_network_id,
                version,
                number,
                last,
                group,
            )
            .try_to_bytes()
            .map_err(|_| Unbuildable)
        })
        .collect()
}

fn section_for<'a>(
    transport_stream_id: u16,
    original_network_id: u16,
    version: u8,
    number: u8,
    last: u8,
    services: Vec<SdtService<'a>>,
) -> SdtSection<'a> {
    SdtSection::new(
        SdtKind::Actual,
        transport_stream_id,
        SectionVersion::new(version, true, number, last),
        original_network_id,
        services,
    )
}

/// An EIT section re-identified for the output.
pub(crate) fn rewrite_eit(
    section: &[u8],
    out_service: u16,
    transport_stream_id: u16,
    original_network_id: Option<u16>,
) -> Result<Vec<u8>, Unbuildable> {
    let mut eit = EitSection::parse(section).map_err(|_| Unbuildable)?;
    eit.service_id = out_service;
    eit.transport_stream_id = transport_stream_id;
    if let Some(onid) = original_network_id {
        eit.original_network_id = onid;
    }
    eit.try_to_bytes().map_err(|_| Unbuildable)
}

pub(crate) const PAT_PID: Pid = well_known::PAT;
pub(crate) const CAT_PID: Pid = well_known::CAT;
pub(crate) const NIT_PID: Pid = well_known::NIT;
pub(crate) const SDT_PID: Pid = well_known::SDT_BAT;
pub(crate) const EIT_PID: Pid = well_known::EIT;
pub(crate) const TIME_PID: Pid = well_known::TDT_TOT;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use dvb_si::descriptors::ca::CaDescriptor;
    use dvb_si::tables::pmt::{PmtStream, StreamType};

    fn pmt_with_ca(pcr: u16, es: u16, ecm: u16) -> Vec<u8> {
        let ca = CaDescriptor::new(0x0B00, Pid::from_const(ecm), &[])
            .try_to_bytes()
            .expect("ca");
        let stream = PmtStream::new(
            StreamType::from_u8(0x1B),
            Pid::from_const(es),
            DescriptorLoop::new(&ca),
        );
        PmtSection::new(
            0x0401,
            SectionVersion::new(3, true, 0, 0),
            Pid::from_const(pcr),
            DescriptorLoop::new(&ca),
            alloc::vec![stream],
        )
        .try_to_bytes()
        .expect("pmt")
    }

    #[test]
    fn a_pmt_is_rewritten_in_every_pid_field_and_renumbered() {
        let section = pmt_with_ca(0x0100, 0x0100, 0x0200);
        let mut map = PidMap::new();
        map.insert(Pid::from_const(0x0100), Pid::from_const(0x0300));
        map.insert(Pid::from_const(0x0200), Pid::from_const(0x0301));
        let out = build_pmt(&section, 7, 9, &map).expect("rebuilt");
        let parsed = PmtSection::parse(&out).expect("parses");
        assert_eq!(parsed.program_number, 7);
        assert_eq!(parsed.version_number, 9);
        assert_eq!(parsed.pcr_pid, Pid::from_const(0x0300));
        assert_eq!(parsed.streams[0].elementary_pid, Pid::from_const(0x0300));
        let named = pmt_pids(&out).expect("pids");
        assert_eq!(
            named.pids.iter().map(|p| p.value()).collect::<Vec<_>>(),
            alloc::vec![0x0301, 0x0300, 0x0301]
        );
        assert!(mpeg_ts::section::crc_ok(&out));
    }

    #[test]
    fn an_identity_map_changes_only_program_number_and_version() {
        let section = pmt_with_ca(0x0100, 0x0101, 0x0200);
        let out = build_pmt(&section, 0x0401, 3, &PidMap::new()).expect("rebuilt");
        assert_eq!(out, section, "a faithful regeneration is byte-exact");
    }

    #[test]
    fn the_pat_names_the_network_pid_only_when_asked() {
        let programmes = [(1, Pid::from_const(0x0100))];
        let with = build_pat(5, 0, &programmes, Some(NIT_PID)).expect("pat");
        let without = build_pat(5, 0, &programmes, None).expect("pat");
        assert_eq!(PatSection::parse(&with[0]).expect("p").entries.len(), 2);
        assert_eq!(PatSection::parse(&without[0]).expect("p").entries.len(), 1);
    }

    #[test]
    fn the_cat_is_the_union_of_ca_descriptors_each_once_with_pids_mapped() {
        let ca = |pid: u16| {
            CaDescriptor::new(0x0B00, Pid::from_const(pid), &[])
                .try_to_bytes()
                .expect("ca")
        };
        let one = CatSection::new(0, true, 0, 0, DescriptorLoop::new(&ca(0x0A28)))
            .try_to_bytes()
            .expect("cat");
        let mut map_a = PidMap::new();
        map_a.insert(Pid::from_const(0x0A28), Pid::from_const(0x0400));
        let mut map_b = PidMap::new();
        map_b.insert(Pid::from_const(0x0A28), Pid::from_const(0x0401));
        let sections = vec![one];
        let merged = build_cat(
            &[
                (&sections, &map_a),
                (&sections, &map_b),
                (&sections, &map_a),
            ],
            1,
        )
        .expect("built")
        .expect("some");
        let pids: Vec<u16> = CatSection::parse(&merged[0])
            .expect("parses")
            .ca_descriptors()
            .expect("ca")
            .iter()
            .map(|e| e.ca_pid.value())
            .collect();
        assert_eq!(pids, alloc::vec![0x0400, 0x0401]);
        assert_eq!(build_cat(&[], 0), Ok(None));
    }

    #[test]
    fn a_pat_with_more_than_one_sections_worth_of_programmes_is_split() {
        let programmes: Vec<(u16, Pid)> = (1..=260u16)
            .map(|n| (n, Pid::from_const(0x1000 + n)))
            .collect();
        let sections = build_pat(5, 0, &programmes, None).expect("pat");
        assert_eq!(sections.len(), 2);
        let parsed: Vec<PatSection> = sections
            .iter()
            .map(|bytes| PatSection::parse(bytes).expect("section"))
            .collect();
        assert_eq!(parsed[0].section_number, 0);
        assert_eq!(parsed[0].last_section_number, 1);
        assert_eq!(parsed[1].section_number, 1);
        assert_eq!(parsed[1].last_section_number, 1);
        let numbers: Vec<u16> = parsed
            .iter()
            .flat_map(|section| section.entries.iter().map(|entry| entry.program_number))
            .collect();
        assert_eq!(numbers, (1..=260u16).collect::<Vec<_>>());
    }
}
