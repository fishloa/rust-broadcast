//! The still-image reader's work grows linearly with the bytes it is given,
//! and each caller limit holds at every place an item is admitted.

use std::time::{Duration, Instant};

use isobmff::Limits;
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep, StillImage};

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const ITEMS: u32 = 50_000;
const WALL_BOUND: Duration = Duration::from_secs(5);

const HEADER_LEN: usize = 8;

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(
        &u32::try_from(HEADER_LEN + body.len())
            .expect("size")
            .to_be_bytes(),
    );
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut inner = vec![version, 0, 0, 0];
    inner.extend_from_slice(body);
    boxed(kind, &inner)
}

#[derive(Clone, Copy)]
enum Shape {
    Everything,
    IlocOnly,
    IrefOnly,
    IpmaOnly,
}

fn still(count: u32, shape: Shape) -> Vec<u8> {
    let mut hdlr_body = vec![0u8; 4];
    hdlr_body.extend_from_slice(b"pict");
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.push(0);
    let hdlr = full(b"hdlr", 0, &hdlr_body);

    let with_info = matches!(shape, Shape::Everything);
    let mut iinf_body = Vec::new();
    iinf_body.extend_from_slice(&(if with_info { count } else { 0 }).to_be_bytes());
    if with_info {
        for id in 1..=count {
            let mut infe = Vec::new();
            infe.extend_from_slice(&id.to_be_bytes());
            infe.extend_from_slice(&0u16.to_be_bytes());
            infe.extend_from_slice(b"hvc1");
            infe.push(0);
            iinf_body.extend_from_slice(&full(b"infe", 3, &infe));
        }
    }
    let iinf = full(b"iinf", 1, &iinf_body);

    let with_iloc = matches!(shape, Shape::Everything | Shape::IlocOnly);
    let mut iloc_body = vec![0x00, 0x00];
    iloc_body.extend_from_slice(&(if with_iloc { count } else { 0 }).to_be_bytes());
    if with_iloc {
        for id in 1..=count {
            iloc_body.extend_from_slice(&id.to_be_bytes());
            iloc_body.extend_from_slice(&0u16.to_be_bytes());
            iloc_body.extend_from_slice(&0u16.to_be_bytes());
            iloc_body.extend_from_slice(&0u16.to_be_bytes());
        }
    }
    let iloc = full(b"iloc", 2, &iloc_body);

    let mut iref_body = Vec::new();
    match shape {
        Shape::IpmaOnly => {}
        Shape::IrefOnly => {
            let per_box = 60_000u32;
            let mut next = 1u32;
            while next <= count {
                let last = (next + per_box - 1).min(count);
                let mut single = Vec::new();
                single.extend_from_slice(&1_000_000u32.to_be_bytes());
                single.extend_from_slice(
                    &u16::try_from(last - next + 1).expect("count").to_be_bytes(),
                );
                for to in next..=last {
                    single.extend_from_slice(&to.to_be_bytes());
                }
                iref_body.extend_from_slice(&boxed(b"cdsc", &single));
                next = last + 1;
            }
        }
        _ => {
            for id in 2..=count {
                let mut single = Vec::new();
                single.extend_from_slice(&id.to_be_bytes());
                single.extend_from_slice(&1u16.to_be_bytes());
                single.extend_from_slice(&(id - 1).to_be_bytes());
                iref_body.extend_from_slice(&boxed(b"dimg", &single));
            }
        }
    }
    let iref = full(b"iref", 1, &iref_body);

    let ispe = full(b"ispe", 0, &[0, 0, 0, 16, 0, 0, 0, 16]);
    let ipco = boxed(b"ipco", &ispe);
    let mut ipma_body = Vec::new();
    let with_ipma = matches!(shape, Shape::Everything | Shape::IpmaOnly);
    ipma_body.extend_from_slice(&(if with_ipma { count } else { 0 }).to_be_bytes());
    if with_ipma {
        for id in 1..=count {
            ipma_body.extend_from_slice(&id.to_be_bytes());
            ipma_body.push(1);
            ipma_body.push(1);
        }
    }
    let ipma = full(b"ipma", 1, &ipma_body);
    let mut iprp_body = ipco;
    iprp_body.extend_from_slice(&ipma);
    let iprp = boxed(b"iprp", &iprp_body);

    let mut meta_body = hdlr;
    for child in [iinf, iloc, iref, iprp] {
        meta_body.extend_from_slice(&child);
    }
    let mut ftyp_body = Vec::new();
    ftyp_body.extend_from_slice(b"heic");
    ftyp_body.extend_from_slice(&0u32.to_be_bytes());
    ftyp_body.extend_from_slice(b"mif1");
    let mut out = boxed(b"ftyp", &ftyp_body);
    out.extend_from_slice(&full(b"meta", 0, &meta_body));
    out
}

fn load(bytes: &[u8], limits: Limits) -> Result<StillImage, isobmff::Error> {
    let config = ItemReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step()? {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader.supply(range.offset(), &bytes[start..start + len])?;
            }
            ItemStep::Loaded(image) => return Ok(image.clone()),
            ItemStep::Damage(_) => {}
            ItemStep::Done => return Err(isobmff::Error::InvalidInput("no model")),
            _ => {}
        }
    }
}

fn association_counts(bytes: &[u8], limits: Limits) -> Result<(usize, usize), isobmff::Error> {
    let config = ItemReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    let mut reports = 0;
    loop {
        match reader.step()? {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader.supply(range.offset(), &bytes[start..start + len])?;
            }
            ItemStep::Loaded(image) => {
                let held = image
                    .items()
                    .iter()
                    .map(|item| item.properties().len())
                    .sum();
                return Ok((held, reports));
            }
            ItemStep::Damage(_) => reports += 1,
            ItemStep::Done => return Err(isobmff::Error::InvalidInput("no model")),
            _ => {}
        }
    }
}

fn property_fanout(property_bytes: usize, items: u16, associations: u8) -> Vec<u8> {
    let mut hdlr_body = vec![0u8; 4];
    hdlr_body.extend_from_slice(b"pict");
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.push(0);
    let hdlr = full(b"hdlr", 0, &hdlr_body);
    let pitm = full(b"pitm", 0, &1u16.to_be_bytes());
    let mut iinf_body = items.to_be_bytes().to_vec();
    for id in 1..=items {
        let mut entry = id.to_be_bytes().to_vec();
        entry.extend_from_slice(&0u16.to_be_bytes());
        entry.extend_from_slice(b"hvc1");
        entry.push(0);
        iinf_body.extend_from_slice(&full(b"infe", 2, &entry));
    }
    let iinf = full(b"iinf", 0, &iinf_body);
    let ipco = boxed(b"ipco", &boxed(b"zzzz", &vec![0xAB; property_bytes]));
    let mut ipma_body = u32::from(items).to_be_bytes().to_vec();
    for id in 1..=items {
        ipma_body.extend_from_slice(&id.to_be_bytes());
        ipma_body.push(associations);
        ipma_body.resize(ipma_body.len() + usize::from(associations), 1);
    }
    let ipma = full(b"ipma", 0, &ipma_body);
    let mut iprp_body = ipco;
    iprp_body.extend_from_slice(&ipma);
    let mut meta_body = hdlr;
    meta_body.extend_from_slice(&pitm);
    meta_body.extend_from_slice(&iinf);
    meta_body.extend_from_slice(&boxed(b"iprp", &iprp_body));
    let mut out = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
    out.extend_from_slice(&full(b"meta", 0, &meta_body));
    out
}

fn property_associations(associations: &[u8]) -> Vec<u8> {
    let mut hdlr_body = vec![0u8; 4];
    hdlr_body.extend_from_slice(b"pict");
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.push(0);
    let hdlr = full(b"hdlr", 0, &hdlr_body);
    let pitm = full(b"pitm", 0, &1u16.to_be_bytes());
    let mut iinf_body = 1u16.to_be_bytes().to_vec();
    let mut entry = 1u16.to_be_bytes().to_vec();
    entry.extend_from_slice(&0u16.to_be_bytes());
    entry.extend_from_slice(b"hvc1");
    entry.push(0);
    iinf_body.extend_from_slice(&full(b"infe", 2, &entry));
    let iinf = full(b"iinf", 0, &iinf_body);
    let ipco = boxed(b"ipco", &boxed(b"zzzz", &[0xAB; 8]));
    let mut ipma_body = 1u32.to_be_bytes().to_vec();
    ipma_body.extend_from_slice(&1u16.to_be_bytes());
    ipma_body.push(u8::try_from(associations.len()).expect("associations"));
    ipma_body.extend_from_slice(associations);
    let ipma = full(b"ipma", 0, &ipma_body);
    let mut iprp_body = ipco;
    iprp_body.extend_from_slice(&ipma);
    let mut meta_body = hdlr;
    meta_body.extend_from_slice(&pitm);
    meta_body.extend_from_slice(&iinf);
    meta_body.extend_from_slice(&boxed(b"iprp", &iprp_body));
    let mut out = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
    out.extend_from_slice(&full(b"meta", 0, &meta_body));
    out
}

#[test]
fn zero_index_associations_name_no_property() {
    let bytes = property_associations(&[0, 0x80]);
    let (held, reports) =
        association_counts(&bytes, Limits::for_profile(broadcast_core::Profile::Device))
            .expect("read");
    assert_eq!(held, 0, "index 0 is no property");
    assert_eq!(reports, 0, "index 0 is not a repeated property");
}

#[test]
fn a_repeated_association_keeps_an_essential_bit() {
    let bytes = property_associations(&[0x01, 0x81]);
    let image = load(&bytes, Limits::for_profile(broadcast_core::Profile::Device)).expect("read");
    let associated = image.items()[0].properties();
    assert_eq!(associated.len(), 1);
    assert_eq!(associated[0].index().get(), 1);
    assert!(associated[0].essential());
}

#[test]
fn repeated_property_associations_do_not_amplify_allocation() {
    let items = 16u16;
    let associations = 255u8;
    let bytes = property_fanout(1 << 20, items, associations);
    let (result, snapshot) = test_alloc::ThreadCounting::measure(|| {
        association_counts(&bytes, Limits::for_profile(broadcast_core::Profile::Device))
    });
    let (held, reports) = result.expect("read");
    assert_eq!(
        held,
        usize::from(items),
        "each repeated index held once: {held}"
    );
    assert_eq!(
        reports,
        usize::from(items),
        "one report per item with a repeated index"
    );
    assert!(
        snapshot.bytes < bytes.len() * 4,
        "{} bytes allocated for a {} byte file",
        snapshot.bytes,
        bytes.len()
    );
}

fn limits() -> Limits {
    test_harness::isobmff_limits()
        .with_max_items(u32::MAX)
        .with_max_properties(u32::MAX)
        .with_max_references(u32::MAX)
        .with_max_item_ranges(u64::MAX)
}

#[test]
fn fifty_thousand_items_read_in_bounded_time_in_every_shape() {
    for shape in [
        Shape::Everything,
        Shape::IlocOnly,
        Shape::IrefOnly,
        Shape::IpmaOnly,
    ] {
        let bytes = still(ITEMS, shape);
        let started = Instant::now();
        load(&bytes, limits()).expect("read");
        let took = started.elapsed();
        assert!(
            took < WALL_BOUND,
            "shape {}: {} bytes took {took:?}",
            shape as u8,
            bytes.len()
        );
    }
}

#[test]
fn allocations_grow_linearly_with_the_item_count() {
    let allocs = |count: u32| {
        let bytes = still(count, Shape::Everything);
        let (image, snapshot) = test_alloc::ThreadCounting::measure(|| load(&bytes, limits()));
        image.expect("read");
        snapshot.allocs
    };
    let half = allocs(ITEMS / 2);
    let full = allocs(ITEMS);
    assert!(
        full < half * 5 / 2,
        "{half} allocations for {} items, {full} for {ITEMS}",
        ITEMS / 2
    );
}

#[test]
fn max_items_holds_for_items_first_named_by_iloc() {
    let bytes = still(1_000, Shape::IlocOnly);
    let error = load(&bytes, limits().with_max_items(100)).expect_err("refused");
    assert!(
        matches!(error, isobmff::Error::LimitExceeded { .. }),
        "{error:?}"
    );
}

#[test]
fn max_items_holds_for_items_first_named_by_iref() {
    let bytes = still(1_000, Shape::IrefOnly);
    let error = load(&bytes, limits().with_max_items(100)).expect_err("refused");
    assert!(
        matches!(error, isobmff::Error::LimitExceeded { .. }),
        "{error:?}"
    );
}

#[test]
fn max_references_counts_every_target_of_a_reference_box() {
    let bytes = still(1_000, Shape::IrefOnly);
    let error = load(&bytes, limits().with_max_references(100)).expect_err("refused");
    assert!(
        matches!(error, isobmff::Error::LimitExceeded { .. }),
        "{error:?}"
    );
}

#[test]
fn max_items_holds_for_property_association_entries() {
    let bytes = still(1_000, Shape::IpmaOnly);
    let error = load(&bytes, limits().with_max_items(100)).expect_err("refused");
    assert!(
        matches!(error, isobmff::Error::LimitExceeded { .. }),
        "{error:?}"
    );
}

#[test]
fn max_properties_holds_for_property_associations() {
    let bytes = still(1_000, Shape::IpmaOnly);
    let error = load(&bytes, limits().with_max_properties(100)).expect_err("refused");
    assert!(
        matches!(error, isobmff::Error::LimitExceeded { .. }),
        "{error:?}"
    );
}

/// Item 1 is one file range; item `k` is built from item `k - 1`, either whole
/// or (`splitting`) as two extents cut at a different place each time, so the
/// number of ranges an item resolves to grows by one per link.
fn chain(links: u32, splitting: bool) -> Vec<u8> {
    let mut hdlr_body = vec![0u8; 4];
    hdlr_body.extend_from_slice(b"pict");
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.push(0);
    let hdlr = full(b"hdlr", 0, &hdlr_body);

    let mut iinf_body = Vec::new();
    iinf_body.extend_from_slice(&links.to_be_bytes());
    for id in 1..=links {
        let mut infe = Vec::new();
        infe.extend_from_slice(&id.to_be_bytes());
        infe.extend_from_slice(&0u16.to_be_bytes());
        infe.extend_from_slice(b"hvc1");
        infe.push(0);
        iinf_body.extend_from_slice(&full(b"infe", 3, &infe));
    }
    let iinf = full(b"iinf", 1, &iinf_body);

    let first_len = links + 16;
    let mut iloc_body = vec![0x44, 0x04];
    iloc_body.extend_from_slice(&links.to_be_bytes());
    for id in 1..=links {
        iloc_body.extend_from_slice(&id.to_be_bytes());
        if id == 1 {
            iloc_body.extend_from_slice(&0u16.to_be_bytes());
            iloc_body.extend_from_slice(&0u16.to_be_bytes());
            iloc_body.extend_from_slice(&1u16.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
            iloc_body.extend_from_slice(&first_len.to_be_bytes());
            continue;
        }
        iloc_body.extend_from_slice(&2u16.to_be_bytes());
        iloc_body.extend_from_slice(&0u16.to_be_bytes());
        if splitting {
            iloc_body.extend_from_slice(&2u16.to_be_bytes());
            iloc_body.extend_from_slice(&1u32.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
            iloc_body.extend_from_slice(&id.to_be_bytes());
            iloc_body.extend_from_slice(&1u32.to_be_bytes());
            iloc_body.extend_from_slice(&id.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
        } else {
            iloc_body.extend_from_slice(&1u16.to_be_bytes());
            iloc_body.extend_from_slice(&1u32.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
            iloc_body.extend_from_slice(&0u32.to_be_bytes());
        }
    }
    let iloc = full(b"iloc", 2, &iloc_body);

    let mut iref_body = Vec::new();
    for id in 2..=links {
        let mut single = Vec::new();
        single.extend_from_slice(&id.to_be_bytes());
        single.extend_from_slice(&1u16.to_be_bytes());
        single.extend_from_slice(&(id - 1).to_be_bytes());
        iref_body.extend_from_slice(&boxed(b"iloc", &single));
    }
    let iref = full(b"iref", 1, &iref_body);

    let mut meta_body = hdlr;
    for child in [iinf, iloc, iref] {
        meta_body.extend_from_slice(&child);
    }
    let mut ftyp_body = Vec::new();
    ftyp_body.extend_from_slice(b"heic");
    ftyp_body.extend_from_slice(&0u32.to_be_bytes());
    ftyp_body.extend_from_slice(b"mif1");
    let mut out = boxed(b"ftyp", &ftyp_body);
    out.extend_from_slice(&full(b"meta", 0, &meta_body));
    out
}

#[test]
fn a_long_construction_chain_resolves_without_deep_recursion() {
    const SMALL_STACK: usize = 256 * 1024;
    let bytes = chain(ITEMS * 2, false);
    let image = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || load(&bytes, limits()))
        .expect("spawn")
        .join()
        .expect("resolves the chain on a small stack")
        .expect("read");
    let last = image
        .items()
        .iter()
        .map(|item| item.data_ranges().len())
        .max();
    assert_eq!(last, Some(1));
}

#[test]
fn the_ranges_all_items_resolve_to_stay_within_the_callers_bound() {
    const LINKS: u32 = 2_000;
    const BUDGET: u64 = 20_000;
    let bytes = chain(LINKS, true);
    let bounded = limits().with_max_item_ranges(BUDGET);
    let (image, snapshot) = test_alloc::ThreadCounting::measure(|| load(&bytes, bounded));
    let image = image.expect("read");
    let held: usize = image
        .items()
        .iter()
        .map(|item| item.data_ranges().len())
        .sum();
    assert!(
        u64::try_from(held).expect("count") <= BUDGET,
        "{held} ranges held, {} bytes allocated",
        snapshot.bytes
    );
    assert!(
        image.structure_findings().iter().any(|finding| matches!(
            finding,
            isobmff::image_brands::ImageFinding::ItemDataDropped { .. }
        )),
        "items past the budget are reported, not silently emptied"
    );
}
