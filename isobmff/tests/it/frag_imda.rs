//! A fragment whose sample entry references an `imda` (`imdt` or `snim`)
//! addresses its data from that box's payload (ISO/IEC 14496-12:2026
//! §8.8.7.1 Table 6, condition C): the fragment's samples are the bytes of the
//! original file, found through the `imda`, never through a guessed offset.

use broadcast_core::ids::TrackId;
use broadcast_core::{Parse, Serialize};
use isobmff::frag_offsets::{mdat_ranges, sample_bytes_budget, sample_ranges_in};
use isobmff::movie_fragment::{MovieFragmentBox, TFHD_DEFAULT_BASE_IS_MOOF};
use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};

const SOURCE_SEQUENCE_FILE: &str = "mp4/h264-aac-frag.mp4";
const SINGLE_FRAGMENT_FILE: &str = "mp4/frag/h264-high.frag.mp4";
const IDENTIFIER_LEN: usize = 4;
const HEADER_LEN: usize = 8;
const FULL_PREFIX_LEN: usize = 8;
const IMDT_IDENTIFIER: u32 = 7;
const ZERO_WIDTH_BUDGET: usize = 1 << 20;
const CONTAINERS: [[u8; 4]; 5] = [*b"moov", *b"trak", *b"mdia", *b"minf", *b"dinf"];

#[derive(Clone, Copy)]
enum Reference {
    Identified,
    SequenceNumber,
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(HEADER_LEN + body.len())
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn swap_dref(bytes: &[u8], reference: Reference) -> Vec<u8> {
    let mut out = Vec::new();
    for item in BoxIter::new(bytes).filter_map(Result::ok) {
        let kind = item.four_cc();
        if CONTAINERS.contains(&kind) {
            out.extend_from_slice(&boxed(&kind, &swap_dref(item.body, reference)));
        } else if kind == *b"dref" {
            let mut body = item.body[..FULL_PREFIX_LEN].to_vec();
            let entries = u32::from_be_bytes(body[4..8].try_into().expect("count"));
            for _ in 0..entries {
                let entry = match reference {
                    Reference::Identified => {
                        let mut fields = vec![0u8; 4];
                        fields.extend_from_slice(&IMDT_IDENTIFIER.to_be_bytes());
                        boxed(b"imdt", &fields)
                    }
                    Reference::SequenceNumber => boxed(b"snim", &[0u8; 4]),
                };
                body.extend_from_slice(&entry);
            }
            out.extend_from_slice(&boxed(b"dref", &body));
        } else {
            out.extend_from_slice(item.bytes);
        }
    }
    out
}

/// The file with every `mdat` an `imda`, every data reference an `imdt` or
/// `snim`, and every track fragment addressed from the `imda` payload (no
/// `default-base-is-moof`, `data_offset` measured from the base Table 6 names).
fn through_imda(original: &[u8], reference: Reference) -> Vec<u8> {
    let payloads = mdat_ranges(original);
    let mut out = Vec::new();
    let mut moof_sequence = 0u32;
    let mut items = BoxIter::new(original).filter_map(Result::ok).peekable();
    while let Some(item) = items.next() {
        match item.four_cc() {
            kind if CONTAINERS.contains(&kind) => {
                out.extend_from_slice(&boxed(&kind, &swap_dref(item.body, reference)));
            }
            kind if kind == *b"moof" => {
                let mut moof =
                    MovieFragmentBox::parse_body_budgeted(&item.bytes[HEADER_LEN..], &mut {
                        ZERO_WIDTH_BUDGET
                    })
                    .expect("moof");
                moof_sequence = moof.mfhd.sequence_number;
                let original_payload = payloads
                    .iter()
                    .find(|range| range.box_start() >= item.end as u64)
                    .expect("the mdat after the moof");
                let new_payload =
                    (out.len() + item.bytes.len() + HEADER_LEN + IDENTIFIER_LEN) as u64;
                let mut previous_end = new_payload;
                for (position, traf) in moof.traf.iter_mut().enumerate() {
                    let ranges = sample_ranges_in(
                        item.start as u64,
                        &MovieFragmentBox::parse_body_budgeted(&item.bytes[HEADER_LEN..], &mut {
                            ZERO_WIDTH_BUDGET
                        })
                        .expect("moof"),
                        TrackId::new(traf.tfhd.track_id.value()),
                        &payloads,
                        sample_bytes_budget(original.len() as u64),
                    )
                    .expect("original ranges");
                    let relative = ranges[0].start - original_payload.start();
                    let length: u64 = ranges.iter().map(|r| r.end - r.start).sum();
                    let start = new_payload + relative;
                    traf.tfhd.flags &= !TFHD_DEFAULT_BASE_IS_MOOF;
                    let base = if position == 0 {
                        new_payload
                    } else {
                        previous_end
                    };
                    let offset =
                        i64::try_from(start).expect("start") - i64::try_from(base).expect("base");
                    traf.trun[0].data_offset = Some(i32::try_from(offset).expect("offset"));
                    previous_end = start + length;
                }
                let mut bytes = vec![0u8; moof.serialized_len()];
                moof.serialize_into(&mut bytes).expect("serialise moof");
                assert_eq!(bytes.len(), item.bytes.len(), "the moof keeps its size");
                out.extend_from_slice(&bytes);
            }
            kind if kind == *b"mdat" => {
                let identifier = match reference {
                    Reference::Identified => IMDT_IDENTIFIER,
                    Reference::SequenceNumber => moof_sequence,
                };
                let mut body = identifier.to_be_bytes().to_vec();
                body.extend_from_slice(item.body);
                out.extend_from_slice(&boxed(b"imda", &body));
            }
            _ => out.extend_from_slice(item.bytes),
        }
    }
    out
}

struct Played {
    samples: Vec<(u32, u32, Vec<u8>)>,
    damage: Vec<broadcast_core::damage::Damage>,
}

fn play(bytes: &[u8]) -> Played {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let mut played = Played {
        samples: Vec::new(),
        damage: Vec::new(),
    };
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Sample(sample) => {
                let start = usize::try_from(sample.offset).expect("offset");
                let end = start + usize::try_from(sample.size).expect("size");
                played.samples.push((
                    sample.track.value(),
                    sample.index,
                    bytes[start..end].to_vec(),
                ));
            }
            Step::Damage(damage) => played.damage.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    played
        .samples
        .sort_by_key(|(track, index, _)| (*track, *index));
    played
}

fn assert_same_samples(name: &str, original: &[u8], rewritten: &[u8]) {
    let expected = play(original);
    let got = play(rewritten);
    assert!(
        got.damage.is_empty(),
        "{name}: nothing is dropped, got {:?}",
        got.damage
    );
    assert!(!expected.samples.is_empty());
    assert_eq!(got.samples, expected.samples, "{name}: the same samples");
}

#[test]
fn snim_fragments_play_the_samples_of_the_original_file() {
    let original = test_fixtures::read(SOURCE_SEQUENCE_FILE);
    let rewritten = through_imda(&original, Reference::SequenceNumber);
    assert_same_samples("snim", &original, &rewritten);
}

#[test]
fn an_imdt_fragment_plays_the_samples_of_the_original_file() {
    let original = test_fixtures::read(SINGLE_FRAGMENT_FILE);
    let rewritten = through_imda(&original, Reference::Identified);
    assert_same_samples("imdt", &original, &rewritten);
}

#[test]
fn a_fragment_whose_imda_never_arrives_is_reported_not_read_from_a_guess() {
    let original = test_fixtures::read(SINGLE_FRAGMENT_FILE);
    let rewritten = through_imda(&original, Reference::Identified);
    let imda = BoxIter::new(&rewritten)
        .filter_map(Result::ok)
        .find(|item| item.four_cc() == *b"imda")
        .expect("an imda")
        .start;
    let mut renamed = rewritten.clone();
    renamed[imda + 4..imda + 8].copy_from_slice(b"free");
    let got = play(&renamed);
    assert!(
        got.samples.is_empty(),
        "no sample is read from a guessed offset"
    );
    assert!(!got.damage.is_empty(), "the lost fragment is reported");
}
