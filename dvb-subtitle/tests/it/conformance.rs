//! `conformance()`: EN 300 743 shall rules reported as
//! `broadcast_core::damage::Damage`. Each `reports_<rule>` test starts from a
//! real fixture segment, mutates exactly one field, and checks the exact
//! `what` and severity; the unmutated segment must not report that rule.

use std::collections::BTreeMap;

use broadcast_core::damage::{Damage, Severity};
use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    AnySegment, ClutDefinitionSegment, ClutEntry, DisparityShiftInterval,
    DisparityShiftUpdateSequence, DisparitySignallingSegment, DisplayDefinitionSegment,
    DisplayWindow, ObjectDataPayload, PageCompositionSegment, PageRegionEntry, PageState,
    PesDataField, PixelDataSubBlock, RegionCompositionSegment, RegionDepth,
    RegionLevelOfCompatibility,
};

use super::fixture_subtitle::{CAPTURES, fixture_segment, subtitle_pes_of};

const PCS: u8 = 0x10;
const RCS: u8 = 0x11;
const CDS: u8 = 0x12;
const ODS: u8 = 0x13;
const DDS: u8 = 0x14;
const DSS: u8 = 0x15;
const EDS: u8 = 0x80;
const ACS: u8 = 0x16;

const PES_STREAM_ID_RULE: &str = "pes_data_field: subtitle_stream_id shall be 0x00 (Table 3)";
const PES_END_MARKER_RULE: &str =
    "pes_data_field: end_of_PES_data_field_marker shall be 0xFF (Table 3)";
const PES_TRUNCATED_SEGMENT_RULE: &str =
    "pes_data_field: segment_length runs past the end of the field (Table 3)";
const DDS_DIMENSION_RULE: &str =
    "display_definition: display_width and display_height shall be in 0..4095 (Table 8)";
const DDS_WINDOW_ORDER_RULE: &str =
    "display_definition: display window minimum shall not exceed its maximum (Table 8)";
const DDS_WINDOW_BOUNDS_RULE: &str =
    "display_definition: display window shall lie inside the display (Table 8)";
const DDS_TRAILING_RULE: &str =
    "display_definition: extra bytes after the fixed fields, kept verbatim (Table 8)";
const PCS_REGION_ADDRESS_RULE: &str =
    "page_composition: region address shall lie inside the display (§7.2.2, Table 9)";
const PCS_REGION_ID_RULE: &str =
    "page_composition: region_id shall be unique within the page (Table 9)";
const PCS_TRAILING_RULE: &str =
    "page_composition: trailing partial region entry, kept verbatim (Table 9)";
const PCS_PAGE_STATE_RULE: &str = "page_composition: reserved page_state (Table 10)";
const RCS_REGION_SIZE_RULE: &str =
    "region_composition: region_width and region_height shall be at least 1 (Table 11)";
const RCS_OBJECT_POSITION_RULE: &str =
    "region_composition: object position shall lie inside the region (Table 11)";
const RCS_COMPATIBILITY_RULE: &str =
    "region_composition: region_level_of_compatibility shall not exceed region_depth (Table 12)";
const RCS_RESERVED_VALUE_RULE: &str =
    "region_composition: reserved region_level_of_compatibility or region_depth (Tables 12, 13)";
const RCS_TRAILING_RULE: &str =
    "region_composition: trailing partial object entry, kept verbatim (Table 11)";
const RCS_RESERVED_OBJECT_RULE: &str =
    "region_composition: reserved object_type or object_provider_flag (Tables 14, 15)";
const CDS_ENTRY_FLAG_RULE: &str =
    "clut_definition: CLUT entry shall set exactly one of the 2/4/8-bit flags (Table 16)";
const CDS_ENTRY_NONE_FLAG_RULE: &str =
    "clut_definition: CLUT entry shall set at least one of the 2/4/8-bit flags (Table 16)";
const CDS_2BIT_ID_RANGE_RULE: &str =
    "clut_definition: 2-bit entry id shall be within the 2-bit code range 0..=3 (Table 16)";
const CDS_4BIT_ID_RANGE_RULE: &str =
    "clut_definition: 4-bit entry id shall be within the 4-bit code range 0..=15 (Table 16)";
const CDS_TRAILING_RULE: &str =
    "clut_definition: trailing bytes after the last whole entry, kept verbatim (Table 16)";
const ODS_CODING_METHOD_RULE: &str =
    "object_data: reserved object_coding_method, raw payload kept (Table 18)";
const ODS_RESERVED_RUN_RULE: &str =
    "object_data: 8-bit coloured run_length shall not be less than three (Table 26)";
const ODS_STUFFING_RULE: &str =
    "object_data: stuffing_length should be zero or one, extra bytes kept verbatim (Table 18)";
const DSS_DIVISION_PERIOD_RULE: &str =
    "disparity_signalling: division_period_count shall be at least 1 (Table 30)";
const DSS_INTERVAL_COUNT_RULE: &str =
    "disparity_signalling: interval_count shall be at least 1 (Table 30)";
const DSS_INTERVAL_DURATION_RULE: &str =
    "disparity_signalling: interval_duration shall be at least 1 (Table 30)";
const DSS_TRAILING_RULE: &str =
    "disparity_signalling: trailing partial region, kept verbatim (Table 29)";
const ACS_TRAILING_RULE: &str =
    "alternative_clut: trailing partial entry, kept verbatim (Table 31)";
const ACS_RESERVED_VALUE_RULE: &str = "alternative_clut: reserved colour_component_type or dynamic_range_and_colour_gamut (Tables 32, 34)";
const EDS_LENGTH_RULE: &str = "end_of_display_set: segment_length shall be zero (Table 28)";
const UNKNOWN_SEGMENT_RULE: &str = "segment: segment type not supported, kept verbatim (Table 7)";

/// A value that yields a segment view: an `AnySegment` itself, or an
/// [`Owned`] PES field that parses its segment on each call.
trait Seg {
    fn seg(&self) -> AnySegment<'_>;
}

impl Seg for AnySegment<'_> {
    fn seg(&self) -> AnySegment<'_> {
        self.clone()
    }
}

impl Seg for Owned {
    fn seg(&self) -> AnySegment<'_> {
        self.segment()
    }
}

fn findings(seg: &impl Seg) -> Vec<Damage> {
    let mut out = Vec::new();
    seg.seg().conformance(&mut out);
    out
}

fn whats(field: &PesDataField<'_>) -> Vec<Damage> {
    let mut out = Vec::new();
    field.conformance(&mut out);
    out
}

fn pes_of(raw: &[u8]) -> Vec<u8> {
    let mut f = vec![0x20, 0x00];
    f.extend_from_slice(raw);
    f.push(0xFF);
    f
}

/// One parsed segment, owning the PES field bytes it was parsed from.
struct Owned {
    pes: Vec<u8>,
}

impl Owned {
    /// The serialized bytes of the one segment this field carries.
    fn segment_bytes(&self) -> Vec<u8> {
        match self.segment() {
            AnySegment::ClutDefinition(c) => c.try_to_bytes().unwrap(),
            AnySegment::ObjectData(o) => o.try_to_bytes().unwrap(),
            AnySegment::DisplayDefinition(d) => d.try_to_bytes().unwrap(),
            AnySegment::DisparitySignalling(d) => d.try_to_bytes().unwrap(),
            other => panic!("no serializer selected for {}", other.name()),
        }
    }

    fn segment(&self) -> AnySegment<'_> {
        let parsed = PesDataField::parse(&self.pes).unwrap();
        let seg = parsed.segments.into_iter().next().unwrap();
        assert!(
            !matches!(
                seg,
                AnySegment::Malformed { .. } | AnySegment::Unknown { .. }
            ),
            "segment must parse: {seg:?}"
        );
        seg
    }
}

fn parse_segment(raw: &[u8]) -> Owned {
    Owned { pes: pes_of(raw) }
}

fn assert_reports(seg: &impl Seg, what: &str, severity: Severity) {
    let found: Vec<_> = findings(seg)
        .into_iter()
        .filter(|d| d.what() == what)
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected exactly one {what:?}, got {found:?}"
    );
    assert_eq!(found[0].severity(), severity, "{what}");
}

fn assert_clean_of(seg: &impl Seg, what: &str) {
    assert!(
        findings(seg).iter().all(|d| d.what() != what),
        "unmutated segment must not report {what:?}: {:?}",
        findings(seg)
    );
}

fn rebuild_body(raw: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = raw[..6].to_vec();
    out[4..6].copy_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Parse a fixture segment as `T`, apply `f`, re-serialize, and parse the
/// result back into an `AnySegment` for `conformance()`.
fn mutate<
    T: for<'a> Parse<'a, Error = dvb_subtitle::Error> + Serialize<Error = dvb_subtitle::Error> + Clone,
>(
    segment_type: u8,
    f: impl FnOnce(&mut T),
) -> (Owned, Owned) {
    let raw = fixture_segment(segment_type).expect("fixture segment");
    let clean: T = T::parse(&raw).expect("fixture segment parses");
    let clean_any = parse_segment(&raw);
    let mut changed = clean;
    f(&mut changed);
    let bytes = changed.try_to_bytes().expect("mutated segment serializes");
    (clean_any, parse_segment(&bytes))
}

#[test]
fn clean_fixture_pes_report_nothing_or_only_listed_rules() {
    const LISTED: &[&str] = &[
        PES_STREAM_ID_RULE,
        PES_END_MARKER_RULE,
        PES_TRUNCATED_SEGMENT_RULE,
        DDS_DIMENSION_RULE,
        DDS_WINDOW_ORDER_RULE,
        DDS_WINDOW_BOUNDS_RULE,
        DDS_TRAILING_RULE,
        PCS_REGION_ADDRESS_RULE,
        PCS_REGION_ID_RULE,
        PCS_TRAILING_RULE,
        PCS_PAGE_STATE_RULE,
        RCS_REGION_SIZE_RULE,
        RCS_OBJECT_POSITION_RULE,
        RCS_COMPATIBILITY_RULE,
        RCS_RESERVED_VALUE_RULE,
        RCS_TRAILING_RULE,
        RCS_RESERVED_OBJECT_RULE,
        CDS_ENTRY_FLAG_RULE,
        CDS_ENTRY_NONE_FLAG_RULE,
        CDS_2BIT_ID_RANGE_RULE,
        CDS_4BIT_ID_RANGE_RULE,
        CDS_TRAILING_RULE,
        ODS_CODING_METHOD_RULE,
        ODS_RESERVED_RUN_RULE,
        ODS_STUFFING_RULE,
        DSS_DIVISION_PERIOD_RULE,
        DSS_INTERVAL_COUNT_RULE,
        DSS_INTERVAL_DURATION_RULE,
        DSS_TRAILING_RULE,
        ACS_TRAILING_RULE,
        ACS_RESERVED_VALUE_RULE,
        EDS_LENGTH_RULE,
        UNKNOWN_SEGMENT_RULE,
        "segment: recognised segment type failed its typed parse, kept verbatim",
    ];
    let mut counts: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    let mut total = 0usize;
    let mut fields = 0usize;
    for &(path, pids) in CAPTURES {
        for &pid in pids {
            for (index, (_, payload)) in subtitle_pes_of(path, pid).into_iter().enumerate() {
                fields += 1;
                let field = PesDataField::parse(&payload).unwrap();
                if field.end_of_pes_data_field_marker != Some(0xFF) {
                    let tail = &payload[payload.len().saturating_sub(4)..];
                    eprintln!(
                        "end marker: {path} pid {pid:#06X} PES {index}: marker {:?}, truncated {}, tail {:02X?}",
                        field.end_of_pes_data_field_marker, field.truncated_segment, tail
                    );
                }
                for d in whats(&field) {
                    total += 1;
                    assert!(LISTED.contains(&d.what()), "unlisted rule: {}", d.what());
                    let entry = counts.entry(d.what()).or_default();
                    entry.0 += 1;
                    if d.severity() == Severity::Degraded {
                        entry.1 += 1;
                    }
                }
            }
        }
    }
    eprintln!("conformance: {total} findings over {fields} PES data fields");
    for (what, (n, degraded)) in &counts {
        eprintln!("  {n} ({degraded} degraded) {what}");
    }
}

#[test]
fn trailing_partial_entry_round_trips_and_reports() {
    let raw = fixture_segment(PCS).expect("PCS in a capture");
    let mut with_extra = raw.clone();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    let ds: Vec<_> = whats(&parsed)
        .into_iter()
        .filter(|d| d.what().contains("page_composition"))
        .collect();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].what(), PCS_TRAILING_RULE);
    assert_eq!(ds[0].severity(), Severity::Degraded);
}

#[test]
fn eds_with_body_round_trips_and_reports() {
    let raw = fixture_segment(EDS).expect("EDS in a capture");
    let bytes = rebuild_body(&raw, &[0xAA, 0xBB]);
    let field_bytes = pes_of(&bytes);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert!(matches!(parsed.segments[0], AnySegment::EndOfDisplaySet(_)));
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    let d = findings(&parsed.segments[0]);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].what(), EDS_LENGTH_RULE);
    assert_eq!(d[0].severity(), Severity::Informational);
}

#[test]
fn missing_end_marker_round_trips_and_reports() {
    let raw = fixture_segment(EDS).expect("EDS in a capture");
    let mut f = vec![0x20, 0x00];
    f.extend_from_slice(&raw);
    let parsed = PesDataField::parse(&f).unwrap();
    assert_eq!(parsed.end_of_pes_data_field_marker, None);
    assert_eq!(parsed.try_to_bytes().unwrap(), f);
    let ds = whats(&parsed);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].what(), PES_END_MARKER_RULE);
    assert_eq!(ds[0].severity(), Severity::Informational);

    let mut g = f.clone();
    g.push(0xFE);
    let parsed = PesDataField::parse(&g).unwrap();
    assert_eq!(parsed.end_of_pes_data_field_marker, Some(0xFE));
    assert_eq!(parsed.try_to_bytes().unwrap(), g);
    let ds = whats(&parsed);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].what(), PES_END_MARKER_RULE);
    assert_eq!(ds[0].severity(), Severity::Informational);

    g.pop();
    g.push(0xFF);
    let parsed = PesDataField::parse(&g).unwrap();
    assert!(whats(&parsed).is_empty(), "{:?}", whats(&parsed));
}

#[test]
fn reports_truncated_segment() {
    // A clean fixture PES field: its last segment's segment_length is
    // increased by 1 (the end marker dropped) so it runs one byte past the
    // end of the field.
    let payload = super::fixture_subtitle::TNT_5W_PES
        .get_or_init(|| {
            let (path, pids) = super::fixture_subtitle::TNT_5W;
            pids.iter()
                .flat_map(|&pid| subtitle_pes_of(path, pid))
                .map(|(_, p)| p)
                .next()
                .expect("public tnt-5w capture has intact subtitle fields")
        })
        .clone();
    let clean = PesDataField::parse(&payload).unwrap();
    assert!(whats(&clean).is_empty(), "{:?}", whats(&clean));
    let mut bytes = payload.clone();
    assert_eq!(bytes.pop(), Some(0xFF), "drop the end marker");
    // Find the last whole segment in the field and bump its segment_length.
    let mut pos = 2;
    let mut last = None;
    while pos + 6 <= bytes.len() && bytes[pos] == 0x0F {
        let len = u16::from_be_bytes([bytes[pos + 4], bytes[pos + 5]]) as usize;
        if pos + 6 + len > bytes.len() {
            break;
        }
        last = Some(pos);
        pos += 6 + len;
    }
    let last = last.expect("field has at least one segment");
    assert_eq!(
        pos,
        bytes.len(),
        "field is whole segments only after marker drop"
    );
    let len = u16::from_be_bytes([bytes[last + 4], bytes[last + 5]]);
    bytes[last + 4..last + 6].copy_from_slice(&(len + 1).to_be_bytes());
    let parsed = PesDataField::parse(&bytes).unwrap();
    assert!(parsed.truncated_segment);
    assert_eq!(parsed.end_of_pes_data_field_marker, None);
    assert_eq!(parsed.segments.len(), {
        let mut n = 0;
        let mut p = 2;
        while p < last {
            let l = u16::from_be_bytes([bytes[p + 4], bytes[p + 5]]) as usize;
            n += 1;
            p += 6 + l;
        }
        n
    });
    assert_eq!(
        parsed.try_to_bytes().unwrap(),
        bytes,
        "round-trips byte-exact"
    );
    let ds = whats(&parsed);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].what(), PES_TRUNCATED_SEGMENT_RULE);
    assert_eq!(ds[0].severity(), Severity::Degraded);
}

#[test]
fn reports_pes_subtitle_stream_id() {
    let raw = fixture_segment(EDS).unwrap();
    let f = pes_of(&raw);
    let clean = PesDataField::parse(&f).unwrap();
    assert!(whats(&clean).is_empty(), "{:?}", whats(&clean));
    let mut f2 = f.clone();
    f2[1] = 0x01;
    let parsed = PesDataField::parse(&f2).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), f2);
    let ds = whats(&parsed);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].what(), PES_STREAM_ID_RULE);
    assert_eq!(ds[0].severity(), Severity::Informational);
}

#[test]
fn reports_dds_dimension() {
    let raw = fixture_segment(DDS).unwrap();
    let mut clean: DisplayDefinitionSegment = DisplayDefinitionSegment::parse(&raw).unwrap();
    let clean_any = parse_segment(&raw);
    assert_clean_of(&clean_any, DDS_DIMENSION_RULE);
    clean.display_width = 4096;
    let any = parse_segment(&clean.try_to_bytes().unwrap());
    assert_reports(&any, DDS_DIMENSION_RULE, Severity::Informational);
}

fn dds_with_window() -> DisplayDefinitionSegment {
    let raw = fixture_segment(DDS).unwrap();
    let mut d: DisplayDefinitionSegment = DisplayDefinitionSegment::parse(&raw).unwrap();
    if d.window.is_none() {
        d.window = Some(DisplayWindow {
            horizontal_position_minimum: 0,
            horizontal_position_maximum: d.display_width,
            vertical_position_minimum: 0,
            vertical_position_maximum: d.display_height,
        });
    }
    d
}

#[test]
fn reports_dds_window_order() {
    let mut d = dds_with_window();
    let clean_any = parse_segment(&d.try_to_bytes().unwrap());
    assert_clean_of(&clean_any, DDS_WINDOW_ORDER_RULE);
    let w = d.window.as_mut().unwrap();
    w.horizontal_position_minimum = w.horizontal_position_maximum;
    w.horizontal_position_maximum -= 1;
    let any = parse_segment(&d.try_to_bytes().unwrap());
    assert_reports(&any, DDS_WINDOW_ORDER_RULE, Severity::Informational);
}

#[test]
fn reports_dds_window_bounds() {
    let mut d = dds_with_window();
    let clean_any = parse_segment(&d.try_to_bytes().unwrap());
    assert_clean_of(&clean_any, DDS_WINDOW_BOUNDS_RULE);
    d.window.as_mut().unwrap().horizontal_position_maximum = d.display_width + 1;
    let any = parse_segment(&d.try_to_bytes().unwrap());
    assert_reports(&any, DDS_WINDOW_BOUNDS_RULE, Severity::Informational);
}

#[test]
fn reports_dds_trailing() {
    let raw = fixture_segment(DDS).unwrap();
    let mut with_extra = raw.clone();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(
        &parsed.segments[0],
        DDS_TRAILING_RULE,
        Severity::Informational,
    );
}

/// A PES data field holding `segments`, prefixed by an optional DDS giving a
/// display of `width+1 x height+1` (Table 8: the fields are size minus one).
/// A PES data field holding the DDS (when given) and a PCS, owned.
struct Field {
    bytes: Vec<u8>,
}

impl Field {
    fn parse(&self) -> PesDataField<'_> {
        PesDataField::parse(&self.bytes).unwrap()
    }
}

fn field_with_pcs(dds: Option<(u16, u16)>, pcs: &[u8]) -> Field {
    let mut f = vec![0x20, 0x00];
    if let Some((w, h)) = dds {
        f.extend_from_slice(&[0x0F, DDS, 0x00, 0x01, 0x00, 0x05, 0x00]);
        f.extend_from_slice(&w.to_be_bytes());
        f.extend_from_slice(&h.to_be_bytes());
    }
    f.extend_from_slice(pcs);
    f.push(0xFF);
    Field { bytes: f }
}

fn pcs_with_one_region(x: u16, y: u16) -> Vec<u8> {
    let mut body = vec![0x07, 0x00, 0x01, 0x00];
    body.extend_from_slice(&x.to_be_bytes());
    body.extend_from_slice(&y.to_be_bytes());
    let mut raw = vec![0x0F, PCS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    raw
}

fn has_address_finding(field: &PesDataField<'_>) -> bool {
    whats(field)
        .iter()
        .any(|d| d.what() == PCS_REGION_ADDRESS_RULE)
}

#[test]
fn reports_pcs_region_address_with_dds() {
    // HD display 1920x1080 (signalled as 1919x1079, Table 8).
    let hd = Some((1919, 1079));
    // Inside HD: 1500, 900 exceeds SD 720x576 but is inside the DDS display.
    let inside = field_with_pcs(hd, &pcs_with_one_region(1500, 900));
    assert!(
        !has_address_finding(&inside.parse()),
        "{:?}",
        whats(&inside.parse())
    );
    // The maximum coordinate equals display_width/display_height: inside.
    let edge = field_with_pcs(hd, &pcs_with_one_region(1919, 1079));
    assert!(
        !has_address_finding(&edge.parse()),
        "{:?}",
        whats(&edge.parse())
    );
    // Outside the DDS display.
    let outside = field_with_pcs(hd, &pcs_with_one_region(1920, 0));
    let ds: Vec<_> = whats(&outside.parse())
        .into_iter()
        .filter(|d| d.what() == PCS_REGION_ADDRESS_RULE)
        .collect();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].severity(), Severity::Degraded);
    let outside_y = field_with_pcs(hd, &pcs_with_one_region(0, 1080));
    assert!(has_address_finding(&outside_y.parse()));
}

#[test]
fn reports_pcs_region_address_without_dds() {
    // §5.1.3: without a DDS the screen is 720x576, so the maximum coordinate
    // is 719x575.
    let inside = field_with_pcs(None, &pcs_with_one_region(719, 575));
    assert!(
        !has_address_finding(&inside.parse()),
        "{:?}",
        whats(&inside.parse())
    );
    let inside_hd_like = field_with_pcs(None, &pcs_with_one_region(1500, 900));
    let ds: Vec<_> = whats(&inside_hd_like.parse())
        .into_iter()
        .filter(|d| d.what() == PCS_REGION_ADDRESS_RULE)
        .collect();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].severity(), Severity::Degraded);
    let x_720 = field_with_pcs(None, &pcs_with_one_region(720, 0));
    assert!(has_address_finding(&x_720.parse()));
    let y_576 = field_with_pcs(None, &pcs_with_one_region(0, 576));
    assert!(has_address_finding(&y_576.parse()));
    // The PCS segment alone cannot know the display: no finding on it.
    let pcs = parse_segment(&pcs_with_one_region(1500, 900));
    assert_clean_of(&pcs, PCS_REGION_ADDRESS_RULE);
}

#[test]
fn reports_pcs_region_id() {
    let (clean, changed) = mutate::<PageCompositionSegment>(PCS, |p| {
        let a = PageRegionEntry {
            region_id: 0,
            reserved: 0,
            region_horizontal_address: 0,
            region_vertical_address: 0,
        };
        let b = PageRegionEntry {
            region_id: 0,
            reserved: 0,
            region_horizontal_address: 0,
            region_vertical_address: 1,
        };
        p.regions = vec![a, b];
    });
    assert_clean_of(&clean, PCS_REGION_ID_RULE);
    assert_reports(&changed, PCS_REGION_ID_RULE, Severity::Informational);
}

#[test]
fn reports_pcs_page_state_reserved() {
    let (clean, changed) =
        mutate::<PageCompositionSegment>(PCS, |p| p.page_state = PageState::Reserved(3));
    assert_clean_of(&clean, PCS_PAGE_STATE_RULE);
    assert_reports(&changed, PCS_PAGE_STATE_RULE, Severity::Informational);
}

#[test]
fn reports_rcs_region_size() {
    let (clean, changed) = mutate::<RegionCompositionSegment>(RCS, |r| r.region_width = 0);
    assert_clean_of(&clean, RCS_REGION_SIZE_RULE);
    assert_reports(&changed, RCS_REGION_SIZE_RULE, Severity::Informational);
}

#[test]
fn reports_rcs_object_position() {
    let (clean, changed) = mutate::<RegionCompositionSegment>(RCS, |r| {
        r.objects[0].object_horizontal_position = r.region_width;
    });
    assert_clean_of(&clean, RCS_OBJECT_POSITION_RULE);
    assert_reports(&changed, RCS_OBJECT_POSITION_RULE, Severity::Degraded);
}

#[test]
fn reports_rcs_compatibility() {
    let (clean, changed) = mutate::<RegionCompositionSegment>(RCS, |r| {
        r.region_depth = RegionDepth::Depth2Bit;
        r.region_level_of_compatibility = RegionLevelOfCompatibility::Clut8Bit;
    });
    assert_clean_of(&clean, RCS_COMPATIBILITY_RULE);
    assert_reports(&changed, RCS_COMPATIBILITY_RULE, Severity::Informational);
}

#[test]
fn reports_rcs_reserved_value() {
    let (clean, changed) = mutate::<RegionCompositionSegment>(RCS, |r| {
        r.region_level_of_compatibility = RegionLevelOfCompatibility::Reserved0;
    });
    assert_clean_of(&clean, RCS_RESERVED_VALUE_RULE);
    assert_reports(&changed, RCS_RESERVED_VALUE_RULE, Severity::Informational);
}

#[test]
fn reports_rcs_reserved_object() {
    let raw = fixture_segment(RCS).unwrap();
    // Mutate the first object's object_type bits (bits [7:6] of byte 14 of the
    // segment: header 6 + fixed 10 = 16 ... object flags at fixed+2 = 8 in body)
    let clean_any = parse_segment(&raw);
    assert_clean_of(&clean_any, RCS_RESERVED_OBJECT_RULE);
    let mut bad = raw.clone();
    // body: 10 fixed bytes then object entry: object_id(2), flags(1) at body[12]
    bad[6 + 12] = (bad[6 + 12] & 0x3F) | 0xC0; // object_type = 3 (reserved)
    let any = parse_segment(&bad);
    assert_reports(&any, RCS_RESERVED_OBJECT_RULE, Severity::Informational);
}

#[test]
fn reports_rcs_trailing() {
    let raw = fixture_segment(RCS).unwrap();
    let mut with_extra = raw.clone();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(&parsed.segments[0], RCS_TRAILING_RULE, Severity::Degraded);
}

/// A synthetic clean CDS with one 2-bit entry (id 1), one 4-bit entry
/// (id 2, outside the 2-bit range) and one 8-bit entry (id 16).
fn cds_clean() -> Owned {
    let entry = |id: u8, depth: u8| {
        let mut e = ClutEntry {
            clut_entry_id: id,
            flag_2bit: false,
            flag_4bit: false,
            flag_8bit: false,
            reserved_flags: 0,
            full_range_flag: true,
            y_value: 128,
            cr_value: 128,
            cb_value: 128,
            t_value: 0,
        };
        match depth {
            2 => e.flag_2bit = true,
            4 => e.flag_4bit = true,
            _ => e.flag_8bit = true,
        }
        e
    };
    // body: clut_id(1) version/reserved(1) then 6-byte full-range entries
    let mut body = vec![0x00, 0x00];
    for e in [entry(1, 2), entry(2, 4), entry(16, 8)] {
        let flags = (u8::from(e.flag_2bit) << 7)
            | (u8::from(e.flag_4bit) << 6)
            | (u8::from(e.flag_8bit) << 5)
            | u8::from(e.full_range_flag);
        body.extend_from_slice(&[
            e.clut_entry_id,
            flags,
            e.y_value,
            e.cr_value,
            e.cb_value,
            e.t_value,
        ]);
    }
    let mut raw = vec![0x0F, CDS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    parse_segment(&raw)
}

fn cds_segment(owned: &Owned) -> ClutDefinitionSegment {
    match owned.segment() {
        AnySegment::ClutDefinition(c) => c,
        _ => panic!("expected CDS"),
    }
}

fn cds_bytes(c: &ClutDefinitionSegment) -> Owned {
    parse_segment(&c.try_to_bytes().unwrap())
}

#[test]
fn reports_cds_entry_none_flag() {
    let owned = cds_clean();
    let c = cds_segment(&owned);
    assert_clean_of(&cds_bytes(&c), CDS_ENTRY_NONE_FLAG_RULE);
    assert_clean_of(&cds_bytes(&c), CDS_ENTRY_FLAG_RULE);
    let mut bad = c;
    bad.entries[0].flag_2bit = false;
    let any = cds_bytes(&bad);
    assert_reports(&any, CDS_ENTRY_NONE_FLAG_RULE, Severity::Informational);
    assert_clean_of(&any, CDS_ENTRY_FLAG_RULE);
}

#[test]
fn reports_cds_entry_multiple_flags() {
    let owned_bad = cds_clean();
    let mut bad = cds_segment(&owned_bad);
    assert_clean_of(&cds_bytes(&bad), CDS_ENTRY_FLAG_RULE);
    bad.entries[0].flag_4bit = true;
    let any = cds_bytes(&bad);
    assert_reports(&any, CDS_ENTRY_FLAG_RULE, Severity::Informational);
    assert_clean_of(&any, CDS_ENTRY_NONE_FLAG_RULE);
}

#[test]
fn reports_cds_2bit_id_range() {
    let owned = cds_clean();
    let c = cds_segment(&owned);
    assert_clean_of(&cds_bytes(&c), CDS_2BIT_ID_RANGE_RULE);
    let mut bad = c;
    bad.entries[0].clut_entry_id = 4;
    let any = cds_bytes(&bad);
    assert_reports(&any, CDS_2BIT_ID_RANGE_RULE, Severity::Informational);
}

#[test]
fn reports_cds_4bit_id_range() {
    let owned = cds_clean();
    let c = cds_segment(&owned);
    assert_clean_of(&cds_bytes(&c), CDS_4BIT_ID_RANGE_RULE);
    let mut bad = c;
    bad.entries[1].clut_entry_id = 16;
    let any = cds_bytes(&bad);
    assert_reports(&any, CDS_4BIT_ID_RANGE_RULE, Severity::Informational);
}

#[test]
fn cds_id_range_applies_only_to_a_set_flag() {
    // Entry id 16 is out of the 2-bit range, but its entry sets only the
    // 8-bit flag: no 2-bit id-range finding, and no 4-bit one either.
    let owned = cds_clean();
    let mut c = cds_segment(&owned);
    c.entries[2].clut_entry_id = 16;
    c.entries[2].flag_8bit = true;
    let any = cds_bytes(&c);
    assert_clean_of(&any, CDS_2BIT_ID_RANGE_RULE);
    assert_clean_of(&any, CDS_4BIT_ID_RANGE_RULE);
    // Entry id 16 with only the 4-bit flag: 4-bit finding, not the 2-bit one.
    let owned = cds_clean();
    let mut c = cds_segment(&owned);
    c.entries[1].clut_entry_id = 16;
    let any = cds_bytes(&c);
    assert_reports(&any, CDS_4BIT_ID_RANGE_RULE, Severity::Informational);
    assert_clean_of(&any, CDS_2BIT_ID_RANGE_RULE);
}

#[test]
fn cds_none_and_multiple_flag_rules_are_exclusive() {
    // T16: "Only one N-bit/entry_CLUT_flag shall be set": an entry with no
    // flag and one with several flags each report exactly one of the two
    // rules, never both.
    let owned_none = cds_clean();
    let mut none = cds_segment(&owned_none);
    none.entries[0].flag_2bit = false;
    let any = cds_bytes(&none);
    assert_eq!(
        findings(&any)
            .iter()
            .filter(|d| d.what() == CDS_ENTRY_NONE_FLAG_RULE || d.what() == CDS_ENTRY_FLAG_RULE)
            .count(),
        1
    );
    let owned_many = cds_clean();
    let mut many = cds_segment(&owned_many);
    many.entries[0].flag_4bit = true;
    many.entries[0].flag_8bit = true;
    let any = cds_bytes(&many);
    assert_eq!(
        findings(&any)
            .iter()
            .filter(|d| d.what() == CDS_ENTRY_NONE_FLAG_RULE || d.what() == CDS_ENTRY_FLAG_RULE)
            .count(),
        1
    );
}

#[test]
fn reports_cds_trailing() {
    let raw = fixture_segment(CDS).unwrap();
    let mut with_extra = raw.clone();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(
        &parsed.segments[0],
        CDS_TRAILING_RULE,
        Severity::Informational,
    );
}

/// A clean ODS with interlaced coding whose top field holds one 8-bit code
/// string: run of 3 of code 7, then the end signal.
fn ods_clean() -> Owned {
    let sub = PixelDataSubBlock::new(
        dvb_subtitle::DataType::CodeString8Bit,
        &[0x00, 0x83, 0x07, 0x00, 0x00],
    )
    .unwrap();
    assert_eq!(sub.runs().unwrap().reserved_runs(), 0);
    let mut body = vec![0x00, 0x0A, 0x00]; // object_id 10, version 0, pixels
    body.extend_from_slice(&((1 + sub.data().len()) as u16).to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.push(0x12); // CodeString8Bit
    body.extend_from_slice(sub.data());
    let mut raw = vec![0x0F, ODS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    parse_segment(&raw)
}

#[test]
fn reports_ods_reserved_runs() {
    let o = ods_clean();
    let clean_any = parse_segment(&o.segment_bytes());
    assert_clean_of(&clean_any, ODS_RESERVED_RUN_RULE);
    // Same shape, with the coloured run length set to 2 (Table 26 forbids
    // anything below 3).
    let sub = PixelDataSubBlock::new(
        dvb_subtitle::DataType::CodeString8Bit,
        &[0x00, 0x82, 0x07, 0x00, 0x00],
    )
    .unwrap();
    let mut body = vec![0x00, 0x0A, 0x00];
    body.extend_from_slice(&((1 + sub.data().len()) as u16).to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.push(0x12);
    body.extend_from_slice(sub.data());
    let mut raw = vec![0x0F, ODS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    let any = parse_segment(&raw);
    assert_reports(&any, ODS_RESERVED_RUN_RULE, Severity::Degraded);
}

#[test]
fn reports_ods_reserved_data_type() {
    // Table 21: any data_type other than the listed ones is reserved. Its
    // sub-block length is unknown, so parse refuses it (Malformed), which
    // `conformance()` reports as a recognised segment type that failed its
    // typed parse. Needs no capture: the ODS framing is hand-built.
    let mut body = vec![0x00, 0x0A, 0x00];
    body.extend_from_slice(&3u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&[0x30, 0xAA, 0xBB]);
    let mut bad = vec![0x0F, ODS, 0x00, 0x01];
    bad.extend_from_slice(&(body.len() as u16).to_be_bytes());
    bad.extend_from_slice(&body);
    let field_bytes = pes_of(&bad);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    let ds = whats(&parsed);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(
        ds[0].what(),
        "segment: recognised segment type failed its typed parse, kept verbatim"
    );
    assert_eq!(ds[0].severity(), Severity::Degraded);
}

#[test]
fn reports_ods_stuffing() {
    let o = ods_clean();
    let raw = o.segment_bytes();
    let clean_any = parse_segment(&raw);
    assert_clean_of(&clean_any, ODS_STUFFING_RULE);
    let mut with_stuffing = raw.clone();
    let length = u16::from_be_bytes([with_stuffing[4], with_stuffing[5]]);
    with_stuffing[4..6].copy_from_slice(&(length + 2).to_be_bytes());
    with_stuffing.extend_from_slice(&[0, 0]);
    let field_bytes = pes_of(&with_stuffing);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(
        &parsed.segments[0],
        ODS_STUFFING_RULE,
        Severity::Informational,
    );
}

/// Clean DSS bytes: version 0, one region with one subregion, no sequence.
fn dss_raw() -> Vec<u8> {
    let body = [0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
    let mut raw = vec![0x0F, DSS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    raw
}

fn dss_segment() -> DisparitySignallingSegment {
    DisparitySignallingSegment::parse(&dss_raw()).unwrap()
}

#[test]
fn reports_dss_trailing() {
    let mut with_extra = dss_raw();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(&parsed.segments[0], DSS_TRAILING_RULE, Severity::Degraded);
}

fn dss_with_sequence(
    duration: u32,
    intervals: Vec<DisparityShiftInterval>,
) -> DisparitySignallingSegment {
    let mut d = dss_segment();
    d.update_sequence_page_flag = true;
    d.page_update_sequence = Some(DisparityShiftUpdateSequence {
        interval_duration: duration,
        intervals,
        trailing: vec![],
    });
    d.regions.clear();
    d
}

#[test]
fn reports_dss_division_period_count() {
    let clean = dss_with_sequence(
        3000,
        vec![DisparityShiftInterval {
            interval_count: 1,
            disparity_shift_integer: 0,
        }],
    );
    let clean_any = parse_segment(&clean.try_to_bytes().unwrap());
    assert_clean_of(&clean_any, DSS_DIVISION_PERIOD_RULE);
    assert!(
        findings(&clean_any).is_empty(),
        "{:?}",
        findings(&clean_any)
    );
    let d = dss_with_sequence(3000, vec![]);
    let any = parse_segment(&d.try_to_bytes().unwrap());
    assert_reports(&any, DSS_DIVISION_PERIOD_RULE, Severity::Informational);
}

#[test]
fn reports_dss_interval_count() {
    let d = dss_with_sequence(
        3000,
        vec![DisparityShiftInterval {
            interval_count: 0,
            disparity_shift_integer: 0,
        }],
    );
    let any = parse_segment(&d.try_to_bytes().unwrap());
    assert_reports(&any, DSS_INTERVAL_COUNT_RULE, Severity::Informational);
}

#[test]
fn reports_dss_interval_duration() {
    // Only interval_duration >= 1 is checked: the frame rate is not carried
    // in the subtitle stream, so a valid duration (3001 ticks) is not reported.
    for duration in [1, 3001, 3600, 0x00FF_FFFF] {
        let d = dss_with_sequence(
            duration,
            vec![DisparityShiftInterval {
                interval_count: 1,
                disparity_shift_integer: 0,
            }],
        );
        let any = parse_segment(&d.try_to_bytes().unwrap());
        assert_clean_of(&any, DSS_INTERVAL_DURATION_RULE);
        assert!(
            findings(&any).is_empty(),
            "{duration}: {:?}",
            findings(&any)
        );
    }
    let d = dss_with_sequence(
        0,
        vec![DisparityShiftInterval {
            interval_count: 1,
            disparity_shift_integer: 0,
        }],
    );
    let any = parse_segment(&d.try_to_bytes().unwrap());
    assert_reports(&any, DSS_INTERVAL_DURATION_RULE, Severity::Informational);
}

/// Clean ACS bytes: 8-bit depth, one entry.
fn acs_raw() -> Vec<u8> {
    let body = [0x01, 0x00, 0x00, 0x00, 0x12, 0x34, 0x56, 0x78];
    let mut raw = vec![0x0F, ACS, 0x00, 0x01];
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(&body);
    raw
}

#[test]
fn reports_acs_trailing() {
    let mut with_extra = acs_raw();
    let old_len = u16::from_be_bytes([with_extra[4], with_extra[5]]);
    with_extra.push(0xEE);
    with_extra[4..6].copy_from_slice(&(old_len + 1).to_be_bytes());
    let field_bytes = pes_of(&with_extra);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), field_bytes);
    assert_reports(&parsed.segments[0], ACS_TRAILING_RULE, Severity::Degraded);
}

#[test]
fn reports_acs_reserved_value() {
    let raw = acs_raw();
    let clean_any = parse_segment(&raw);
    assert_clean_of(&clean_any, ACS_RESERVED_VALUE_RULE);
    let mut bytes = raw.clone();
    // byte 8 is CLUT_parameters byte 0: entry_max(2) | cct(2) | depth(3) | rfu(1)
    bytes[8] = 0b0001_0000;
    bytes[9] = 0x04; // reserved dynamic range
    let any = parse_segment(&bytes);
    assert_reports(&any, ACS_RESERVED_VALUE_RULE, Severity::Informational);
}

#[test]
fn reports_unknown_segment_type() {
    let mut raw = fixture_segment(EDS).unwrap();
    raw[1] = 0x85; // private data
    let field_bytes = pes_of(&raw);
    let parsed = PesDataField::parse(&field_bytes).unwrap();
    assert!(matches!(parsed.segments[0], AnySegment::Unknown { .. }));
    assert_reports(
        &parsed.segments[0],
        UNKNOWN_SEGMENT_RULE,
        Severity::Degraded,
    );
}

const ODS_STUFFING_VERBATIM_RULE: &str =
    "object_data: stuffing_length should be zero or one, extra bytes kept verbatim (Table 18)";

#[test]
fn a_mutated_stuffing_byte_parses_round_trips_and_reports() {
    // A real fixture interlaced object whose stuffing is the recommended
    // 0x00 byte, mutated to 0x55: parses, round-trips byte-identically and
    // reports the Table 19 stuffing rule.
    let mut found = false;
    for &(path, pids) in CAPTURES {
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let Ok(field) = PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in &field.segments {
                    let AnySegment::ObjectData(ods) = seg else {
                        continue;
                    };
                    let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
                        continue;
                    };
                    if ip.stuffing != dvb_subtitle::Stuffing::Recommended {
                        continue;
                    }
                    let raw = ods.try_to_bytes().unwrap();
                    let clean_any = parse_segment(&raw);
                    assert_clean_of(&clean_any, ODS_STUFFING_VERBATIM_RULE);
                    let mut mutated = raw.clone();
                    let last = mutated.len() - 1;
                    mutated[last] = 0x55;
                    let any = parse_segment(&mutated);
                    let seg = any.segment();
                    let AnySegment::ObjectData(m) = &seg else {
                        panic!("expected ODS");
                    };
                    let ObjectDataPayload::InterlacedPixels(mip) = &m.payload else {
                        panic!("expected interlaced pixels");
                    };
                    assert_eq!(mip.stuffing, dvb_subtitle::Stuffing::Other(vec![0x55]));
                    assert_eq!(m.try_to_bytes().unwrap(), mutated);
                    assert_reports(&any, ODS_STUFFING_VERBATIM_RULE, Severity::Informational);
                    found = true;
                    break;
                }
                if found {
                    break;
                }
            }
            if found {
                break;
            }
        }
        if found {
            break;
        }
    }
    if !found {
        eprintln!("no fixture object with the recommended stuffing byte loaded; skipped");
    }
}

const ODS_UNTERMINATED_RULE: &str = "object_data: code string has no end_of_string_signal before the end of its field (Tables 22, 24, 26)";

#[test]
fn truncating_a_fixture_code_string_reports_unterminated() {
    let mut found = false;
    for &(path, pids) in CAPTURES {
        if super::fixture_subtitle::capture_bytes(path).is_none() {
            continue;
        }
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let Ok(field) = PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in &field.segments {
                    let AnySegment::ObjectData(ods) = seg else {
                        continue;
                    };
                    let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
                        continue;
                    };
                    let raw = ods.try_to_bytes().unwrap();
                    let clean_any = parse_segment(&raw);
                    assert_clean_of(&clean_any, ODS_UNTERMINATED_RULE);
                    let blocks = &ip.top_sub_blocks;
                    // Rebuild the top field up to and including block
                    // `cut_block`, dropping that block's last byte (its end
                    // marker). Everything before stays; the segment is
                    // rebuilt with no bottom field so the truncated string is
                    // the field's last.
                    for cut_block in 0..blocks.len() {
                        if blocks[cut_block].runs().is_none() || blocks[cut_block].data().is_empty()
                        {
                            continue;
                        }
                        let mut top = Vec::new();
                        for b in &blocks[..=cut_block] {
                            top.push(b.data_type().to_u8());
                            top.extend_from_slice(b.data());
                        }
                        top.pop();
                        let payload = dvb_subtitle::interlaced_payload(&top, &[]).unwrap();
                        let seg_len = (3 + payload.len()) as u16;
                        let mut s = raw[..4].to_vec();
                        s.extend_from_slice(&seg_len.to_be_bytes());
                        s.extend_from_slice(&raw[6..9]);
                        s.extend_from_slice(&payload);
                        let any = parse_segment(&s);
                        let seg = any.segment();
                        let AnySegment::ObjectData(m) = &seg else {
                            panic!("expected ODS");
                        };
                        let ObjectDataPayload::InterlacedPixels(mip) = &m.payload else {
                            panic!("expected interlaced pixels");
                        };
                        assert_eq!(mip.bottom_sub_blocks.len(), 0);
                        assert!(
                            mip.top_sub_blocks
                                .get(cut_block)
                                .is_some_and(|b| b.is_unterminated()),
                            "dropped end marker leaves the block unterminated"
                        );
                        assert_reports(&any, ODS_UNTERMINATED_RULE, Severity::Degraded);
                        found = true;
                        break;
                    }
                    if found {
                        break;
                    }
                }
                if found {
                    break;
                }
            }
            if found {
                break;
            }
        }
        if found {
            break;
        }
    }
    if !found {
        eprintln!("no fixture with a code string loaded (private checkout absent); skipped");
    }
}
