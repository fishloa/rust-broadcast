//! Walk a real OP1a MXF file (`fixtures/mxf/smpte-st377/op1a-mpeg2-pcm.mxf`,
//! muxed by ffmpeg) KLV item by KLV item: every Partition Pack with its
//! Operational Pattern, the Primer Pack, the Header Metadata Sets by kind
//! (the Preface and Material Package decoded), and the Random Index Pack.
//! Essence and index segments stay opaque.
//!
//! Run with: `cargo run -p st377-1 --example walk_mxf_file`

use std::collections::BTreeMap;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_common::klv::{KlvItem, collect_klv_items};
use broadcast_core::{Parse, ParsePrefix};
use st377_1::op1a::is_op1a;
use st377_1::{
    LocalSet, MaterialPackage, PartitionPack, Preface, PrimerPack, RandomIndexPack,
    StructuralSetKind, UlBytes, is_fill_item_key, is_local_set_key,
};

const MXF_LIMIT: Limit = Limit::new("MXF file", 4 * 1024 * 1024);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = read_file_bounded(
        &test_fixtures::path("mxf/smpte-st377/op1a-mpeg2-pcm.mxf"),
        MXF_LIMIT,
    )?;

    let mut partitions = 0;
    let mut opaque = 0;
    let mut sets: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (offset, item) in collect_klv_items(&bytes)? {
        let key = UlBytes(item.key);
        if is_fill_item_key(&key) {
            continue;
        }
        let (_, consumed) = KlvItem::parse_prefix(&bytes[offset..])?;
        let klv = &bytes[offset..offset + consumed];

        if PartitionPack::is_partition_key(&key) {
            let pack = PartitionPack::parse(klv)?;
            if partitions == 0 {
                println!(
                    "first partition: {} {}, KAG {}, OP1a {}, {} essence container(s)",
                    pack.kind,
                    pack.status,
                    pack.kag_size,
                    is_op1a(&pack.operational_pattern),
                    pack.essence_containers.len()
                );
            }
            partitions += 1;
        } else if PrimerPack::is_primer_key(&key) {
            let primer = PrimerPack::parse(klv)?;
            println!("primer pack: {} local tags", primer.entries.len());
        } else if RandomIndexPack::is_rip_key(&key) {
            let rip = RandomIndexPack::parse(klv)?;
            let offsets: Vec<u64> = rip.partitions.iter().map(|p| p.byte_offset).collect();
            println!(
                "random index pack: {} partitions, first offsets {:?}",
                offsets.len(),
                &offsets[..offsets.len().min(4)]
            );
        } else if is_local_set_key(&key) {
            let set = LocalSet::parse(klv)?;
            let kind = set.kind();
            *sets.entry(kind.name()).or_default() += 1;
            match kind {
                StructuralSetKind::Preface => {
                    let preface = Preface::parse(klv)?;
                    println!(
                        "preface: version {:#06X}, OP1a {}",
                        preface.version,
                        is_op1a(&preface.operational_pattern)
                    );
                }
                StructuralSetKind::MaterialPackage => {
                    let package = MaterialPackage::parse(klv)?;
                    println!(
                        "material package {:?}: {} track(s)",
                        package.name,
                        package.tracks.len()
                    );
                }
                _ => {}
            }
        } else {
            opaque += 1;
        }
    }
    println!("{partitions} partition packs, {opaque} opaque essence or index items");
    for (kind, count) in &sets {
        println!("  {count:>2} x {kind}");
    }
    Ok(())
}
