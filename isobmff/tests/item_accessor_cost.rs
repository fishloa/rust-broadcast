//! `thumbnails_of`, `auxiliary_images_of` and `regions_of` answer from the
//! references to the item asked about, with the results and order they always
//! had.
#![cfg(feature = "scan-counters")]

use broadcast_core::Profile;
use isobmff::Limits;
use isobmff::item::ItemId;
use isobmff::item::ReferenceType;
use isobmff::item_reader::{
    ItemReader, ItemReaderConfig, ItemStep, StillImage, references_examined_on_thread,
};

const MASTERS: u32 = 3_000;
const FIXTURES: [&str; 10] = [
    "heif/thumb.heic",
    "heif/plain.heic",
    "heif/alpha.heic",
    "heif/props.heic",
    "heif/sequence.heic",
    "heif/sips.heic",
    "heif/premult.heic",
    "heif/tiled.heic",
    "heif/collection.mp4",
    "heif/groups.mp4",
];

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(8 + body.len())
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut inner = vec![version, 0, 0, 0];
    inner.extend_from_slice(body);
    boxed(kind, &inner)
}

type Reference = ([u8; 4], u32, Vec<u32>);

fn build(items: &[(u32, [u8; 4])], refs: &[Reference]) -> Vec<u8> {
    let mut hdlr_body = vec![0u8; 4];
    hdlr_body.extend_from_slice(b"pict");
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.push(0);
    let mut iinf_body = u32::try_from(items.len())
        .expect("count")
        .to_be_bytes()
        .to_vec();
    for (id, ty) in items {
        let mut infe = id.to_be_bytes().to_vec();
        infe.extend_from_slice(&0u16.to_be_bytes());
        infe.extend_from_slice(ty);
        infe.push(0);
        iinf_body.extend_from_slice(&full(b"infe", 3, &infe));
    }
    let mut iref_body = Vec::new();
    for (ty, from, tos) in refs {
        let mut single = from.to_be_bytes().to_vec();
        single.extend_from_slice(&u16::try_from(tos.len()).expect("count").to_be_bytes());
        for to in tos {
            single.extend_from_slice(&to.to_be_bytes());
        }
        iref_body.extend_from_slice(&boxed(ty, &single));
    }
    let mut meta_body = full(b"hdlr", 0, &hdlr_body);
    meta_body.extend_from_slice(&full(b"pitm", 0, &1u16.to_be_bytes()));
    meta_body.extend_from_slice(&full(b"iinf", 1, &iinf_body));
    meta_body.extend_from_slice(&full(b"iref", 1, &iref_body));
    let mut ftyp = b"heic".to_vec();
    ftyp.extend_from_slice(&0u32.to_be_bytes());
    ftyp.extend_from_slice(b"mif1");
    let mut out = boxed(b"ftyp", &ftyp);
    out.extend_from_slice(&full(b"meta", 0, &meta_body));
    out
}

fn load(bytes: &[u8]) -> StillImage {
    let limits = Limits::for_profile(Profile::Server);
    let mut reader =
        ItemReader::new(ItemReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64)));
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = start + usize::try_from(range.len()).expect("len");
                reader
                    .supply(range.offset(), &bytes[start..end.min(bytes.len())])
                    .expect("supply");
            }
            ItemStep::Loaded(image) => return image.clone(),
            ItemStep::Done => panic!("no model"),
            _ => {}
        }
    }
}

fn ids(items: Vec<&isobmff::item_reader::Item>) -> Vec<u32> {
    items.into_iter().map(|item| item.id().get()).collect()
}

fn scanned(image: &StillImage, target: ItemId, kind: ReferenceType) -> Vec<u32> {
    image
        .items()
        .iter()
        .filter(|item| {
            item.references_out()
                .iter()
                .any(|r| r.reference_type() == kind && r.to() == target)
        })
        .map(|item| item.id().get())
        .collect()
}

#[test]
fn the_accessors_agree_with_a_scan_of_every_item_on_every_fixture() {
    let mut compared = 0usize;
    for name in FIXTURES {
        let image = load(&test_fixtures::read(name));
        for item in image.items() {
            let id = item.id();
            assert_eq!(
                ids(image.thumbnails_of(id)),
                scanned(&image, id, ReferenceType::Thmb),
                "{name} thmb {id:?}"
            );
            assert_eq!(
                ids(image.auxiliary_images_of(id)),
                scanned(&image, id, ReferenceType::Auxl),
                "{name} auxl {id:?}"
            );
            let regions: Vec<u32> = scanned(&image, id, ReferenceType::Cdsc)
                .into_iter()
                .filter(|from| {
                    image
                        .item(ItemId::new(*from))
                        .is_some_and(|i| i.item_type() == isobmff::item::ItemType::Rgan)
                })
                .collect();
            assert_eq!(ids(image.regions_of(id)), regions, "{name} cdsc {id:?}");
            compared += 1;
        }
    }
    assert!(compared > 0);
}

#[test]
fn results_come_in_item_order_once_each() {
    let items = [(5, *b"hvc1"), (1, *b"hvc1"), (3, *b"hvc1"), (9, *b"hvc1")];
    let refs: Vec<Reference> = vec![
        (*b"thmb", 3, vec![1]),
        (*b"thmb", 5, vec![1, 1]),
        (*b"thmb", 3, vec![1]),
        (*b"auxl", 9, vec![1]),
    ];
    let image = load(&build(&items, &refs));
    assert_eq!(ids(image.thumbnails_of(ItemId::new(1))), vec![5, 3]);
    assert_eq!(ids(image.auxiliary_images_of(ItemId::new(1))), vec![9]);
    assert!(image.thumbnails_of(ItemId::new(42)).is_empty());
}

#[test]
fn asking_for_every_master_examines_each_reference_once() {
    let mut items = Vec::new();
    let mut refs: Vec<Reference> = Vec::new();
    for i in 1..=MASTERS {
        items.push((i, *b"hvc1"));
        items.push((MASTERS + i, *b"hvc1"));
        refs.push((*b"thmb", MASTERS + i, vec![i]));
    }
    let image = load(&build(&items, &refs));
    let before = references_examined_on_thread();
    let mut found = 0usize;
    for i in 1..=MASTERS {
        found += image.thumbnails_of(ItemId::new(i)).len();
    }
    let examined = references_examined_on_thread() - before;
    assert_eq!(found, MASTERS as usize);
    assert_eq!(
        examined, MASTERS as usize,
        "one reference examined per master, not one scan of every item per master"
    );
}
