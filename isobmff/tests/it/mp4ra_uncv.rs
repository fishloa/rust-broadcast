//! ISO/IEC 23001-17 (draft) uncompressed video and images on GPAC 26.07
//! `uncvg` files: an `uncv` track and six `unci` items carrying `cmpd`,
//! `uncC`, `cpal`, `cpat`, `sbpm`, `cloc` and `fpac`. Each value is the one
//! `MP4Box -diso` reports, quoted beside it, and every box writes back byte
//! for byte, both alone and through `ItemProperty`.

use broadcast_core::{Parse, Serialize};
use isobmff::image::ItemProperty;
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::item::ItemType;
use isobmff::uncv::{
    ChromaLocationBox, ComponentDefinitionBox, ComponentPaletteBox, ComponentPatternBox,
    FramePackingInfoBox, SensorBadPixelsMapBox, UncompressedFrameConfigBox, UncvProperty,
};

use crate::mp4ra_fixtures::one;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn property(path: &str, code: &[u8; 4]) -> (Vec<u8>, UncvProperty) {
    let raw = one(path, code);
    match ItemProperty::parse_box(&raw).expect("property") {
        ItemProperty::Uncompressed(p) => {
            assert_eq!(bytes_of(&p), raw);
            (raw, p)
        }
        other => panic!("{other:?}"),
    }
}

fn types(path: &str) -> Vec<u16> {
    let raw = one(path, b"cmpd");
    let cmpd = ComponentDefinitionBox::parse(&raw).expect("cmpd");
    assert_eq!(bytes_of(&cmpd), raw);
    cmpd.components()
        .iter()
        .map(|c| c.component_type())
        .collect()
}

#[test]
fn the_uncv_track_entry_is_typed() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-uncv-rgb.mp4:
    //   <Component type="4" name="Red"/> ... type="5" Green, type="6" Blue
    //   <UncompressedFrameConfigBox ... version="0" profile="00000000"
    //    sampling_type="0" interleave_type="1" block_size="0" ...>
    //   <ComponentInfo index="0" bit_depth_minus_one="7" format="0" align_size="0"/> (x3)
    let path = "mp4/uncv/gpac-uncv-rgb.mp4";
    let raw = one(path, b"uncv");
    let SampleEntryVariant::Uncv(entry) = sample_entry_variant(&raw).expect("uncv") else {
        panic!("uncv parsed as another entry");
    };
    assert_eq!(bytes_of(entry.as_ref()), raw);
    assert_eq!(
        entry
            .component_definition()
            .expect("cmpd")
            .components()
            .iter()
            .map(|c| c.component_type())
            .collect::<Vec<_>>(),
        vec![4, 5, 6]
    );
    let config = entry.frame_config().expect("uncC");
    assert_eq!(config.profile(), [0; 4]);
    let layout = config.layout().expect("version 0");
    assert_eq!(
        (
            layout.sampling_type,
            layout.interleave_type,
            layout.block_size
        ),
        (0, 1, 0)
    );
    assert!(!layout.components_little_endian() && !layout.pad_unknown());
    let comps: Vec<_> = layout
        .components
        .iter()
        .map(|c| {
            (
                c.component_index,
                c.bit_depth_minus_one,
                c.format,
                c.align_size,
            )
        })
        .collect();
    assert_eq!(comps, vec![(0, 7, 0, 0), (1, 7, 0, 0), (2, 7, 0, 0)]);
}

#[test]
fn the_unci_item_and_its_configuration() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-rgb.heic:
    //   <ItemInfoEntryBox ... item_type="unci">
    let path = "mp4/uncv/gpac-unci-rgb.heic";
    let data = test_fixtures::read(path);
    let at = data.windows(4).position(|w| w == b"infe").expect("infe");
    let item_type: [u8; 4] = data[at + 12..at + 16].try_into().expect("item_type");
    assert_eq!(ItemType::from_fourcc(item_type), ItemType::Unci);
    assert_eq!(types(path), vec![4, 5, 6]);
    let (_, p) = property(path, b"uncC");
    assert!(matches!(p, UncvProperty::FrameConfig(_)));
}

#[test]
fn palette_item() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-pal.heic:
    //   <Component type="10" name="Palette"/> then 4, 5, 6
    //   <ComponentPaletteBox Size="66" ...>
    //   <Component index="1" bit_depth="8" .../> (indices 1, 2, 3)
    let path = "mp4/uncv/gpac-unci-pal.heic";
    assert_eq!(types(path), vec![10, 4, 5, 6]);
    let raw = one(path, b"cpal");
    assert_eq!(raw.len(), 66);
    let cpal = ComponentPaletteBox::parse(&raw).expect("cpal");
    let comps: Vec<_> = cpal
        .components()
        .iter()
        .map(|c| (c.component_index, c.bit_depth_minus_one))
        .collect();
    assert_eq!(comps, vec![(1, 7), (2, 7), (3, 7)]);
    assert_eq!(cpal.values().len(), 10);
    assert_eq!(cpal.values()[0], vec![0xFF, 0, 0]);
    assert_eq!(bytes_of(&cpal), raw);
    property(path, b"cpal");
}

#[test]
fn filter_array_pattern_item() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-bayer.heic:
    //   <Component type="11" name="FilterArray"/> then 4, 5, 6
    //   <ComponentPatternBox Size="48" ... pattern_width="2" pattern_height="2">
    //   <Component x="0" y="0" index="3" gain="1"/>
    let path = "mp4/uncv/gpac-unci-bayer.heic";
    assert_eq!(types(path), vec![11, 4, 5, 6]);
    let raw = one(path, b"cpat");
    let cpat = ComponentPatternBox::parse(&raw).expect("cpat");
    assert_eq!((cpat.width(), cpat.height()), (2, 2));
    assert_eq!(cpat.cells()[0].component_index, 3);
    assert!(cpat.cells().iter().all(|c| c.gain() == 1.0));
    assert_eq!(bytes_of(&cpat), raw);
    property(path, b"cpat");
}

#[test]
fn bad_pixel_map_item() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-bpm.heic:
    //   <SensorBadPixelsMap Size="45" ... component_count="0" correction_applied="0"
    //    bad_rows="3 " bad_cols="2 " bad_pixels="5x4 ">
    let path = "mp4/uncv/gpac-unci-bpm.heic";
    let raw = one(path, b"sbpm");
    let sbpm = SensorBadPixelsMapBox::parse(&raw).expect("sbpm");
    assert!(sbpm.component_indices().is_empty());
    assert!(!sbpm.correction_applied());
    assert_eq!(sbpm.bad_rows(), &[3]);
    assert_eq!(sbpm.bad_columns(), &[2]);
    assert_eq!(sbpm.bad_pixels(), &[(5, 4)]);
    assert_eq!(bytes_of(&sbpm), raw);
    property(path, b"sbpm");
}

#[test]
fn chroma_location_and_frame_packing_items() {
    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-cloc.heic:
    //   <Component type="1" name="Y"/> type="2" U/Cb, type="3" V/Cr
    //   <UncompressedFrameConfigBox ... sampling_type="2" interleave_type="0" ...>
    //   <ChromaLocationBox Size="13" ... chroma_location="2">
    let path = "mp4/uncv/gpac-unci-cloc.heic";
    assert_eq!(types(path), vec![1, 2, 3]);
    let (_, p) = property(path, b"uncC");
    let UncvProperty::FrameConfig(config) = p else {
        panic!()
    };
    let layout = config.layout().expect("version 0");
    assert_eq!((layout.sampling_type, layout.interleave_type), (2, 0));
    let raw = one(path, b"cloc");
    let cloc = ChromaLocationBox::parse(&raw).expect("cloc");
    assert_eq!(cloc.chroma_location(), 2);
    assert_eq!(bytes_of(&cloc), raw);

    // MP4Box -diso fixtures/mp4/uncv/gpac-unci-stereo.heic:
    //   <FramePackingInfoBox Size="14" ... video_frame_packing="3"
    //    PackedContentInterpretationType="1" QuincunxSamplingFlag="0">
    let path = "mp4/uncv/gpac-unci-stereo.heic";
    let raw = one(path, b"fpac");
    let fpac = FramePackingInfoBox::parse(&raw).expect("fpac");
    assert_eq!(fpac.video_frame_packing(), 3);
    assert_eq!(fpac.packed_content_interpretation_type(), 1);
    assert!(!fpac.quincunx_sampling());
    assert_eq!(bytes_of(&fpac), raw);
    let _ = UncompressedFrameConfigBox::parse(&one(path, b"uncC")).expect("uncC");
}
