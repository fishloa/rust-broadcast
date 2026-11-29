//! JP2 files (Rec. ITU-T T.800 (06/2019) Annex I) read whole through
//! `jp2::Jp2File`: two OpenJPEG files and two with the optional header boxes
//! added. Each value is the one `exiftool -v2` (or the box bytes, for `cdef`
//! and `cmap`, which exiftool does not decode) reports, quoted beside it, and
//! every file writes back byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::jp2::{
    ChannelType, ColourMethod, EnumeratedColourspace, Jp2Box, Jp2File, Jp2HeaderChild, MappingType,
    ResolutionKind, UuidInfoChild,
};
use isobmff::registered::Brand;

fn read(path: &str) -> (Vec<u8>, Jp2File) {
    let bytes = test_fixtures::read(path);
    let file = Jp2File::parse(&bytes).expect("jp2");
    let mut again = vec![0u8; file.serialized_len()];
    let n = file.serialize_into(&mut again).expect("serialize");
    assert_eq!(&again[..n], &bytes[..], "{path}: byte-exact round trip");
    (bytes, file)
}

fn header(file: &Jp2File) -> &[Jp2HeaderChild] {
    file.header().expect("jp2h").children()
}

#[test]
fn openjpeg_rgb_file() {
    // exiftool -v2 fixtures/mp4/jp2/opj-rgb.jp2:
    //   MajorBrand = jp2 ; CompatibleBrands = jp2
    //   ImageHeight = 24 ; ImageWidth = 32 ; NumberOfComponents = 3
    //   BitsPerComponent = 7 (8 Bits, Unsigned) ; Compression = 7
    //   ColorSpecMethod = 1 ; ColorSpace = 16 (sRGB)
    let (_, file) = read("mp4/jp2/opj-rgb.jp2");
    match file.boxes() {
        [
            Jp2Box::Signature(sig),
            Jp2Box::FileType(ftyp),
            Jp2Box::Header(_),
            Jp2Box::Codestream(c),
        ] => {
            assert!(sig.is_valid());
            assert_eq!(ftyp.major_brand_type(), Brand::Jp2);
            assert_eq!(c.codestream()[..2], [0xFF, 0x4F]);
        }
        other => panic!("{other:?}"),
    }
    let ihdr = file.header().and_then(|h| h.image_header()).expect("ihdr");
    assert_eq!(
        (ihdr.height(), ihdr.width(), ihdr.components()),
        (24, 32, 3)
    );
    let depth = ihdr.precision().expect("uniform depth");
    assert_eq!((depth.signed(), depth.bit_depth()), (false, 8));
    assert_eq!(ihdr.compression(), 7);
    match &header(&file)[1] {
        Jp2HeaderChild::Colour(c) => {
            assert_eq!(
                c.method(),
                &ColourMethod::Enumerated(EnumeratedColourspace::Srgb)
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn openjpeg_opacity_channel() {
    // cdef body: 0004 | 0000 0000 0001 | 0001 0000 0002 | 0002 0000 0003 | 0003 0001 0000
    // (N = 4; channels 0-2 colour R, G, B; channel 3 opacity for the whole image)
    let (_, file) = read("mp4/jp2/opj-rgba.jp2");
    let cdef = header(&file)
        .iter()
        .find_map(|c| match c {
            Jp2HeaderChild::ChannelDefinition(d) => Some(d),
            _ => None,
        })
        .expect("cdef");
    let defs: Vec<_> = cdef
        .definitions()
        .iter()
        .map(|d| (d.channel, d.channel_type, d.association))
        .collect();
    assert_eq!(
        defs,
        vec![
            (0, ChannelType::Colour, 1),
            (1, ChannelType::Colour, 2),
            (2, ChannelType::Colour, 3),
            (3, ChannelType::Opacity, 0),
        ]
    );
}

#[test]
fn palette_resolution_and_uuid_info() {
    // exiftool -v2 fixtures/mp4/jp2/palette-res-uinf.jp2:
    //   NumberOfComponents = 1 ; ColorSpace = 16
    //   - Tag 'pclr' (774 bytes) ; - Tag 'cmap' (12 bytes)
    //   CaptureYResolution = 11811 ; CaptureXResolution = 11811 ; ...Unit = 0
    //   DisplayYResolution = 0.2834646 ; DisplayYResolutionUnit = 4
    //   URL = http://example.com/jp2-vendor ; Note = own work
    let (_, file) = read("mp4/jp2/palette-res-uinf.jp2");
    let children = header(&file);
    let palette = children
        .iter()
        .find_map(|c| match c {
            Jp2HeaderChild::Palette(p) => Some(p),
            _ => None,
        })
        .expect("pclr");
    assert_eq!(palette.entries().len(), 256);
    assert_eq!(palette.depths().len(), 3);
    assert!(palette.depths().iter().all(|d| d.bit_depth() == 8));
    assert_eq!(palette.entries()[1], vec![1, 254, 3]);
    let cmap = children
        .iter()
        .find_map(|c| match c {
            Jp2HeaderChild::ComponentMapping(m) => Some(m),
            _ => None,
        })
        .expect("cmap");
    let mapping: Vec<_> = cmap
        .channels()
        .iter()
        .map(|m| (m.component, m.mapping_type, m.palette_column))
        .collect();
    assert_eq!(
        mapping,
        vec![
            (0, MappingType::Palette, 0),
            (0, MappingType::Palette, 1),
            (0, MappingType::Palette, 2),
        ]
    );
    let res = children
        .iter()
        .find_map(|c| match c {
            Jp2HeaderChild::Resolution(r) => Some(r),
            _ => None,
        })
        .expect("res");
    let capture = res.grid(ResolutionKind::Capture).expect("resc");
    assert_eq!(capture.vertical(), (11811, 1, 0));
    assert_eq!(capture.horizontal(), (11811, 1, 0));
    let display = res.grid(ResolutionKind::DefaultDisplay).expect("resd");
    assert_eq!(display.vertical(), (72, 254, 4));
    let uinf = file
        .boxes()
        .iter()
        .find_map(|b| match b {
            Jp2Box::UuidInfo(u) => Some(u),
            _ => None,
        })
        .expect("uinf");
    match uinf.children() {
        [UuidInfoChild::List(list), UuidInfoChild::Url(url)] => {
            assert_eq!(list.ids().len(), 1);
            assert_eq!(list.ids()[0][..2], [0xBE, 0x7A]);
            assert_eq!(url.location, b"http://example.com/jp2-vendor\0");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(file.boxes().last(), Some(Jp2Box::Other(xml)) if &xml.box_type == b"xml "));
}

#[test]
fn bits_per_component_box() {
    // exiftool: BitsPerComponent : Variable (ihdr BPC = 255); bpcc body 07 07 07.
    let (_, file) = read("mp4/jp2/bpcc-rgb.jp2");
    let ihdr = file.header().and_then(|h| h.image_header()).expect("ihdr");
    assert_eq!(ihdr.bits_per_component(), 255);
    assert!(ihdr.precision().is_none());
    match &header(&file)[1] {
        Jp2HeaderChild::BitsPerComponent(b) => {
            assert_eq!(b.precisions().len(), 3);
            assert!(
                b.precisions()
                    .iter()
                    .all(|p| p.bit_depth() == 8 && !p.signed())
            );
        }
        other => panic!("{other:?}"),
    }
}
