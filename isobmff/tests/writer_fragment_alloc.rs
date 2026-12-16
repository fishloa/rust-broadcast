//! A fragment's media must be copied once into the returned bytes, not into
//! three intermediate buffers on the way there.

use broadcast_core::ids::TrackId;
use isobmff::writer::{FragmentOptions, FragmentTrack, SampleData, SampleMeta, fragmented_segment};

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const SAMPLES: usize = 16;
const SAMPLE_BYTES: usize = 64 << 10;
const MAX_BYTES_PER_INPUT_BYTE: usize = 3;

#[test]
fn a_fragment_copies_its_media_once() {
    let payload = vec![0x5A; SAMPLE_BYTES];
    let meta = SampleMeta {
        duration: 1_000,
        composition_offset: 0,
        sync: true,
        aux: None,
        description_index: 1,
    };
    let metas = vec![meta; SAMPLES];
    let samples: Vec<SampleData<'_>> = metas
        .iter()
        .map(|meta| SampleData {
            meta,
            data: &payload,
        })
        .collect();
    let tracks = [FragmentTrack {
        track_id: TrackId::new(1),
        base_decode_time: 0,
        samples: &samples,
        trex: Default::default(),
    }];
    let options = FragmentOptions {
        sequence_number: 1,
        styp: None,
        events: &[],
        layout: None,
        position: 0,
    };
    let input = SAMPLES * SAMPLE_BYTES;
    let (result, snapshot) =
        test_alloc::ThreadCounting::measure(|| fragmented_segment(&tracks, &options));
    let fragment = result.expect("fragment");
    assert!(!fragment.bytes.is_empty());
    let per_input = snapshot.bytes / input;
    eprintln!(
        "{} bytes allocated for {input} input bytes ({per_input} per byte)",
        snapshot.bytes
    );
    assert!(
        per_input <= MAX_BYTES_PER_INPUT_BYTE,
        "{} bytes allocated for {input} input bytes ({per_input} per byte)",
        snapshot.bytes
    );
}
