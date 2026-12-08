//! Real end-to-end ingress -> `Trunk` -> egress-cursor pipeline (media-plane
//! step 3f acceptance): demux a genuine broadcast capture with
//! [`transmux::StreamingTsDemux`], adapt its [`transmux::DemuxEvent`] stream
//! into the [`IngestSession`] shape [`IngestDriver`] drives, and subscribe a
//! [`media_plane::SampleCursor`] to the resulting [`media_plane::Trunk`] to
//! show real decoded samples flowing out the far end -- the four-layer
//! architecture from the crate-root docs, exercised with genuine samples
//! rather than the one-byte synthetic samples the unit tests use.
//!
//! Streams `fixtures/ts/h264-aac.ts` (a real broadcast capture shared across
//! this workspace's crates -- see `fixtures/ts/PROVENANCE.md`) from disk in
//! bounded chunks.
//!
//! ```text
//! cargo run -p media-plane --example ingest_trunk_playback --features std
//! ```

use mpeg_ts::ts::TS_PACKET_SIZE;
use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::fs::File;
use std::io::{self, BufReader, Read};

use broadcast_core::stage::{Demand, Instant, Stage};
use media_plane::{
    HandshakePolicy, IngestDriver, IngestSession, ProgramId, RetentionClass, SampleCursorItem,
    SessionEvent, TrunkConfig, TrunkLimits,
};
use transmux::{DemuxEvent, StreamingTsDemux};

/// This program's Transport Stream bounds: no PES ceiling, 4 MiB of probe
/// backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed.
const TS_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

const FIXTURE: &str = "ts/h264-aac.ts";

/// Adapts [`StreamingTsDemux`]'s [`DemuxEvent`] stream into the
/// [`IngestSession`] shape: everything demuxed from this real single-program
/// capture lands on one program ([`ProgramId::new(0)`]), matching how a real SPTS
/// ingest session would report it -- see the module doc for why this exists
/// (no concrete `IngestSession` ships in `media-plane` itself; that is
/// sibling crates' job, e.g. `rtmp-runtime`).
struct TsIngestSession {
    demux: StreamingTsDemux,
    announced: bool,
    pending: VecDeque<SessionEvent>,
}

impl Stage for TsIngestSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), Infallible> {
        self.demux.feed(input).expect("valid timing");
        self.drain_demux();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.pending.pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        self.demux.finish().expect("valid timing");
        self.drain_demux();
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: TS_PACKET_SIZE * 256,
        }
    }
}

impl TsIngestSession {
    /// Drain whatever `StreamingTsDemux` has ready, announcing the program
    /// (with whatever tracks have been discovered so far) the first time a
    /// `Sample` arrives -- exactly the "gate on the first sample" contract
    /// [`SessionEvent::Established`]'s own doc describes for a container
    /// with no up-front track declaration, applied here to `NewProgram`.
    fn drain_demux(&mut self) {
        let mut new_tracks = Vec::new();
        while let Some(event) = self.demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => new_tracks.push(spec),
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    if !self.announced {
                        self.pending.push_back(SessionEvent::NewProgram {
                            program: ProgramId::new(0),
                            tracks: std::mem::take(&mut new_tracks),
                        });
                        self.announced = true;
                    }
                    self.pending.push_back(SessionEvent::Sample {
                        program: ProgramId::new(0),
                        track_id,
                        retention: RetentionClass::Timed,
                        sample,
                    });
                }
                _ => {}
            }
        }
    }
}

/// Takes the default `poll_transmit` (nothing to send -- this is a replayed
/// capture, not a live handshake).
impl IngestSession for TsIngestSession {
    type Request = bytes::Bytes;
}

fn main() {
    let path = test_fixtures::path(FIXTURE);
    let file = File::open(&path).unwrap_or_else(|e| {
        panic!(
            "committed fixture {} could not be read: {e}",
            path.display()
        )
    });
    let mut reader = BufReader::new(file);

    let session = TsIngestSession {
        demux: StreamingTsDemux::new(TS_LIMITS),
        announced: false,
        pending: VecDeque::new(),
    };
    let trunk_config = TrunkConfig::new(
        TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(test_harness::values::nz(1024))
            .with_sparse_capacity(test_harness::values::nz(64))
            .with_segment_capacity(test_harness::values::nz(32))
            .with_event_capacity(test_harness::values::nz(32))
            .with_part_capacity(test_harness::values::nz(16))
            .with_waiter_capacity(test_harness::values::nz(1024))
            .with_handover_log_capacity(test_harness::values::nz(32))
            .with_track_change_log_capacity(test_harness::values::nz(1024))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(30)),
    );
    let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
    // `max_programs` bounds how many `Trunk`s one session may mint (the fifth
    // unbounded-allocation vector this workspace has had). A single capture
    // announces one program, so a small ceiling is ample here.
    let mut driver = IngestDriver::new(
        session,
        media_plane::IngestConfig::for_profile(broadcast_core::Profile::Headend, handshake)
            .with_trunk(trunk_config)
            .with_max_programs(test_harness::values::nz(4)),
    );

    // Feed the capture in bounded chunks, subscribing a `SampleCursor` the
    // moment the program is announced (right after the first chunk that
    // carries a sample) -- not after the whole file has already been fed.
    // `SampleCursor::subscribe` starts a fresh reader at "nothing published
    // yet" (a live-tail cursor, not a DVR replay from the top of the ring),
    // exactly like a real subscriber that connects mid-stream. Chunking also
    // matches how bytes actually arrive off a real connection, unlike
    // handing the whole file to one `feed` call.
    const CHUNK_PACKETS: usize = 64;
    const CHUNK_SIZE: usize = TS_PACKET_SIZE * CHUNK_PACKETS;
    let mut chunk = vec![0u8; CHUNK_SIZE];
    let mut cursor = None;
    let mut per_track: BTreeMap<u32, usize> = BTreeMap::new();
    let mut lagged = 0u64;

    let drain_cursor = |cursor: &mut Option<media_plane::SampleCursor>,
                        per_track: &mut BTreeMap<u32, usize>,
                        lagged: &mut u64| {
        if let Some(c) = cursor {
            while let Some(item) = c.poll() {
                match item {
                    SampleCursorItem::Timed { track_id, .. } => {
                        *per_track.entry(track_id.value()).or_insert(0) += 1;
                    }
                    SampleCursorItem::Lagged { skipped } => *lagged += skipped,
                    other => println!("ingest_trunk_playback: other cursor item: {other:?}"),
                }
            }
        }
    };

    let mut total_bytes = 0usize;
    let mut chunk_index = 0u64;
    loop {
        let read = read_chunk(&mut reader, &mut chunk).unwrap_or_else(|e| {
            panic!(
                "committed fixture {} could not be read: {e}",
                path.display()
            )
        });
        if read == 0 {
            break;
        }
        total_bytes += read;
        driver.feed(&chunk[..read], Instant::from_nanos(chunk_index));
        if cursor.is_none()
            && let Some(trunk) = driver.trunk(ProgramId::new(0))
        {
            cursor = Some(trunk.subscribe());
        }
        drain_cursor(&mut cursor, &mut per_track, &mut lagged);
        chunk_index += 1;
    }
    driver.finish();
    drain_cursor(&mut cursor, &mut per_track, &mut lagged);
    cursor.expect("a real TS capture with elementary streams announces a program and a Trunk");
    println!("ingest_trunk_playback: read {total_bytes} bytes from {FIXTURE}");

    println!("ingest_trunk_playback: real samples landed in the Trunk, by track_id:");
    for (track_id, count) in &per_track {
        println!("  track {track_id}: {count} sample(s)");
    }
    assert!(
        !per_track.is_empty(),
        "the real capture must have produced at least one sample end to end"
    );
    if lagged > 0 {
        println!(
            "ingest_trunk_playback: {lagged} sample(s) evicted before the cursor read them (ring bound hit)"
        );
    }
}

/// Fill `buf` from `reader`; short only at end of stream.
fn read_chunk(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
