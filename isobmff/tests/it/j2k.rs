//! JPEG 2000 in HEIF (ITU-T T.815): files `heif-enc` (libheif 1.23.1 over
//! OpenJPEG 2.5.4) wrote, see `fixtures/j2k/PROVENANCE.md`. The brands, sizes
//! and pixel depths asserted come from `heif-info`, `exiftool` and `ffprobe`;
//! the channel table is read from the box bytes (no installed tool prints
//! it). The `j2kL`, `j2kP`, `cmap`/`pclr` and `lsel` cases have no writer and
//! use values built by hand from the 2021 edition of T.815, and say so.

use broadcast_core::{Parse, Serialize};
use isobmff::ReaderConfig;
use isobmff::driver::{DriverStep, FileReader};
use isobmff::image::ItemProperty;
use isobmff::init_segment::SampleEntryVariant;
use isobmff::item::{ItemId, ItemType};
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep, StillImage};
use isobmff::j2k::{
    J2kEntryChild, J2kHeaderBox, J2kHeaderChild, J2kLayer, J2kLayersBox, J2kPrefixBox,
    J2kSampleEntry,
};
use isobmff::jp2::{ChannelDefinition, ChannelDefinitionBox, ChannelType};

fn bytes_of<T: Serialize<Error = isobmff::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn boxed(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(code);
    out.extend_from_slice(body);
    out
}

fn load(name: &str) -> (Vec<u8>, StillImage) {
    let bytes = test_fixtures::read(name);
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &bytes[start..start + len])
                    .expect("supply");
            }
            ItemStep::Loaded(image) => {
                let image = image.clone();
                return (bytes, image);
            }
            ItemStep::Damage(damage) => panic!("unexpected damage: {damage:?}"),
            ItemStep::Done => panic!("done without a model"),
            _ => panic!("unexpected step"),
        }
    }
}

fn header_of(image: &StillImage, id: u32) -> (J2kHeaderBox, bool) {
    let item = image.item(ItemId::new(id)).expect("item");
    item.properties()
        .iter()
        .find_map(|p| match p.property() {
            ItemProperty::J2kH(header) => Some((header.clone(), p.essential())),
            _ => None,
        })
        .expect("a j2kH property")
}

fn three_colour_channels() -> Vec<ChannelDefinition> {
    (0..3)
        .map(|i| ChannelDefinition::new(i, ChannelType::Colour, i + 1))
        .collect()
}

#[test]
fn a_j2k1_item_carries_a_typed_header_the_tools_agree_with() {
    let (bytes, image) = load("j2k/j2k.heif");
    let brands = image.brands().expect("brands");
    assert_eq!(&brands.major_brand, b"j2ki");
    assert_eq!(brands.compatible_brands, [*b"mif1", *b"j2ki", *b"miaf"]);
    let item = image.item(ItemId::new(1)).expect("item 1");
    assert_eq!(item.item_type(), ItemType::J2k1);
    assert_eq!(item.item_type().fourcc(), *b"j2k1");
    assert_eq!(image.image_size(ItemId::new(1)), Some((64, 48)));
    assert_eq!(image.pixel_bits(ItemId::new(1)), Some(&[8u8, 8, 8][..]));

    let codes: Vec<([u8; 4], bool)> = item
        .properties()
        .iter()
        .map(|p| (p.property().fourcc(), p.essential()))
        .collect();
    assert_eq!(
        codes,
        [
            (*b"j2kH", true),
            (*b"colr", false),
            (*b"ispe", false),
            (*b"pixi", false)
        ]
    );
    let (header, essential) = header_of(&image, 1);
    assert!(essential);
    assert_eq!(
        header.channels().expect("cdef").definitions(),
        three_colour_channels()
    );
    assert!(header.components().is_none() && header.palette().is_none());
    assert!(header.layers().is_none() && header.trailing().is_empty());
    assert_eq!(header.children().len(), 1);

    let out = test_harness::still_image::reemit_into(&image, &bytes).expect("re-emit");
    assert_eq!(out, bytes);
}

#[test]
fn the_alpha_file_has_a_header_on_each_item() {
    let (bytes, image) = load("j2k/j2ka.heif");
    assert_eq!(image.items().len(), 2);
    for item in image.items() {
        assert_eq!(item.item_type(), ItemType::J2k1);
    }
    let (primary, _) = header_of(&image, 1);
    assert_eq!(primary.channels().expect("cdef").definitions().len(), 3);
    let (aux, essential) = header_of(&image, 2);
    assert!(essential);
    assert_eq!(
        aux.channels().expect("cdef").definitions(),
        [ChannelDefinition::new(0, ChannelType::Colour, 1)]
    );
    let out = test_harness::still_image::reemit_into(&image, &bytes).expect("re-emit");
    assert_eq!(out, bytes);
}

#[test]
fn the_lossless_file_round_trips() {
    let (bytes, image) = load("j2k/j2kl.heif");
    let (header, _) = header_of(&image, 1);
    assert_eq!(header.channels().expect("cdef").definitions().len(), 3);
    let out = test_harness::still_image::reemit_into(&image, &bytes).expect("re-emit");
    assert_eq!(out, bytes);
}

#[test]
fn the_item_data_is_a_bare_codestream_as_the_writer_wrote_it() {
    let (bytes, image) = load("j2k/j2k.heif");
    let data =
        test_harness::still_image::data_bytes(&image, ItemId::new(1), &bytes).expect("item data");
    assert_eq!(&data[..4], &[0xFF, 0x4F, 0xFF, 0x51]);
}

fn sequence_entry() -> (Vec<u8>, J2kSampleEntry) {
    let bytes = test_fixtures::read("j2k/j2is.heif");
    let mut reader = FileReader::new(
        std::io::Cursor::new(bytes),
        ReaderConfig::new(test_harness::isobmff_limits()),
    )
    .expect("open");
    let mut found = None;
    let mut samples = 0usize;
    loop {
        match reader.step().expect("step") {
            DriverStep::Tracks(tracks) => {
                for track in tracks {
                    for entry in &track.entries {
                        if let Some(SampleEntryVariant::J2ki(typed)) = &entry.typed {
                            assert_eq!(entry.fourcc, *b"j2ki");
                            found = Some((entry.body.clone(), (**typed).clone()));
                        }
                    }
                }
            }
            DriverStep::Sample(_) => samples += 1,
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert_eq!(samples, 3);
    found.expect("a j2ki entry")
}

#[test]
fn the_sequence_sample_entry_is_typed_and_writes_back() {
    let (body, entry) = sequence_entry();
    assert_eq!((entry.visual().width, entry.visual().height), (64, 48));
    assert_eq!(&entry.visual().compressorname[..9], b"\x08JPEG2000");
    let header = entry.header().expect("j2kH");
    assert_eq!(
        header.channels().expect("cdef").definitions(),
        three_colour_channels()
    );
    assert!(entry.prefix().is_none());
    assert!(
        entry
            .children()
            .iter()
            .any(|c| matches!(c, J2kEntryChild::Other(b) if b.box_type == *b"ccst"))
    );
    assert_eq!(bytes_of(&entry), body);
}

#[test]
fn the_sequence_file_brands_match_the_tools() {
    let bytes = test_fixtures::read("j2k/j2is.heif");
    let ftyp = isobmff::segments::FileTypeBox::parse_box(&bytes[..0x28]).expect("ftyp");
    assert_eq!(&ftyp.major_brand, b"j2is");
    assert_eq!(
        ftyp.compatible_brands,
        [*b"mif1", *b"j2ki", *b"miaf", *b"msf1", *b"isom", *b"j2is"]
    );
}

#[test]
fn a_changed_channel_changes_exactly_its_bytes() {
    let (_, image) = load("j2k/j2k.heif");
    let (header, _) = header_of(&image, 1);
    let original = bytes_of(&header);
    let mut channels = three_colour_channels();
    channels[1] = ChannelDefinition::new(1, ChannelType::Opacity, 2);
    let changed = J2kHeaderBox::new(vec![J2kHeaderChild::Channels(ChannelDefinitionBox::new(
        channels,
    ))]);
    let other = bytes_of(&changed);
    assert_eq!(original.len(), other.len());
    let differing: Vec<usize> = (0..original.len())
        .filter(|&i| original[i] != other[i])
        .collect();
    assert_eq!(differing.len(), 1);
}

/// No installed tool writes `j2kL`: the bytes follow clause 6.4.2.
#[test]
fn a_layers_box_built_from_the_syntax_table_round_trips() {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&2u16.to_be_bytes());
    for (id, discard, layers) in [(7u16, 1u8, 3u16), (9, 0, 12)] {
        body.extend_from_slice(&id.to_be_bytes());
        body.push(discard);
        body.extend_from_slice(&layers.to_be_bytes());
    }
    let bytes = boxed(b"j2kL", &body);
    let parsed = J2kLayersBox::parse(&bytes).expect("j2kL");
    assert_eq!(
        parsed.layers(),
        [J2kLayer::new(7, 1, 3), J2kLayer::new(9, 0, 12)]
    );
    assert_eq!(parsed.layer(9).expect("layer 9").decode_layers(), 12);
    assert_eq!(parsed.layer(9).expect("layer 9").discard_levels(), 0);
    assert!(parsed.layer(8).is_none());
    assert_eq!(bytes_of(&parsed), bytes);
    assert_eq!(
        bytes_of(&J2kLayersBox::new(vec![
            J2kLayer::new(7, 1, 3),
            J2kLayer::new(9, 0, 12)
        ])),
        bytes
    );
}

/// The FullBox version and flags, the reserved tail and duplicate ids are
/// carried as read.
#[test]
fn a_layers_box_keeps_version_flags_trailing_bytes_and_duplicate_ids() {
    let mut body = vec![2, 0xAB, 0xCD, 0xEF];
    body.extend_from_slice(&2u16.to_be_bytes());
    for _ in 0..2 {
        body.extend_from_slice(&[0, 5, 4, 0, 6]);
    }
    body.extend_from_slice(&[0xDE, 0xAD]);
    let bytes = boxed(b"j2kL", &body);
    let parsed = J2kLayersBox::parse(&bytes).expect("j2kL");
    assert_eq!((parsed.version(), parsed.flags()), (2, 0x00AB_CDEF));
    assert_eq!(parsed.layers().len(), 2);
    assert_eq!(parsed.layers()[0], parsed.layers()[1]);
    assert_eq!(parsed.trailing(), &[0xDE, 0xAD]);
    assert_eq!(bytes_of(&parsed), bytes);

    let too_many = boxed(b"j2kL", &[0, 0, 0, 0, 0xFF, 0xFF, 1]);
    assert!(J2kLayersBox::parse(&too_many).is_err());
}

/// A header holding every field, an unknown child and trailing bytes: built
/// by hand, since no installed tool writes `cmap`, `pclr` or `j2kL`.
#[test]
fn a_header_with_every_field_unknown_children_and_trailing_bytes_round_trips() {
    let cdef = {
        let mut body = 1u16.to_be_bytes().to_vec();
        for v in [0u16, 0, 1] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        boxed(b"cdef", &body)
    };
    let cmap = {
        let mut body = Vec::new();
        body.extend_from_slice(&0u16.to_be_bytes());
        body.extend_from_slice(&[1, 0]);
        boxed(b"cmap", &body)
    };
    let pclr = {
        let mut body = 1u16.to_be_bytes().to_vec();
        body.push(1);
        body.push(7);
        body.extend_from_slice(&[0x10, 0x20]);
        boxed(b"pclr", &body)
    };
    let layers = {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(&1u16.to_be_bytes());
        body.extend_from_slice(&[0, 4, 2, 0, 5]);
        boxed(b"j2kL", &body)
    };
    let unknown = boxed(b"zzzz", &[1, 2, 3]);
    let mut body = [cdef, cmap, pclr, layers, unknown].concat();
    body.extend_from_slice(&[9, 9, 9]);
    let bytes = boxed(b"j2kH", &body);
    let header = J2kHeaderBox::parse(&bytes).expect("j2kH");
    assert!(header.channels().is_some() && header.components().is_some());
    assert!(header.palette().is_some());
    assert_eq!(
        header
            .layers()
            .expect("j2kL")
            .layer(4)
            .expect("layer")
            .decode_layers(),
        5
    );
    assert!(matches!(
        header.children().last(),
        Some(J2kHeaderChild::Other(_))
    ));
    assert_eq!(header.trailing(), &[9, 9, 9]);
    assert_eq!(bytes_of(&header), bytes);

    let property = ItemProperty::parse_box(&bytes).expect("property");
    assert!(matches!(property, ItemProperty::J2kH(_)));
    assert_eq!(bytes_of(&property), bytes);
}

#[test]
fn a_child_that_would_not_write_back_stays_opaque() {
    let bad_cdef = boxed(b"cdef", &[0, 5, 0, 0]);
    let bytes = boxed(b"j2kH", &bad_cdef);
    let header = J2kHeaderBox::parse(&bytes).expect("j2kH");
    assert!(matches!(header.children()[0], J2kHeaderChild::Other(_)));
    assert_eq!(bytes_of(&header), bytes);
}

#[test]
fn a_header_in_the_largesize_form_stays_opaque_as_an_item_property() {
    let inner = boxed(b"zzzz", &[1]);
    let mut bytes = 1u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"j2kH");
    bytes.extend_from_slice(&((16 + inner.len()) as u64).to_be_bytes());
    bytes.extend_from_slice(&inner);
    let property = ItemProperty::parse_box(&bytes).expect("property");
    assert!(matches!(property, ItemProperty::Opaque(_)));
    assert_eq!(bytes_of(&property), bytes);
}

/// The prefix box has no writer either (7.4.1).
#[test]
fn a_prefix_box_and_an_entry_with_one_round_trip() {
    let prefix_bytes = boxed(b"j2kP", &[0xFF, 0x4F, 0xFF, 0x51]);
    let prefix = J2kPrefixBox::parse(&prefix_bytes).expect("j2kP");
    assert_eq!(prefix.data(), &[0xFF, 0x4F, 0xFF, 0x51]);
    assert_eq!(bytes_of(&prefix), prefix_bytes);

    let entry = J2kSampleEntry::new(vec![
        J2kEntryChild::Header(J2kHeaderBox::new(vec![J2kHeaderChild::Channels(
            ChannelDefinitionBox::new(three_colour_channels()),
        )])),
        J2kEntryChild::Prefix(prefix),
    ])
    .with_dimensions(64, 48);
    let bytes = bytes_of(&entry);
    let again = J2kSampleEntry::parse(&bytes).expect("j2ki");
    assert_eq!(again, entry);
    assert_eq!(again.prefix().expect("j2kP").data().len(), 4);
    assert_eq!(bytes_of(&again), bytes);
    assert!(matches!(
        isobmff::init_segment::sample_entry_variant(&bytes).expect("variant"),
        SampleEntryVariant::J2ki(_)
    ));
}

#[test]
fn hostile_input_never_panics_and_round_trips_when_it_parses() {
    let mut inputs = Vec::new();
    let (_, image) = load("j2k/j2k.heif");
    inputs.push(bytes_of(&header_of(&image, 1).0));
    inputs.push(sequence_entry().0);
    inputs.push(boxed(b"j2kL", &[0, 0, 0, 0, 0, 1, 0, 1, 2, 0, 3]));
    for raw in &inputs {
        for cut in 0..raw.len() {
            for_each_parser(&raw[..cut]);
        }
        for at in 0..raw.len() {
            let mut flipped = raw.clone();
            flipped[at] ^= 0xFF;
            for_each_parser(&flipped);
        }
    }
}

fn for_each_parser(bytes: &[u8]) {
    if let Ok(v) = J2kHeaderBox::parse(bytes) {
        assert_eq!(bytes_of(&v), bytes);
    }
    if let Ok(v) = J2kLayersBox::parse(bytes) {
        assert_eq!(bytes_of(&v), bytes);
    }
    if let Ok(v) = J2kPrefixBox::parse(bytes) {
        assert_eq!(bytes_of(&v), bytes);
    }
    if let Ok(v @ ItemProperty::J2kH(_)) = ItemProperty::parse_box(bytes) {
        assert_eq!(bytes_of(&v), bytes);
    }
    if let Ok(v) = J2kSampleEntry::parse(bytes) {
        let again = bytes_of(&v);
        assert_eq!(J2kSampleEntry::parse(&again).expect("again"), v);
    }
}

fn to_end_box(code: &[u8; 4], body: &[u8]) -> isobmff::box_support::OpaqueBox {
    let mut b = isobmff::box_support::OpaqueBox::new(*code, body.to_vec());
    b.to_end = true;
    b
}

fn plain_box(code: &[u8; 4], body: &[u8]) -> isobmff::box_support::OpaqueBox {
    isobmff::box_support::OpaqueBox::new(*code, body.to_vec())
}

#[test]
fn a_size_zero_child_built_before_another_does_not_swallow_it() {
    let header = J2kHeaderBox::new(vec![
        J2kHeaderChild::Other(to_end_box(b"zzzz", &[1, 2])),
        J2kHeaderChild::Other(plain_box(b"yyyy", &[3])),
    ]);
    let again = J2kHeaderBox::parse(&bytes_of(&header)).expect("reparse");
    assert_eq!(again.children().len(), 2);

    let entry = J2kSampleEntry::new(vec![
        J2kEntryChild::Other(to_end_box(b"zzzz", &[1, 2])),
        J2kEntryChild::Other(plain_box(b"yyyy", &[3])),
    ]);
    let again = J2kSampleEntry::parse(&bytes_of(&entry)).expect("reparse");
    assert_eq!(again.children().len(), 2);

    let last_only = J2kSampleEntry::new(vec![J2kEntryChild::Other(to_end_box(b"zzzz", &[1]))]);
    let bytes = bytes_of(&last_only);
    assert_eq!(
        &bytes[bytes.len() - 9..bytes.len() - 5],
        &[0, 0, 0, 0],
        "a last child keeps its size 0"
    );
    assert_eq!(
        bytes_of(&J2kSampleEntry::parse(&bytes).expect("parse")),
        bytes
    );
}

#[test]
fn bytes_after_the_last_child_of_a_j2ki_entry_are_kept_and_make_a_size_zero_child_compact() {
    let (_, entry) = sequence_entry();
    let mut bytes = bytes_of(&entry);
    bytes.extend_from_slice(&[9, 9]);
    let size = u32::try_from(bytes.len()).expect("len").to_be_bytes();
    bytes[..4].copy_from_slice(&size);
    let parsed = J2kSampleEntry::parse(&bytes).expect("parse");
    assert_eq!(&parsed.visual().trailing[..], &[9, 9]);
    assert_eq!(bytes_of(&parsed), bytes);

    let built = J2kSampleEntry::new(vec![J2kEntryChild::Other(to_end_box(b"zzzz", &[1]))]);
    let mut bytes = bytes_of(&built);
    bytes.extend_from_slice(&[7]);
    let size = u32::try_from(bytes.len()).expect("len").to_be_bytes();
    bytes[..4].copy_from_slice(&size);
    let parsed = J2kSampleEntry::parse(&bytes).expect("parse");
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn a_layer_count_over_sixteen_bits_is_refused_not_wrapped() {
    let layers = J2kLayersBox::new(
        (0..=u32::from(u16::MAX))
            .map(|i| J2kLayer::new((i % 65535) as u16, 0, 1))
            .collect(),
    );
    let mut out = vec![0u8; layers.serialized_len()];
    assert!(layers.serialize_into(&mut out).is_err());
}
