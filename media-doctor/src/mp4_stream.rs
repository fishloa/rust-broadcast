//! Stream an MP4 file's container checks through
//! [`Mp4Demux`].
//!
//! The caller owns the open file; this module reads exactly the byte ranges the
//! stage asks for, one bounded buffer at a time, so the file is never held
//! whole. The `moov` box (a bounded unit) is kept so the `hvc1`/`hev1`
//! sample-entry warnings can be checked.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};

use broadcast_core::ids::TrackId;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig};
use transmux::{DemuxEvent, TrackSpec};

use broadcast_bitstream::vp9::Vp9Limits;

use crate::container_codec::ContainerCodecChecker;
use crate::diagnostics::track_facts::{emit_sample_facts, emit_spec_facts};
use crate::report::{Location, Report};

/// Run the container checks over `file` (of `len` bytes), appending findings.
pub fn check_mp4_file(
    file: &mut File,
    len: u64,
    report: &mut Report,
    limits: isobmff::Limits,
    vp9_limits: &Vp9Limits,
) -> io::Result<()> {
    // A validator refuses what a player may carry: every fault is a finding.
    let config = Mp4DemuxConfig::new(limits)
        .with_total_len(Some(len))
        .with_mode(isobmff::Mode::Strict);
    let mut demux = Mp4Demux::seekable(config);
    let mut checker = ContainerCodecChecker::new(vp9_limits);
    let mut moov: Option<Vec<u8>> = None;
    let mut specs: Vec<TrackSpec> = Vec::new();
    let mut first_sample_seen: BTreeSet<TrackId> = BTreeSet::new();
    let verdict = transmux::mp4_demux::drive(
        &mut demux,
        |offset, want| {
            let bytes = read_range(file, offset, want)?;
            if moov.is_none() && is_moov_box(&bytes) {
                moov = Some(bytes.clone());
            }
            Ok::<_, io::Error>(bytes.into())
        },
        |_, event| {
            checker.event(&event, report);
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    emit_spec_facts(&spec, Location::at_track(0, spec.track_id), report);
                    specs.push(spec);
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    if first_sample_seen.insert(track_id)
                        && let Some(spec) = specs.iter().find(|s| s.track_id == track_id)
                    {
                        emit_sample_facts(spec, &sample, Location::at_track(0, track_id), report);
                    }
                }
                _ => {}
            }
            Ok(())
        },
    )?;
    drop(verdict);
    if let Some(moov) = moov {
        checker.sample_entries(&moov, &limits, report);
    }
    Ok(())
}

fn is_moov_box(bytes: &[u8]) -> bool {
    bytes.len() >= isobmff::box_types::BOX_HEADER_MIN_SIZE
        && bytes[4..8] == isobmff::init_segment::MOOV[..]
}

/// Read up to `len` bytes at `offset`, fewer only at end of file; the buffer
/// grows with the bytes delivered, never to the demanded `len`.
pub(crate) fn read_range(file: &mut File, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buffer = Vec::new();
    isobmff::driver::read_up_to(file, &mut buffer, len)?;
    Ok(buffer)
}
