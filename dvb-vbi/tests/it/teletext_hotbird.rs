//! The level-1 styled rows and completed-page reporting against a real Italian
//! teletext subtitle capture.
//!
//! Keyed on `private/fixtures/ts/hotbird-mhp-si.ts`: PID 0x6F3 carries the
//! page 770 (magazine 7) subtitle transmission and PID 0x653 the page 774
//! feed, as EN 301 775 teletext data units inside `private_stream_1` PES
//! packets (~1500 PES per PID). PES is reassembled only from TS packets whose
//! continuity counter runs on without a gap; a PES spanning a gap is dropped.
//! Skips loudly without the private checkout (or with `SKIP_PRIVATE_FIXTURES=1`).

use dvb_vbi::teletext::{PageAssembler, StyledRow};
use dvb_vbi::{DataField, DataUnitPayload};

/// PID of the page 770 (magazine 7) teletext subtitle stream.
const SUBTITLE_PID_PAGE_770: u16 = 0x06F3;
/// PID of the page 774 (magazine 7) teletext subtitle stream.
const SUBTITLE_PID_PAGE_774: u16 = 0x0653;

const TS_PACKET_LEN: usize = 188;
const SYNC_BYTE: u8 = 0x47;
const PID_LO_MASK: u8 = 0x1F;
const PUSI: u8 = 0x40;
const ADAPTATION_FIELD_CONTROL_SHIFT: u32 = 4;
const AFC_PAYLOAD: u8 = 0b01;
const CC_MASK: u8 = 0x0F;
const TS_HEADER_LEN: usize = 4;

/// PES header prefix (start code 0x000001).
const PES_START: [u8; 3] = [0x00, 0x00, 0x01];
/// `private_stream_1` (H.222.0 Table 2-21) — the DVB VBI stream id.
const PRIVATE_STREAM_1: u8 = 0xBD;
/// Offset of `PES_header_data_length` from the PES start (H.222.0
/// §2.4.3.6: 6-byte header before the optional fields).
const PES_OPTIONAL_FIELDS_LEN: usize = 6;

/// Page carried by `SUBTITLE_PID_PAGE_770`.
const MAGAZINE_770: u8 = 7;
const PAGE_770: u8 = 0x70;
/// Page carried by `SUBTITLE_PID_PAGE_774`.
const MAGAZINE_774: u8 = 7;
const PAGE_774: u8 = 0x74;

/// The PES payloads of one PID, reassembled only from packets whose
/// continuity counter continues the previous packet of that PID. A packet
/// drops the PES in progress when its continuity counter jumps (a lost
/// packet), so a PES never straddles a gap. Each payload is the PES payload
/// (the bytes after the optional PES header), which for this stream is an
/// EN 301 775 data field.
fn pes_payloads(ts: &[u8], pid: u16) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut expected_cc: Option<u8> = None;
    let mut current: Option<Vec<u8>> = None;
    for packet in ts.chunks_exact(TS_PACKET_LEN) {
        let packet_pid = u16::from(packet[1] & PID_LO_MASK) << 8 | u16::from(packet[2]);
        if packet[0] != SYNC_BYTE || packet_pid != pid {
            continue;
        }
        let cc = packet[3] & CC_MASK;
        let afc = (packet[3] >> ADAPTATION_FIELD_CONTROL_SHIFT) & 0b11;
        let payload_offset = if afc & 0b10 != 0 {
            TS_HEADER_LEN + 1 + usize::from(packet[TS_HEADER_LEN])
        } else {
            TS_HEADER_LEN
        };
        let gap = expected_cc.is_some_and(|prev| cc != (prev + 1) & CC_MASK);
        expected_cc = Some(cc);
        if gap {
            current = None;
        }
        if afc & AFC_PAYLOAD == 0 || payload_offset >= TS_PACKET_LEN {
            continue;
        }
        let payload = &packet[payload_offset..];
        if packet[1] & PUSI != 0 {
            if let Some(done) = current.take() {
                out.push(done);
            }
            current = Some(Vec::new());
        }
        let Some(buf) = current.as_mut() else {
            continue;
        };
        buf.extend_from_slice(payload);
    }
    if let Some(done) = current {
        out.push(done);
    }
    out.into_iter()
        .filter_map(|pes| pes_payload(&pes).map(Vec::from))
        .collect()
}

/// The PES payload of one PES packet: skip the 6-byte header and the
/// `PES_header_data_length` optional bytes (H.222.0 §2.4.3.6). Only
/// `private_stream_1` with a PES header is accepted.
fn pes_payload(pes: &[u8]) -> Option<&[u8]> {
    if pes.get(..3)? != PES_START || pes[3] != PRIVATE_STREAM_1 {
        return None;
    }
    let header_len = usize::from(*pes.get(PES_OPTIONAL_FIELDS_LEN + 2)?);
    let payload_start = PES_OPTIONAL_FIELDS_LEN + 3 + header_len;
    pes.get(payload_start..)
}

/// Every teletext data field of the PID's PES payloads, in transmission order.
fn teletext_fields(ts: &[u8], pid: u16) -> Vec<dvb_vbi::TeletextDataField> {
    let mut fields = Vec::new();
    for payload in pes_payloads(ts, pid) {
        let Ok(field) = DataField::parse(&payload) else {
            continue;
        };
        for unit in &field.data_units {
            if let DataUnitPayload::Teletext(teletext) = &unit.payload {
                fields.push(*teletext);
            }
        }
    }
    fields
}

/// Text of a completed page's styled rows: each row's span text, trimmed,
/// joined with `\n` (the same lines as `display_text`).
fn completed_text(rows: &[StyledRow]) -> String {
    rows.iter()
        .map(|row| String::from(row.text().trim()))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn hotbird_page_770_completed_pages_match_display_text() {
    let Some(ts) = test_fixtures::require_bytes("ts/hotbird-mhp-si.ts", "dvb-vbi teletext") else {
        return;
    };
    let fields = teletext_fields(&ts, SUBTITLE_PID_PAGE_770);
    assert_eq!(
        fields.len(),
        6139,
        "teletext data fields on the page 770 PID"
    );

    let mut asm = PageAssembler::new(MAGAZINE_770, PAGE_770);
    let mut completed_nonempty = 0usize;
    for field in &fields {
        // The page as the assembler displays it at this moment, before the
        // header that may terminate the transmission is applied.
        let before = asm.display_text();
        if let Some(page) = asm.push(field) {
            let styled = completed_text(page.rows());
            assert_eq!(
                styled,
                before,
                "completed page {} styled text must equal display_text at the same moment",
                page.header().page
            );
            if !styled.is_empty() {
                completed_nonempty += 1;
            }
        }
    }
    assert_eq!(
        completed_nonempty, 1473,
        "non-empty completed page 770 transmissions"
    );
}

#[test]
fn hotbird_page_774_completed_pages_match_display_text() {
    let Some(ts) = test_fixtures::require_bytes("ts/hotbird-mhp-si.ts", "dvb-vbi teletext") else {
        return;
    };
    let fields = teletext_fields(&ts, SUBTITLE_PID_PAGE_774);
    assert_eq!(
        fields.len(),
        39887,
        "teletext data fields on the page 774 PID"
    );
    let mut asm = PageAssembler::new(MAGAZINE_774, PAGE_774);
    let mut completed = 0usize;
    for field in &fields {
        let before = asm.display_text();
        if let Some(page) = asm.push(field) {
            let styled = completed_text(page.rows());
            assert_eq!(
                styled,
                before,
                "completed page {} styled text must equal display_text at the same moment",
                page.header().page
            );
            for row in page.rows() {
                assert!((1..=24).contains(&row.row()));
                assert!(!row.text().trim().is_empty());
            }
            completed += 1;
        }
    }
    assert_eq!(completed, 8, "completed page 774 transmissions");
}
