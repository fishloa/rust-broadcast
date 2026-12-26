#![no_main]

use broadcast_bitstream::ac3_syncframe::{Ac3SyncframeInfo, Ec3SyncframeInfo};
use broadcast_bitstream::av1::parse_metadata_obu;
use broadcast_bitstream::{Hdr10PlusMetadata, HdrStaticMetadata};
use broadcast_bitstream::findings::Findings;
use broadcast_bitstream::h262::{
    find_group_of_pictures_header, find_picture_start, find_sequence_header,
    parse_group_of_pictures_at, parse_picture_at, parse_sequence_at,
};
use broadcast_bitstream::sps::{decode_avc_display_facts, decode_hevc_display_facts, decode_vvc_sps};
use broadcast_bitstream::timecode::{
    TimeCodeSei, parse_avc_picture_timing, picture_timing_from_avc_sei_nal,
    time_codes_from_hevc_sei_nal,
};
use broadcast_bitstream::{AvcPicTimingLayout, NalCodec, iter_annexb_nals, nal_unit_type};
use libfuzzer_sys::fuzz_target;

// Header facts read past before: the SEI messages of an H.264 or H.265 NAL
// unit and an AV1 metadata OBU must never panic, and a damaged message costs only itself.
fuzz_target!(|data: &[u8]| {
    let mut findings = Findings::new();
    let mut hevc = HdrStaticMetadata::default();
    hevc.absorb_hevc_sei_nal(data, &mut findings);
    let mut avc = HdrStaticMetadata::default();
    avc.absorb_avc_sei_nal(data, &mut findings);
    let mut av1 = HdrStaticMetadata::default();
    av1.absorb_av1_metadata_obu(data, &mut findings);
    let _ = parse_metadata_obu(data);
    let _ = Hdr10PlusMetadata::from_av1_metadata_obu(data, &mut findings);
    let _ = hevc.to_hevc_declarative_sei_nal();
    let _ = avc.to_hevc_declarative_sei_nal();
    let _ = Ac3SyncframeInfo::parse_at(data, 0).map(|i| (i.dialnorm_db(), i.downmix().mode()));
    let _ = Ec3SyncframeInfo::parse_at(data, 0).map(|i| (i.dialnorm_db(), i.downmix().mode()));
    let _ = decode_avc_display_facts(data).map(|f| f.hrd().map(|h| h.nal().map(<[_]>::len)));
    let _ = decode_hevc_display_facts(data).map(|f| f.hrd().map(|h| h.vcl().map(<[_]>::len)));
    let _ = TimeCodeSei::parse(data);
    let _ = time_codes_from_hevc_sei_nal(data, &mut findings);
    let _ = decode_vvc_sps(data).map(|sps| (sps.timing(), sps.vui_aspect_ratio()));
    if let Some(at) = find_sequence_header(data) {
        let _ = parse_sequence_at(data, at).map(|g| g.sequence_extension().copied());
    }
    if let Some(at) = find_picture_start(data, 0) {
        let _ = parse_picture_at(data, at);
    }
    if let Some(at) = find_group_of_pictures_header(data, 0) {
        let _ = parse_group_of_pictures_at(data, at);
    }
    let _ = parse_avc_picture_timing(data, AvcPicTimingLayout::new(None));
    let delay = data.len().min(255) as u8;
    let _ = parse_avc_picture_timing(
        data,
        AvcPicTimingLayout::new(Some((delay, delay))),
    );
    if let Some(sps) = iter_annexb_nals(data)
        .find(|nal| nal_unit_type(NalCodec::Avc, nal) == Some(7))
    {
        for nal in iter_annexb_nals(data) {
            if nal_unit_type(NalCodec::Avc, nal) == Some(6) {
                let _ = picture_timing_from_avc_sei_nal(nal, sps, &mut findings);
            }
        }
    }
});
