use super::*;

pub(crate) fn drive_ts<R: Read>(
    reader: &mut R,
    damaged_units: UnitLossPolicy,
    sink: &mut EventSink<'_>,
) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    let mut demux = StreamingTsDemux::new(ts_demux_limits().with_damaged_units(damaged_units));
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        demux.feed(&buf[..read])?;
        while let Some(event) = demux.poll_event() {
            sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
        }
    }
    demux.finish()?;
    while let Some(event) = demux.poll_event() {
        sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
    }
    Ok(())
}

pub(crate) fn drive_flv<R: Read>(reader: &mut R, sink: &mut EventSink<'_>) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    let mut demux = StreamingFlvDemux::new(flv_limits());
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        demux
            .feed(&buf[..read])
            .map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
        while let Some(event) = demux.poll_event() {
            sink(event, Some(crate::flv::FLV_TIMESCALE))?;
        }
    }
    let finished = demux.finish();
    while let Some(event) = demux.poll_event() {
        sink(event, Some(crate::flv::FLV_TIMESCALE))?;
    }
    finished.map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
    Ok(())
}

pub(crate) fn drive_ps<R: Read>(reader: &mut R, sink: &mut EventSink<'_>) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    let mut demux = StreamingPsDemux::new(ps_demux_limits());
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        demux.feed(&buf[..read], Instant::ZERO)?;
        while let Some(event) = demux.poll() {
            sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
        }
    }
    demux.finish()?;
    while let Some(event) = demux.poll() {
        sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
    }
    Ok(())
}

/// Demux a seekable input to EOF, calling `sink` for each event.
pub(crate) fn drive_seekable<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    damaged_units: UnitLossPolicy,
    sink: &mut EventSink<'_>,
) -> CliResult<()> {
    match container {
        Container::MpegTs => drive_ts(reader, damaged_units, sink),
        Container::Flv => drive_flv(reader, sink),
        Container::Mp4 => {
            let mut demux =
                Mp4Demux::seekable(Mp4DemuxConfig::new(isobmff_limits()).with_total_len(total_len));
            crate::mp4_demux::drive_read_seek::<_, CliError>(
                &mut demux,
                reader,
                |demux, event| sink(event, demux.movie_timescale()),
            )??;
            Ok(())
        }
        Container::MpegPs => drive_ps(reader, sink),
        Container::WebM => {
            let mut demux = MatroskaDemux::seekable(
                MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_limits(matroska_limits())
                    .with_max_held_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_max_unspaced_hold_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_total_len(total_len),
            );
            loop {
                while let Some(event) = demux.poll() {
                    sink(event, Some(IR_TIMESCALE))?;
                }
                let demand = demux.demand();
                let Demand::At { offset, len } = demand else {
                    break;
                };
                let read = read_at(reader, offset, len)?;
                demux.feed(
                    MatroskaInput::At {
                        offset,
                        bytes: read,
                    },
                    Instant::ZERO,
                )?;
            }
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(IR_TIMESCALE))?;
            }
            Ok(())
        }
    }
}

/// Demux a forward-only input to EOF, calling `sink` for each event.
pub(crate) fn drive_forward<R: Read>(
    reader: &mut R,
    container: Container,
    damaged_units: UnitLossPolicy,
    sink: &mut EventSink<'_>,
) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    match container {
        Container::MpegTs => drive_ts(reader, damaged_units, sink),
        Container::Flv => drive_flv(reader, sink),
        Container::Mp4 => {
            let mut demux = Mp4Demux::sequential(
                Mp4DemuxConfig::new(isobmff_limits())
                    .with_read_window(core::num::NonZeroUsize::new(CLI_MP4_READ_WINDOW)),
            );
            let mut declared = false;
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(Mp4Input::Next(&buf[..read]), Instant::ZERO)?;
                if !declared {
                    let specs: Vec<TrackSpec> = demux.init_tracks().cloned().collect();
                    declared = !specs.is_empty();
                    for spec in specs {
                        sink(DemuxEvent::TrackAdded(spec), demux.movie_timescale())?;
                    }
                }
                while let Some(event) = demux.poll() {
                    sink(event, demux.movie_timescale())?;
                }
            }
            demux.feed(Mp4Input::Eof, Instant::ZERO)?;
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, demux.movie_timescale())?;
            }
            Ok(())
        }
        Container::MpegPs => drive_ps(reader, sink),
        Container::WebM => {
            let mut demux = MatroskaDemux::sequential(
                MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_limits(matroska_limits())
                    .with_max_held_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_max_unspaced_hold_bytes(CLI_MATROSKA_MAX_HELD_BYTES),
            );
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(MatroskaInput::Next(&buf[..read]), Instant::ZERO)?;
                while let Some(event) = demux.poll() {
                    sink(event, Some(IR_TIMESCALE))?;
                }
            }
            demux.feed(MatroskaInput::Eof, Instant::ZERO)?;
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(IR_TIMESCALE))?;
            }
            Ok(())
        }
    }
}

/// Map an FLV demux failure to a stable static reason (the library `Error`
/// variant takes `&'static str`).
fn flv_reason(_error: crate::flv::FlvError) -> &'static str {
    "FLV demux failed"
}
