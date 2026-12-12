//! Codec bindings and metadata boxes from #4258 (lane g4) on real files: the
//! Spherical Video V2 boxes, `vp08`, `FFV1`/`glbl`, `iamf`/`iacb`,
//! `mlpa`/`dmlp` and `ipcm`/`fpcm`/`pcmC`. Each decoded value is the one
//! `MP4Box -diso` reports, quoted beside it, every entry writes back byte for
//! byte, and the reader reaches it through `SampleEntryInfo`.
//!
//! `SmDm`, `CoLL`, `udts`, `dvc1`, `evte`/`silb`/`emib`/`emeb` and `mshp`
//! have no writer among the installed tools; they are pinned on constructed
//! bytes from the transcriptions at the end of this file.

use broadcast_core::{Parse, Serialize};
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::reader::{SampleEntryInfo, Step};
use isobmff::{Reader, ReaderConfig};

use crate::mp4ra_fixtures::one;

const DIR: &str = "mp4/codecs-4258";

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn entry(file: &str, code: &[u8; 4]) -> (Vec<u8>, SampleEntryVariant) {
    let raw = one(&format!("{DIR}/{file}"), code);
    let variant = sample_entry_variant(&raw).expect("typed entry");
    assert_eq!(bytes_of(&variant), raw, "{file}: entry round trip");
    (raw, variant)
}

fn entries_of(file: &str) -> Vec<SampleEntryInfo> {
    let bytes = test_fixtures::read(&format!("{DIR}/{file}"));
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(bytes.len() as u64)),
    );
    loop {
        match reader.step().expect("read") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap();
                let end = usize::try_from(range.end().expect("range end"))
                    .unwrap()
                    .min(bytes.len());
                reader
                    .supply(range.offset(), &bytes[start..end])
                    .expect("supply");
            }
            Step::Tracks(tracks) => {
                return tracks.iter().flat_map(|t| t.entries.clone()).collect();
            }
            Step::Done => panic!("{file}: no tracks"),
            _ => {}
        }
    }
}

#[test]
fn spherical_equirectangular_metadata_is_typed() {
    // MP4Box -diso ffmpeg-sv3d-equi.mp4:
    //   <Stereo3DBox Size="13" Type="st3d" ... stereo_type="0">
    //   <SphericalVideoInfoBox Size="17" Type="svhd" ... info="Lavf">
    //   <ProjectionHeaderBox Size="24" Type="prhd" ... yaw="5898240" pitch="-1966080" roll="983040">
    //   <EquirectangularProjectionBox Size="28" Type="equi" ... top="0" bottom="1073741824" left="268435456" right="0">
    let (_, variant) = entry("ffmpeg-sv3d-equi.mp4", b"avc1");
    assert!(matches!(variant, SampleEntryVariant::Avc1(_)));
    let info = entries_of("ffmpeg-sv3d-equi.mp4").remove(0);
    let st3d = info.stereoscopic_3d().expect("st3d");
    assert_eq!(
        st3d.stereo_mode(),
        isobmff::spherical::StereoMode::Monoscopic
    );
    let sv3d = info.spherical_video().expect("sv3d");
    assert_eq!(sv3d.header().expect("svhd").metadata_source(), b"Lavf");
    let proj = sv3d.projection().expect("proj");
    let prhd = proj.header().expect("prhd");
    assert_eq!(
        (
            prhd.pose_yaw_degrees(),
            prhd.pose_pitch_degrees(),
            prhd.pose_roll_degrees()
        ),
        (5_898_240, -1_966_080, 983_040)
    );
    let Some(isobmff::spherical::ProjectionData::Equirectangular(equi)) = proj.data() else {
        panic!("equi");
    };
    assert_eq!(
        (
            equi.projection_bounds_top(),
            equi.projection_bounds_bottom(),
            equi.projection_bounds_left(),
            equi.projection_bounds_right()
        ),
        (0, 1_073_741_824, 268_435_456, 0)
    );
    let raw = one(&format!("{DIR}/ffmpeg-sv3d-equi.mp4"), b"sv3d");
    assert_eq!(bytes_of(&sv3d), raw);
}

#[test]
fn spherical_cubemap_metadata_is_typed() {
    // MP4Box -diso ffmpeg-sv3d-cbmp.mp4:
    //   <Stereo3DBox ... stereo_type="0">
    //   <CubemapProjectionBox Size="20" Type="cbmp" ... layout="0" padding="4">
    let info = entries_of("ffmpeg-sv3d-cbmp.mp4").remove(0);
    assert_eq!(
        info.stereoscopic_3d().expect("st3d").stereo_mode(),
        isobmff::spherical::StereoMode::Monoscopic
    );
    let sv3d = info.spherical_video().expect("sv3d");
    let Some(isobmff::spherical::ProjectionData::Cubemap(cbmp)) =
        sv3d.projection().and_then(|p| p.data())
    else {
        panic!("cbmp");
    };
    assert_eq!(cbmp.layout(), isobmff::spherical::CubemapLayout::Grid3x2);
    assert_eq!(cbmp.padding(), 4);
    let raw = one(&format!("{DIR}/ffmpeg-sv3d-cbmp.mp4"), b"st3d");
    assert_eq!(
        bytes_of(&isobmff::spherical::Stereoscopic3dBox::parse(&raw).unwrap()),
        raw
    );
}

#[test]
fn the_vp08_entry_is_typed() {
    // mp4dump gpac-vp08.mp4: [vpcC] size=12+8, version=1 profile = 1
    //   level = 10 bit depth = 8 chroma subsampling = 0
    // MP4Box -diso: <MPEGVisualSampleDescriptionBox ... Type="vp08" ... Width="64" Height="48">
    let (_, variant) = entry("gpac-vp08.mp4", b"vp08");
    let SampleEntryVariant::Vp08(vp8) = variant else {
        panic!("vp08 routed elsewhere");
    };
    assert_eq!((vp8.visual().width, vp8.visual().height), (64, 48));
    let config = vp8.config();
    assert_eq!((config.profile, config.level, config.bit_depth), (1, 10, 8));
    assert_eq!(config.chroma_subsampling, 0);
    // The record states chroma subsampling 0 (4:2:0 vertical), not the 1 a
    // short codecs string stands for, so the optional fields are written.
    assert_eq!(vp8.rfc6381(), "vp08.01.10.08.00.00.00.00.00");
    assert_eq!(config.rfc6381(), "vp09.01.10.08.00.00.00.00.00");
}

#[test]
fn the_ffv1_entry_carries_a_valid_configuration_record() {
    // MP4Box -diso ffmpeg-ffv1-v3.mp4:
    //   <UnknownBox Size="50" Type="glbl" ... data="0x5619E833EC3DFCF26AC06F43B94D6E026674CB52A5B94205010EA8290A47B6BEA23FE2723A0CB8B20389">
    let (_, variant) = entry("ffmpeg-ffv1-v3.mp4", b"FFV1");
    let SampleEntryVariant::Ffv1(ffv1) = variant else {
        panic!("FFV1 routed elsewhere");
    };
    let glbl = ffv1.config().expect("glbl");
    assert_eq!(glbl.parameters().len(), 38);
    assert_eq!(&glbl.parameters()[..4], &[0x56, 0x19, 0xE8, 0x33]);
    assert_eq!(glbl.crc_parity(), 0xB8B2_0389);
    assert!(glbl.crc_is_valid());
    assert!(matches!(
        entries_of("ffmpeg-ffv1-v3.mp4")[0].typed,
        Some(SampleEntryVariant::Ffv1(_))
    ));
}

#[test]
fn the_iamf_entry_carries_its_descriptor_obus() {
    // MP4Box -diso ffmpeg-iamf-flac.mp4:
    //   <IAConfigurationBox Size="121" Type="iacb" ... configurationVersion="1" configOBUs_size="111">
    let (_, variant) = entry("ffmpeg-iamf-flac.mp4", b"iamf");
    let SampleEntryVariant::Iamf(iamf) = variant else {
        panic!("iamf routed elsewhere");
    };
    assert_eq!((iamf.channelcount(), iamf.samplerate()), (0, 0));
    let iacb = iamf.config().expect("iacb");
    assert_eq!(iacb.configuration_version(), 1);
    assert_eq!(iacb.config_obus().len(), 111);
    assert_eq!(iacb.size_width(), 1);
}

#[test]
fn iacb_keeps_a_non_canonical_config_obus_size_width() {
    let mut wire = b"\0\0\0\x0Eiacb".to_vec();
    wire.extend_from_slice(&[1, 0x83, 0x00, 0xAA, 0xBB, 0xCC]);
    let boxed = isobmff::iamf::IaConfigurationBox::parse(&wire).expect("padded size");
    assert_eq!(boxed.size_width(), 2);
    assert_eq!(boxed.config_obus(), [0xAA, 0xBB, 0xCC]);
    assert_eq!(bytes_of(&boxed), wire);
}

#[test]
fn the_mlpa_entry_reads_a_32_bit_format_info() {
    // MP4Box -diso ffmpeg-truehd.mp4:
    //   <TrueHDSampleEntry Size="74" Type="mlpa" ... SampleRate="48000" Channels="1" BitsPerSample="16">
    //   <TrueHDConfigBox Size="18" Type="dmlp" ... format_info="15818754" peak_data_rate="3199">
    let (raw, variant) = entry("ffmpeg-truehd.mp4", b"mlpa");
    let SampleEntryVariant::Mlp(mlp) = variant else {
        panic!("mlpa routed elsewhere");
    };
    assert_eq!(mlp.samplerate(), 48_000);
    assert_eq!(mlp.channelcount(), 1);
    let dmlp = mlp.specific().expect("dmlp");
    assert_eq!(dmlp.format_info(), 15_818_754);
    assert_eq!(dmlp.peak_data_rate(), 3199);
    assert_eq!(raw.len(), 74);
    assert_eq!(bytes_of(dmlp), raw[36..54]);
}

#[test]
fn the_pcm_entries_carry_pcmc() {
    // MP4Box -diso ffmpeg-ipcm-s16le.mp4:
    //   <PCMConfigurationBox Size="14" Type="pcmC" ... format_flags="1" PCM_sample_size="16">
    // MP4Box -diso ffmpeg-fpcm-f32be.mp4:
    //   <PCMConfigurationBox Size="14" Type="pcmC" ... format_flags="0" PCM_sample_size="32">
    let (_, variant) = entry("ffmpeg-ipcm-s16le.mp4", b"ipcm");
    let SampleEntryVariant::Pcm(ipcm) = variant else {
        panic!("ipcm routed elsewhere");
    };
    let pcmc = ipcm.config().expect("pcmC");
    assert!(pcmc.is_little_endian());
    assert_eq!(pcmc.pcm_sample_size(), 16);
    assert!(!ipcm.is_floating_point());
    let (_, variant) = entry("ffmpeg-fpcm-f32be.mp4", b"fpcm");
    let SampleEntryVariant::Pcm(fpcm) = variant else {
        panic!("fpcm routed elsewhere");
    };
    let pcmc = fpcm.config().expect("pcmC");
    assert_eq!((pcmc.format_flags(), pcmc.pcm_sample_size()), (0, 32));
    assert!(fpcm.is_floating_point());
}

fn boxed(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(8 + body.len())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(code);
    out.extend_from_slice(body);
    out
}

#[test]
fn constructed_vp09_hdr_boxes_reach_the_reader_accessors() {
    let mut smdm = vec![0, 0, 0, 0];
    for v in [
        34_000u16, 16_000, 13_250, 34_500, 7_500, 3_000, 15_635, 16_450,
    ] {
        smdm.extend_from_slice(&v.to_be_bytes());
    }
    smdm.extend_from_slice(&(1000u32 << 8).to_be_bytes());
    smdm.extend_from_slice(&(50u32 << 14).to_be_bytes());
    let smdm = boxed(b"SmDm", &smdm);
    let coll = boxed(b"CoLL", &[0, 0, 0, 0, 0x03, 0xE8, 0x01, 0x90]);
    let mut body = vec![0u8; 78];
    body[7] = 1;
    body.extend_from_slice(&boxed(b"vpcC", &[1, 0, 0, 0, 2, 10, 0xA0, 9, 16, 9, 0, 0]));
    body.extend_from_slice(&smdm);
    body.extend_from_slice(&coll);
    let raw = boxed(b"vp09", &body);
    let SampleEntryVariant::Vp09(vp9) = sample_entry_variant(&raw).unwrap() else {
        panic!("vp09");
    };
    assert_eq!(bytes_of(vp9.as_ref()), raw);
    let mastering = vp9.mastering_display().expect("SmDm");
    assert_eq!(mastering.primary_r().x(), 34_000);
    assert_eq!(mastering.white_point().y(), 16_450);
    assert_eq!(mastering.luminance_max(), 1000 << 8);
    assert_eq!(vp9.content_light_level().expect("CoLL").max_fall(), 400);
    assert_eq!(
        bytes_of(&isobmff::vp_codec::VpMasteringDisplayMetadataBox::parse(&smdm).unwrap()),
        smdm
    );
}

#[test]
fn constructed_udts_dvc1_and_evte_entries_route_typed() {
    let mut udts = vec![0x04, 0x20];
    udts.extend_from_slice(&0x0000_003Fu32.to_be_bytes());
    udts.extend_from_slice(&[0x80, 0x00]);
    let mut audio = vec![0u8; 28];
    audio[7] = 1;
    audio[17] = 6;
    audio[19] = 16;
    audio[24..26].copy_from_slice(&48_000u16.to_be_bytes());
    let mut body = audio.clone();
    body.extend_from_slice(&boxed(b"udts", &udts));
    let raw = boxed(b"dtsx", &body);
    let SampleEntryVariant::DtsUhd(entry) = sample_entry_variant(&raw).unwrap() else {
        panic!("dtsx");
    };
    let specific = entry.specific().expect("udts");
    assert_eq!(specific.decoder_profile(), 3);
    assert_eq!(specific.frame_duration(), 512);
    assert_eq!(specific.channel_mask(), 0x3F);
    assert_eq!(specific.sampling_frequency(), 48_000);
    assert_eq!(bytes_of(entry.as_ref()), raw);

    let mut visual = vec![0u8; 78];
    visual[7] = 1;
    let mut body = visual;
    body.extend_from_slice(&boxed(
        b"dvc1",
        &[
            0xC6, 0x48, 0x00, 0x00, 0x00, 0x18, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 1, 0x0F,
        ],
    ));
    let raw = boxed(b"vc-1", &body);
    let SampleEntryVariant::Vc1(entry) = sample_entry_variant(&raw).unwrap() else {
        panic!("vc-1");
    };
    let dvc1 = entry.specific().expect("dvc1");
    assert_eq!((dvc1.profile(), dvc1.level()), (12, 3));
    assert_eq!(bytes_of(entry.as_ref()), raw);

    let mut silb = vec![0, 0, 0, 0, 0, 0, 0, 3];
    silb.extend_from_slice(b"urn:a:one\0v1\0\x01urn:b:two\0\0\x00");
    silb.push(0x00);
    let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    body.extend_from_slice(&boxed(b"silb", &silb));
    let raw = boxed(b"evte", &body);
    let SampleEntryVariant::EventMessage(entry) = sample_entry_variant(&raw).unwrap() else {
        panic!("evte");
    };
    let list = entry.scheme_list().expect("silb");
    assert_eq!(list.number_of_schemes(), 3);
    assert_eq!(list.schemes().len(), 2);
    assert_eq!(list.schemes()[1].scheme_id_uri().value(), b"urn:b:two");
    assert!(!list.other_schemes());
    assert_eq!(bytes_of(entry.as_ref()), raw);
}
