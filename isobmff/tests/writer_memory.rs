//! A progressive write of a million samples holds one `moov`, not one per
//! consumer: the writer hands its `moov` over by value, so the memory the
//! write leaves live is the plan plus the one `moov` the caller now owns.

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::plan::{PlanBuilder, PlanSample};
use isobmff::writer::{
    FileType, Interleave, Layout, MovieHeader, SampleEntry, Sink, TrackSetup, Writer,
};

#[global_allocator]
static PEAK: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const SAMPLES: u32 = 1_000_000;
const MOVIE_TIMESCALE: u32 = 1_000;
const RAW_ENTRY: [u8; 8] = [0, 0, 0, 8, b'a', b'v', b'c', b'1'];
/// What the write may leave live beyond the plan and the one `moov`.
const SLACK_BYTES: usize = 1 << 20;

fn plan() -> isobmff::plan::OwnedPlan {
    let timescale = Timescale::try_new(MOVIE_TIMESCALE).expect("timescale");
    let setup = TrackSetup::new(
        TrackId::new(1),
        *b"vide",
        b"VideoHandler\0".to_vec(),
        timescale,
        SampleEntry::Raw {
            fourcc: *b"avc1",
            body: RAW_ENTRY.to_vec(),
        },
    );
    let mut builder = PlanBuilder::new(vec![setup], test_harness::isobmff_limits());
    for index in 0..SAMPLES {
        builder
            .push(
                TrackId::new(1),
                PlanSample {
                    duration: 40,
                    composition_offset: 0,
                    sync: index % 30 == 0,
                    size: 1_000 + index % 97,
                    description_index: 1,
                },
            )
            .expect("push");
    }
    builder
        .set_durations(
            TrackId::new(1),
            u64::from(SAMPLES) * 40,
            u64::from(SAMPLES) * 40,
        )
        .expect("durations");
    builder.finish().expect("plan")
}

#[test]
fn a_million_sample_progressive_write_leaves_one_moov_live() {
    let plan = plan();
    let plan_bytes = usize::try_from(SAMPLES).expect("samples") * core::mem::size_of::<u32>();
    let timescale = Timescale::try_new(MOVIE_TIMESCALE).expect("timescale");
    let layout = Layout::new(true, Interleave::ByDuration { millis: 500 }, Sink::Seekable);
    let before = PEAK.live();
    let mut writer = Writer::progressive(
        plan,
        layout,
        FileType::fragmented(),
        MovieHeader::new(timescale),
        test_harness::isobmff_limits(),
    )
    .expect("writer");
    let owned: Vec<Vec<u8>> = writer
        .header()
        .into_iter()
        .map(|write| write.bytes.into_owned())
        .collect();
    let moov = owned.iter().map(Vec::len).max().expect("a moov");
    let live = PEAK.live().saturating_sub(before);
    assert!(
        live < plan_bytes + moov + SLACK_BYTES,
        "live {live} bytes after the header was taken: the plan is about {plan_bytes}, one moov {moov}"
    );
    drop(owned);
}
