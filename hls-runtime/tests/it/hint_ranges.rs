//! R10-1 / R10-11 (issue #4710): a preload hint names its range by the held
//! text's rule (absent `BYTERANGE-START` is 0, absent `BYTERANGE-LENGTH` runs
//! to the last byte), and bytes of one resource already delivered are never
//! demuxed twice.

use broadcast_core::range::ByteRange;
use broadcast_hls::MediaSequence;
use hls_runtime::client::{Action, HlsClient, HlsClientConfig, Output, ResourceId};
use test_harness::fmp4_split::{Split, split};
use url::Url;

const URL: &str = "http://origin/live/media.m3u8";
const LAST_BYTE_POS: u64 = (1 << 53) - 1;

fn client() -> HlsClient {
    HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

fn head() -> &'static str {
    "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
     #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
     #EXT-X-PART-INF:PART-TARGET=0.5\n#EXT-X-MAP:URI=\"init.mp4\"\n"
}

fn requests(client: &mut HlsClient) -> Vec<(ResourceId, Option<ByteRange>)> {
    let mut out = Vec::new();
    while let Some(action) = client.poll() {
        if let Action::FetchResource { id, byte_range, .. } = action {
            out.push((id, byte_range));
        }
    }
    out
}

fn sample_count(client: &mut HlsClient) -> usize {
    std::iter::from_fn(|| client.next_output())
        .map(|o| match o {
            Output::Samples { samples, .. } => samples.len(),
            _ => 0,
        })
        .sum()
}

fn hint_request(attrs: &str) -> Option<ByteRange> {
    let mut client = client();
    let _ = requests(&mut client);
    let text = format!(
        "{}#EXT-X-PART:DURATION=0.5,URI=\"s.mp4\",BYTERANGE=\"1000@0\"\n\
         #EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"s.mp4\"{attrs}\n",
        head()
    );
    client.on_playlist(text.as_bytes()).expect("playlist");
    requests(&mut client)
        .into_iter()
        .find(|(id, _)| {
            *id == ResourceId::Part {
                msn: MediaSequence::new(0),
                part: broadcast_hls::PartIndex::new(1),
            }
        })
        .expect("the hinted part is requested")
        .1
}

#[test]
fn a_hint_with_neither_attribute_fetches_the_whole_resource() {
    assert_eq!(hint_request(""), None);
}

#[test]
fn a_hint_with_start_only_runs_from_start_to_the_last_byte() {
    assert_eq!(
        hint_request(",BYTERANGE-START=24000"),
        Some(ByteRange::new(24000, LAST_BYTE_POS - 24000 + 1))
    );
}

#[test]
fn a_hint_with_length_only_starts_at_zero_not_after_the_previous_part() {
    assert_eq!(
        hint_request(",BYTERANGE-LENGTH=500"),
        Some(ByteRange::new(0, 500))
    );
}

#[test]
fn a_hint_with_both_carries_both() {
    assert_eq!(
        hint_request(",BYTERANGE-START=100,BYTERANGE-LENGTH=500"),
        Some(ByteRange::new(100, 500))
    );
}

fn fixture() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let bytes = test_fixtures::read("mp4/cmaf/av-frag.mp4");
    let Split { init, segments } = split(&bytes).expect("split");
    (init, segments[0].clone(), segments[1].clone())
}

#[test]
fn each_sample_is_delivered_once_across_hint_part_and_segment() {
    let (init, first, second) = fixture();
    let first_len = first.len() as u64;
    let mut client = client();
    let _ = requests(&mut client);
    let text = format!(
        "{}#EXT-X-PART:DURATION=0.5,URI=\"s.mp4\",BYTERANGE=\"{first_len}@0\"\n\
         #EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"s.mp4\",BYTERANGE-START={first_len}\n",
        head()
    );
    client.on_playlist(text.as_bytes()).expect("playlist");
    let asked = requests(&mut client);
    let part = |n| ResourceId::Part {
        msn: MediaSequence::new(0),
        part: broadcast_hls::PartIndex::new(n),
    };
    assert!(asked.contains(&(part(0), Some(ByteRange::new(0, first_len)))));
    assert!(asked.contains(&(
        part(1),
        Some(ByteRange::new(first_len, LAST_BYTE_POS - first_len + 1))
    )));
    client.on_resource(ResourceId::Init, &init).expect("init");
    client.on_resource(part(0), &first).expect("part 0");
    let once = sample_count(&mut client);
    assert!(once > 0);
    client.on_resource(part(1), &second).expect("the hint");
    let twice = sample_count(&mut client);
    assert!(twice > 0);

    let second_len = second.len() as u64;
    let promoted = format!(
        "{}#EXT-X-PART:DURATION=0.5,URI=\"s.mp4\",BYTERANGE=\"{first_len}@0\"\n\
         #EXT-X-PART:DURATION=0.5,URI=\"s.mp4\",BYTERANGE=\"{second_len}@{first_len}\"\n",
        head()
    );
    client.on_playlist(promoted.as_bytes()).expect("promoted");
    assert!(
        requests(&mut client).iter().all(|(id, _)| *id != part(1)),
        "a promoted hint is not fetched a second time"
    );
    assert_eq!(sample_count(&mut client), 0);
}

#[test]
fn a_whole_resource_fetch_does_not_replay_parts_already_delivered() {
    let (init, first, second) = fixture();
    let first_len = first.len() as u64;
    let mut client = client();
    let _ = requests(&mut client);
    let text = format!(
        "{}#EXT-X-PART:DURATION=0.5,URI=\"s.mp4\",BYTERANGE=\"{first_len}@0\"\n\
         #EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"s.mp4\"\n",
        head()
    );
    client.on_playlist(text.as_bytes()).expect("playlist");
    let _ = requests(&mut client);
    let part = |n| ResourceId::Part {
        msn: MediaSequence::new(0),
        part: broadcast_hls::PartIndex::new(n),
    };
    client.on_resource(ResourceId::Init, &init).expect("init");
    client.on_resource(part(0), &first).expect("part 0");
    let first_samples = sample_count(&mut client);
    let whole = [first.clone(), second.clone()].concat();
    client.on_resource(part(1), &whole).expect("whole file");
    let second_samples = sample_count(&mut client);

    let mut reference = self::client();
    let _ = requests(&mut reference);
    reference
        .on_playlist(
            format!(
                "{}#EXT-X-PART:DURATION=0.5,URI=\"a.mp4\"\n\
                 #EXT-X-PART:DURATION=0.5,URI=\"b.mp4\"\n",
                head()
            )
            .as_bytes(),
        )
        .expect("reference playlist");
    let _ = requests(&mut reference);
    reference
        .on_resource(ResourceId::Init, &init)
        .expect("init");
    reference.on_resource(part(0), &first).expect("a");
    reference.on_resource(part(1), &second).expect("b");
    assert_eq!(
        first_samples + second_samples,
        sample_count(&mut reference),
        "the trimmed whole-file body yields exactly the second part's samples"
    );
}

#[test]
fn a_discontinuity_before_the_parts_of_the_open_segment_precedes_their_samples() {
    let (init, first, second) = fixture();
    let mut client = client();
    let _ = requests(&mut client);
    let text = format!(
        "{}#EXTINF:2.0,\ns0.m4s\n#EXT-X-DISCONTINUITY\n\
         #EXT-X-PART:DURATION=0.5,URI=\"p1.0.m4s\"\n",
        head()
    );
    client.on_playlist(text.as_bytes()).expect("playlist");
    let _ = requests(&mut client);
    client.on_resource(ResourceId::Init, &init).expect("init");
    client
        .on_resource(
            ResourceId::Segment {
                msn: MediaSequence::new(0),
            },
            &first,
        )
        .expect("segment 0");
    let _ = std::iter::from_fn(|| client.next_output()).count();
    client
        .on_resource(
            ResourceId::Part {
                msn: MediaSequence::new(1),
                part: broadcast_hls::PartIndex::new(0),
            },
            &second,
        )
        .expect("the open segment's part");
    let outputs: Vec<_> = std::iter::from_fn(|| client.next_output()).collect();
    let discontinuity = outputs
        .iter()
        .position(|o| matches!(o, Output::Discontinuity))
        .expect("a discontinuity is signalled while the segment is open");
    let samples = outputs
        .iter()
        .position(|o| matches!(o, Output::Samples { .. }))
        .expect("the part's samples");
    assert!(discontinuity < samples, "{outputs:?}");
}
