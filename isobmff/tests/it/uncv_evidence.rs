//! Uncompressed video boxes (`uncv`, `cmpd`, `uncC`, `cpal`, `cpat`, `sbpm`,
//! `cloc`, `fpac`) checked against the files GPAC 26.07 `uncvg` writes and
//! `MP4Box -diso` dumps. GPAC is the only installed implementation that reads
//! or writes them; every field is therefore single-source in
//! `private/specs-verified/de-facto/isobmff/uncv.md`.

use std::process::Command;

use broadcast_core::{Parse, Serialize};
use isobmff::image::ItemProperty;
use isobmff::init_segment::SampleEntryVariant;
use isobmff::uncv::{
    ChromaLocationBox, ComponentDefinitionBox, ComponentPaletteBox, ComponentPatternBox,
    FramePackingInfoBox, SensorBadPixelsMapBox, UncompressedFrameConfigBox, UncvProperty,
};

const DIR: &str = "mp4/uncv";
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn boxes_of(data: &[u8], code: &[u8; 4]) -> Vec<Vec<u8>> {
    fn walk(data: &[u8], code: &[u8; 4], out: &mut Vec<Vec<u8>>) {
        let mut pos = 0usize;
        while pos + 8 <= data.len() {
            let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                as usize;
            if size < 8 || pos + size > data.len() {
                break;
            }
            let boxed = &data[pos..pos + size];
            let fourcc = &boxed[4..8];
            if fourcc == code {
                out.push(boxed.to_vec());
            }
            match fourcc {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => walk(&boxed[8..], code, out),
                b"stsd" => walk(&boxed[16..], code, out),
                b"meta" => walk(&boxed[12..], code, out),
                b"iprp" | b"ipco" | b"sinf" | b"schi" => walk(&boxed[8..], code, out),
                b"uncv" => walk(&boxed[86..], code, out),
                _ => {}
            }
            pos += size;
        }
    }
    let mut out = Vec::new();
    walk(data, code, &mut out);
    out
}

fn one_box(path: &str, code: &[u8; 4]) -> Vec<u8> {
    let data = test_fixtures::read(path);
    let mut found = boxes_of(&data, code);
    assert!(!found.is_empty(), "{path}: no {code:?}");
    found.remove(0)
}

fn files() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(test_fixtures::path(DIR))
        .expect("uncv fixture dir")
        .map(|e| e.expect("entry").file_name().into_string().expect("name"))
        .filter(|n| n.ends_with(".heic") || n.ends_with(".mp4"))
        .collect();
    names.sort();
    names
}

#[test]
fn every_tool_written_uncv_file_parses_and_rewrites_byte_for_byte() {
    let names = files();
    assert!(names.len() >= 7, "seven GPAC files: {names:?}");
    for name in &names {
        let path = format!("{DIR}/{name}");
        let data = test_fixtures::read(&path);
        let mut boxes = 0usize;
        for code in [
            b"cmpd", b"uncC", b"cpal", b"cpat", b"sbpm", b"cloc", b"fpac",
        ] {
            let found = boxes_of(&data, code);
            for raw in &found {
                boxes += 1;
                let property = match ItemProperty::parse_box(raw) {
                    Ok(ItemProperty::Uncompressed(p)) => {
                        assert_eq!(bytes_of(&p), *raw, "{name} {code:?}");
                        p
                    }
                    other => UncvProperty::parse(raw).unwrap_or_else(|e| {
                        panic!("{name} {code:?}: {other:?} {e:?}");
                    }),
                };
                assert_eq!(property.fourcc(), *code, "{name}");
                assert_eq!(bytes_of(&property), *raw, "{name} {code:?}");
            }
            if code == b"cmpd" || code == b"uncC" {
                assert!(!found.is_empty(), "{name} has {code:?}");
            }
        }
        assert!(boxes >= 2, "{name}");
    }
}

#[test]
fn the_uncv_track_entry_keeps_the_gpac_fixed_fields() {
    let path = format!("{DIR}/gpac-uncv-rgb.mp4");
    let raw = one_box(&path, b"uncv");
    let SampleEntryVariant::Uncv(entry) =
        isobmff::init_segment::sample_entry_variant(&raw).expect("uncv entry")
    else {
        panic!("expected Uncv");
    };
    assert_eq!(bytes_of(entry.as_ref()), raw);
    let visual = entry.visual();
    assert_eq!((visual.width, visual.height), (16, 8));
    assert!(
        String::from_utf8_lossy(&visual.compressorname[1..10]) == "Raw Video",
        "compressor name {:?}",
        visual.compressorname
    );
    let children: Vec<[u8; 4]> = entry
        .children()
        .iter()
        .map(|c| match c {
            isobmff::uncv::UncvEntryChild::Uncv(p) => p.fourcc(),
            isobmff::uncv::UncvEntryChild::Other(o) => o.box_type,
            _ => [0; 4],
        })
        .collect();
    assert_eq!(children, vec![*b"cmpd", *b"uncC", *b"btrt"]);
}

#[test]
fn the_typed_fields_match_the_recorded_gpac_dumps() {
    let raw = one_box(&format!("{DIR}/gpac-unci-pal.heic"), b"cpal");
    let cpal = ComponentPaletteBox::parse(&raw).expect("cpal");
    assert_eq!(cpal.components().len(), 3);
    assert_eq!(
        cpal.components()
            .iter()
            .map(|c| (c.component_index, c.bit_depth_minus_one, c.format))
            .collect::<Vec<_>>(),
        vec![(1, 7, 0), (2, 7, 0), (3, 7, 0)]
    );
    assert_eq!(cpal.values().len(), 10);
    assert_eq!(cpal.values()[1], vec![0, 128, 0]);

    let raw = one_box(&format!("{DIR}/gpac-unci-bayer.heic"), b"cpat");
    let cpat = ComponentPatternBox::parse(&raw).expect("cpat");
    assert_eq!((cpat.width(), cpat.height()), (2, 2));
    assert_eq!(
        cpat.cells()
            .iter()
            .map(|c| (c.component_index, c.gain()))
            .collect::<Vec<_>>(),
        vec![(3, 1.0), (2, 1.0), (2, 1.0), (1, 1.0)]
    );

    let raw = one_box(&format!("{DIR}/gpac-unci-bpm.heic"), b"sbpm");
    let sbpm = SensorBadPixelsMapBox::parse(&raw).expect("sbpm");
    assert!(sbpm.component_indices().is_empty());
    assert!(!sbpm.correction_applied());
    assert_eq!(sbpm.bad_rows(), &[3]);
    assert_eq!(sbpm.bad_columns(), &[2]);
    assert_eq!(sbpm.bad_pixels(), &[(5, 4)]);

    let raw = one_box(&format!("{DIR}/gpac-unci-cloc.heic"), b"cloc");
    assert_eq!(
        ChromaLocationBox::parse(&raw)
            .expect("cloc")
            .chroma_location(),
        2
    );

    let raw = one_box(&format!("{DIR}/gpac-unci-stereo.heic"), b"fpac");
    let fpac = FramePackingInfoBox::parse(&raw).expect("fpac");
    assert_eq!(fpac.video_frame_packing(), 3);
    assert_eq!(fpac.packed_content_interpretation_type(), 1);
    assert!(!fpac.quincunx_sampling());

    let raw = one_box(&format!("{DIR}/gpac-unci-cloc.heic"), b"uncC");
    let layout = UncompressedFrameConfigBox::parse(&raw)
        .expect("uncC")
        .layout()
        .expect("version 0")
        .clone();
    assert_eq!((layout.sampling_type, layout.interleave_type), (2, 0));

    let raw = one_box(&format!("{DIR}/gpac-unci-bayer.heic"), b"cmpd");
    let cmpd = ComponentDefinitionBox::parse(&raw).expect("cmpd");
    assert_eq!(
        cmpd.components()
            .iter()
            .map(|c| c.component_type())
            .collect::<Vec<_>>(),
        vec![11, 4, 5, 6]
    );
}

fn gpac_diso(file: &std::path::Path) -> String {
    let xml = file.with_extension("xml");
    let mut cmd = Command::new(test_fixtures::process::tool("MP4Box"));
    cmd.arg("-diso").arg("-out").arg(&xml).arg(file);
    let out = test_fixtures::process::output_bounded(&mut cmd, TOOL_DEADLINE).expect("MP4Box");
    assert!(
        out.status.success(),
        "MP4Box -diso: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&xml).expect("diso output");
    let _ = std::fs::remove_file(&xml);
    text
}

fn attr(element: &str, key: &str) -> Option<String> {
    let needle = format!(" {key}=\"");
    let from = element.find(&needle)? + needle.len();
    let len = element[from..].find('"')?;
    Some(element[from..from + len].to_owned())
}

#[test]
fn mp4box_dumps_the_uncv_fields_as_we_parse_them() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-uncv");
    for name in files() {
        let path = format!("{DIR}/{name}");
        let data = test_fixtures::read(&path);
        let file = scratch.path().join(&name);
        std::fs::write(&file, &data).expect("write");
        let xml = gpac_diso(&file);
        let line = xml
            .lines()
            .find(|l| l.contains("<UncompressedFrameConfigBox "))
            .unwrap_or_else(|| panic!("{name}: no uncC in dump"));
        let raw = one_box(&path, b"uncC");
        let config = UncompressedFrameConfigBox::parse(&raw).expect("uncC");
        let layout = config.layout().expect("version 0");
        assert_eq!(attr(line, "version").unwrap(), config.version().to_string());
        assert_eq!(
            attr(line, "sampling_type").unwrap(),
            layout.sampling_type.to_string(),
            "{name}"
        );
        assert_eq!(
            attr(line, "interleave_type").unwrap(),
            layout.interleave_type.to_string(),
            "{name}"
        );
        assert_eq!(
            attr(line, "block_size").unwrap(),
            layout.block_size.to_string()
        );
        let check = |key: &str, value: bool| {
            assert_eq!(
                attr(line, key).as_deref() == Some("1"),
                value,
                "{name} {key}"
            );
        };
        check(
            "components_little_endian",
            layout.components_little_endian(),
        );
        check("block_pad_lsb", layout.block_pad_lsb());
        check("block_little_endian", layout.block_little_endian());
        check("block_reversed", layout.block_reversed());
        check("pad_unknown", layout.pad_unknown());
        assert_eq!(
            attr(line, "num_tile_cols_minus_one").unwrap(),
            layout.num_tile_cols_minus_one.to_string(),
            "{name}"
        );
        assert_eq!(
            attr(line, "num_tile_rows_minus_one").unwrap(),
            layout.num_tile_rows_minus_one.to_string(),
            "{name}"
        );
        assert_eq!(
            attr(line, "row_align_size").unwrap(),
            layout.row_align_size.to_string()
        );
        let count = xml.matches("<ComponentInfo ").count();
        assert_eq!(
            count,
            layout.components.len(),
            "{name} component info lines"
        );
    }
}

#[test]
fn mp4box_reads_back_the_uncv_fields_we_change() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    let path = format!("{DIR}/gpac-unci-rgb.heic");
    let data = test_fixtures::read(&path);
    let raw = one_box(&path, b"uncC");
    let config = UncompressedFrameConfigBox::parse(&raw).expect("uncC");
    let layout = config.layout().expect("layout").clone();
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-uncv-reverse");
    let mut changed_layout = layout.clone();
    changed_layout.sampling_type = 1;
    changed_layout.interleave_type = 2;
    let changed = UncompressedFrameConfigBox::new(config.profile(), changed_layout);
    let new_raw = bytes_of(&changed);
    assert_eq!(new_raw.len(), raw.len());
    let mut whole = data.clone();
    let at = whole
        .windows(raw.len())
        .position(|w| w == raw.as_slice())
        .expect("uncC bytes");
    whole[at..at + raw.len()].copy_from_slice(&new_raw);
    let file = scratch.path().join("changed.heic");
    std::fs::write(&file, &whole).expect("write");
    let xml = gpac_diso(&file);
    let line = xml
        .lines()
        .find(|l| l.contains("<UncompressedFrameConfigBox "))
        .expect("uncC line");
    assert_eq!(attr(line, "sampling_type").as_deref(), Some("1"), "{xml}");
    assert_eq!(attr(line, "interleave_type").as_deref(), Some("2"), "{xml}");
}
