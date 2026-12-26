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
    drive_seekable_until(
        reader,
        container,
        total_len,
        damaged_units,
        &mut |event, movie, _| sink(event, movie).map(|()| ControlFlow::Continue(())),
    )
}

/// The event sink of a run its sink may end early: the third argument is how
/// many tracks the container declares in all, when that is fixed once read
/// (MP4 and Matroska); `None` for a container whose track set can change as it
/// goes, which the sink must therefore not stop (TS, PS, FLV).
pub(crate) type StoppableSink<'a> =
    dyn FnMut(DemuxEvent, Option<Timescale>, Option<usize>) -> CliResult<ControlFlow<()>> + 'a;

enum Stopped {
    Early,
    Failed(CliError),
    Io(std::io::Error),
}

impl From<std::io::Error> for Stopped {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// [`drive_seekable`] whose `sink` may end the run: a `Break` returns at once,
/// without the rest of the input. Only MP4 and Matroska offer the declared
/// track count; the other containers are read to the end.
pub(crate) fn drive_seekable_until<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    damaged_units: UnitLossPolicy,
    sink: &mut StoppableSink<'_>,
) -> CliResult<()> {
    let mut whole = |event, movie| sink(event, movie, None).map(|_| ());
    match container {
        Container::MpegTs => drive_ts(reader, damaged_units, &mut whole),
        Container::Flv => drive_flv(reader, &mut whole),
        Container::Mp4 => {
            let mut demux =
                Mp4Demux::seekable(Mp4DemuxConfig::new(isobmff_limits()).with_total_len(total_len));
            let driven = crate::mp4_demux::drive_read_seek::<_, Stopped>(
                &mut demux,
                reader,
                |demux, event| match sink(event, demux.movie_timescale(), demux.declared_tracks()) {
                    Ok(ControlFlow::Continue(())) => Ok(()),
                    Ok(ControlFlow::Break(())) => Err(Stopped::Early),
                    Err(error) => Err(Stopped::Failed(error)),
                },
            );
            match driven {
                Ok(verdict) => Ok(verdict?),
                Err(Stopped::Early) => Ok(()),
                Err(Stopped::Failed(error)) => Err(error),
                Err(Stopped::Io(error)) => Err(error.into()),
            }
        }
        Container::MpegPs => drive_ps(reader, &mut whole),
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
                    let flow = sink(event, Some(IR_TIMESCALE), demux.declared_tracks())?;
                    if flow.is_break() {
                        return Ok(());
                    }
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
                let flow = sink(event, Some(IR_TIMESCALE), demux.declared_tracks())?;
                if flow.is_break() {
                    return Ok(());
                }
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
