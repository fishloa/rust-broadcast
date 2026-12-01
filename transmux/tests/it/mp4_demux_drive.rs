//! The shared seekable driver: one error policy for a truncated image and a
//! failing read, and the same events from a slice and from a `Read + Seek`.

use std::io::{Cursor, Error, ErrorKind};
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, drive, drive_read_seek, drive_slice};

const FIXTURE: &str = "mp4/hevc-frag.mp4";

fn demux_of(len: usize) -> Mp4Demux {
    Mp4Demux::seekable(
        Mp4DemuxConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(u64::try_from(len).expect("fits"))),
    )
}

fn names(events: &[DemuxEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| {
            format!("{event:?}")
                .split(['(', ' ', '{'])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

#[test]
fn a_slice_and_a_reader_deliver_the_same_events() {
    let image = test_fixtures::read(FIXTURE);
    let mut from_slice = Vec::new();
    let mut demux = demux_of(image.len());
    drive_slice::<std::convert::Infallible>(&mut demux, &image, |_, event| {
        from_slice.push(event);
        Ok(())
    })
    .expect("a slice cannot fail")
    .expect("the fixture demuxes");

    let mut from_reader = Vec::new();
    let mut demux = demux_of(image.len());
    drive_read_seek::<_, Error>(&mut demux, &mut Cursor::new(&image), |_, event| {
        from_reader.push(event);
        Ok(())
    })
    .expect("an in-memory reader cannot fail")
    .expect("the fixture demuxes");

    assert!(
        from_slice
            .iter()
            .any(|event| matches!(event, DemuxEvent::Sample { .. }))
    );
    assert_eq!(names(&from_slice), names(&from_reader));
}

#[test]
fn a_failing_read_is_the_outer_error_and_never_a_panic() {
    let image = test_fixtures::read(FIXTURE);
    let mut demux = demux_of(image.len());
    let outcome = drive(
        &mut demux,
        |_, _| Err(Error::new(ErrorKind::UnexpectedEof, "disk gone")),
        |_, _| Ok::<(), Error>(()),
    );
    let error = outcome.expect_err("the read failure is the caller's");
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn a_truncated_image_still_delivers_what_it_holds() {
    let image = test_fixtures::read(FIXTURE);
    let cut = image.len() / 2;
    let mut events = Vec::new();
    let mut demux = demux_of(cut);
    let verdict = drive_slice::<std::convert::Infallible>(&mut demux, &image[..cut], |_, event| {
        events.push(event);
        Ok(())
    })
    .expect("a slice cannot fail");
    drop(verdict);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DemuxEvent::TrackAdded(_))),
        "the movie header survives the cut: {:?}",
        names(&events)
    );
}
