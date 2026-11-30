//! Every constant of the channel label, bitmap, flag and layout tag tables
//! (`private/specs-verified/apple/isobmff/chan-audio-channel-layout.md`, Tables
//! H1, H2, H3 and H5) is a named constant of its type with the table's value,
//! and a value the tables do not list keeps its bits. The table text is loaded
//! through [`test_fixtures::spec_string`], so the test skips loudly when the
//! private repository is not checked out.

use isobmff::quicktime::{ChannelBitmap, ChannelFlags, ChannelLabel, ChannelLayoutTag};

const WHO: &str = "quicktime_chan_tables";
const SPEC: &str = "apple/isobmff/chan-audio-channel-layout.md";
const LABEL_ROWS: usize = 110;
const BITMAP_ROWS: usize = 27;
const FLAG_ROWS: usize = 4;
const TAG_ROWS: usize = 208;
const CHANNELS_MASK: u32 = 0xFFFF;

struct Row {
    cells: Vec<String>,
}

fn table(text: &str, heading: &str) -> Vec<Row> {
    let start = text.find(heading).expect("table heading");
    let section = &text[start..];
    let end = section[heading.len()..]
        .find("\n### ")
        .map_or(section.len(), |at| at + heading.len());
    section[..end]
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| Name"))
        .map(|line| Row {
            cells: line
                .trim_matches('|')
                .split(" | ")
                .map(|cell| cell.trim().trim_matches('|').trim().to_owned())
                .collect(),
        })
        .collect()
}

fn hex(cell: &str) -> u32 {
    u32::from_str_radix(cell.trim_start_matches("0x"), 16).expect("hex cell")
}

fn spec() -> Option<String> {
    test_fixtures::spec_string(SPEC, WHO)
}

#[test]
fn every_label_constant_is_named_with_its_value() {
    let Some(text) = spec() else { return };
    let rows = table(&text, "### H1:");
    assert_eq!(rows.len(), LABEL_ROWS);
    assert_eq!(ChannelLabel::TABLE.len(), LABEL_ROWS);
    let mut first_of: Vec<(u32, &str)> = Vec::new();
    for row in &rows {
        let (name, value) = (
            row.cells[0].as_str(),
            row.cells[2].parse::<u32>().expect("decimal"),
        );
        let label = ChannelLabel::from_value(value);
        assert!(
            !matches!(label, ChannelLabel::Reserved(_)),
            "{name} is named"
        );
        assert_eq!(label.value(), value, "{name}");
        assert!(
            ChannelLabel::TABLE.contains(&(name, label)),
            "{name} is in the constant table"
        );
        if !first_of.iter().any(|(v, _)| *v == value) {
            first_of.push((value, name));
            assert_eq!(label.name(), name, "{name} names its value");
            assert_eq!(label.to_string(), name);
        }
    }
}

#[test]
fn an_unlisted_label_keeps_its_value() {
    for value in [
        19,
        32,
        46,
        67,
        99,
        101,
        199,
        210,
        300,
        303,
        306,
        0xF000_0000,
        0xFFFF_FFFE,
    ] {
        let label = ChannelLabel::from_value(value);
        let reserved = !matches!(value, 0xF000_0000 | 0xFFFF_FFFE);
        assert_eq!(
            matches!(label, ChannelLabel::Reserved(_)),
            reserved,
            "{value}"
        );
        assert_eq!(label.value(), value);
    }
    assert_eq!(ChannelLabel::from_value(19), ChannelLabel::Reserved(19));
    assert_eq!(ChannelLabel::Reserved(19).to_string(), "reserved(0x13)");
    assert_eq!(
        ChannelLabel::LEFT_TOP_FRONT,
        ChannelLabel::VerticalHeightLeft
    );
}

#[test]
fn every_bitmap_and_flag_constant_has_its_bits() {
    let Some(text) = spec() else { return };
    let bitmap = table(&text, "### H2:");
    assert_eq!(bitmap.len(), BITMAP_ROWS);
    assert_eq!(ChannelBitmap::TABLE.len(), BITMAP_ROWS);
    for row in &bitmap {
        let (name, value) = (row.cells[0].as_str(), hex(&row.cells[2]));
        let found = ChannelBitmap::TABLE
            .iter()
            .find(|(listed, _)| *listed == name)
            .unwrap_or_else(|| panic!("{name} is in the bitmap table"));
        assert_eq!(found.1.bits(), value, "{name}");
        assert!(
            ChannelBitmap::from_bits(value).undefined_bits() == 0,
            "{name}"
        );
    }
    let flags = table(&text, "### H3:");
    assert_eq!(flags.len(), FLAG_ROWS);
    assert_eq!(ChannelFlags::TABLE.len(), FLAG_ROWS);
    for row in &flags {
        let (name, value) = (row.cells[0].as_str(), hex(&row.cells[2]));
        let found = ChannelFlags::TABLE
            .iter()
            .find(|(listed, _)| *listed == name)
            .unwrap_or_else(|| panic!("{name} is in the flag table"));
        assert_eq!(found.1.bits(), value, "{name}");
    }
    assert_eq!(ChannelFlags::from_bits(1 << 3).undefined_bits(), 1 << 3);
}

#[test]
fn every_layout_tag_constant_is_named_with_its_value_and_count() {
    let Some(text) = spec() else { return };
    let rows = table(&text, "### H5:");
    assert_eq!(rows.len(), TAG_ROWS);
    assert_eq!(ChannelLayoutTag::TABLE.len(), TAG_ROWS);
    let mut first_of: Vec<(u32, &str)> = Vec::new();
    for row in &rows {
        let name = row.cells[0].as_str();
        let value = hex(&row.cells[2]);
        let channels: u32 = row.cells[3].parse().expect("channels");
        let tag = ChannelLayoutTag::from_value(value);
        assert!(
            !matches!(tag, ChannelLayoutTag::Reserved(_)),
            "{name} is named"
        );
        assert_eq!(tag.value(), value, "{name}");
        assert_eq!(
            tag.value() & CHANNELS_MASK,
            channels,
            "{name} channel count"
        );
        assert!(
            ChannelLayoutTag::TABLE.contains(&(name, tag)),
            "{name} is in the constant table"
        );
        if !first_of.iter().any(|(v, _)| *v == value) {
            first_of.push((value, name));
            assert_eq!(tag.name(), name, "{name} names its value");
        }
    }
}

#[test]
fn a_layout_tag_states_the_channel_order_the_table_gives() {
    assert_eq!(
        ChannelLayoutTag::Mpeg5_1A.channel_order(),
        Some("L R C LFE Ls Rs")
    );
    assert_eq!(
        ChannelLayoutTag::Mpeg5_1D.channel_order(),
        Some("C L R Ls Rs LFE")
    );
    assert_eq!(ChannelLayoutTag::Stereo.channel_order(), Some("L R"));
    assert_eq!(ChannelLayoutTag::UseChannelBitmap.channel_order(), None);
    assert_eq!(
        ChannelLayoutTag::Reserved(0x0001_0002).channel_order(),
        None
    );
    assert_eq!(
        ChannelLayoutTag::Reserved(0x0001_0002).to_string(),
        "reserved(0x10002)"
    );
}

const COUNT_FAMILIES: [(u32, &str); 4] = [
    (0x0093, "DiscreteInOrder"),
    (0x00BE, "HOA_ACN_SN3D"),
    (0x00BF, "HOA_ACN_N3D"),
    (0xFFFF, "Unknown"),
];

#[test]
fn a_tag_completed_by_a_channel_count_keeps_family_and_count() {
    for (family, name) in COUNT_FAMILIES {
        for count in [0u32, 1, 2, 16, 0xFFFF] {
            let value = (family << 16) | count;
            let tag = ChannelLayoutTag::from_value(value);
            assert!(
                !matches!(tag, ChannelLayoutTag::Reserved(_)),
                "{name} {count}"
            );
            assert_eq!(tag.value(), value, "{name} {count}");
            assert_eq!(u32::from(tag.channel_count()), count, "{name} {count}");
            assert_eq!(tag.name(), name);
            assert_eq!(tag.to_string(), format!("{name}(0x{count:02X})"));
        }
    }
    assert_eq!(
        ChannelLayoutTag::from_value(0x0093_0005),
        ChannelLayoutTag::DiscreteInOrder(5)
    );
    assert_eq!(
        ChannelLayoutTag::from_value(0x0001_0002),
        ChannelLayoutTag::Reserved(0x0001_0002)
    );
}
