//! Best effort is the reader's default: it tolerates the faults the design
//! lists, each published once as the workspace's one report, a
//! [`Damage`](broadcast_core::damage::Damage); strict mode keeps failing them.
//!
//! Every damaged input is made in the test from a real fixture; no damaged
//! file is committed.

use std::io::Cursor;

use broadcast_core::damage::{Damage, DamageKind};
use isobmff::Error;
use isobmff::driver::{DriverStep, FileReader, ForwardReader};
use isobmff::reader::{Mode, Reader, ReaderConfig, SampleOrder, Step};
use isobmff::sample_table::SampleRef;

struct Drive {
    samples: Vec<SampleRef>,
    warnings: Vec<Damage>,
    error: Option<Error>,
}

fn drive(data: &[u8], config: ReaderConfig) -> Drive {
    let mut reader =
        Reader::new(config.with_total_len(Some(u64::try_from(data.len()).expect("length"))));
    let mut drive = Drive {
        samples: Vec::new(),
        warnings: Vec::new(),
        error: None,
    };
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let (offset, len) = (range.offset(), range.len());
                let start = usize::try_from(offset).expect("offset");
                let end = usize::try_from(offset + len).expect("end");
                if let Err(error) = reader.supply(offset, &data[start..end]) {
                    drive.error = Some(error);
                    break;
                }
            }
            Ok(Step::Sample(sample)) => drive.samples.push(sample),
            Ok(Step::Damage(warning)) => drive.warnings.push(warning),
            Ok(Step::Done) => break,
            Ok(_) => {}
            Err(error) => {
                drive.error = Some(error);
                break;
            }
        }
    }
    drive
}

fn strict(data: &[u8]) -> Drive {
    drive(
        data,
        ReaderConfig::new(test_harness::isobmff_limits())
            .with_order(SampleOrder::File)
            .with_mode(Mode::Strict),
    )
}

fn permissive(data: &[u8]) -> Drive {
    drive(
        data,
        ReaderConfig::new(test_harness::isobmff_limits()).with_order(SampleOrder::File),
    )
}

/// `Some(bytes)` for a fixture in either tier, `None` after the loud skip
/// line when only the private tier holds it and that tier is unavailable.
fn fixture(rel: &str) -> Option<Vec<u8>> {
    let path = test_fixtures::require(&format!("mp4/{rel}"), "permissive")?;
    Some(std::fs::read(&path).expect("fixture bytes"))
}

fn top_boxes(data: &[u8]) -> Vec<(usize, usize, [u8; 4])> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = usize::try_from(u32::from_be_bytes([
            data[at],
            data[at + 1],
            data[at + 2],
            data[at + 3],
        ]))
        .expect("size");
        if size < 8 || at + size > data.len() {
            break;
        }
        out.push((at, size, data[at + 4..at + 8].try_into().expect("fourcc")));
        at += size;
    }
    out
}

fn top(data: &[u8], fourcc: &[u8; 4]) -> (usize, usize) {
    top_boxes(data)
        .into_iter()
        .find(|(_, _, found)| found == fourcc)
        .map(|(at, size, _)| (at, size))
        .unwrap_or_else(|| panic!("{fourcc:?} box"))
}

fn last_moof(data: &[u8]) -> usize {
    top_boxes(data)
        .into_iter()
        .filter(|(_, _, fourcc)| fourcc == b"moof")
        .map(|(at, _, _)| at)
        .next_back()
        .expect("a moof")
}

/// The last `moof`'s first `trun` sample count, inflated so its runs no longer
/// fit the following `mdat`.
fn damage_middle_moof(data: &[u8]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    let moofs: Vec<usize> = top_boxes(data)
        .into_iter()
        .filter(|(_, _, fourcc)| fourcc == b"moof")
        .map(|(at, _, _)| at)
        .collect();
    let at = moofs[1];
    let end = at
        + top_boxes(&data[at..])
            .first()
            .map(|(_, size, _)| *size)
            .expect("moof size");
    let needle = data[at..end]
        .windows(4)
        .position(|w| w == b"trun")
        .expect("trun")
        + at;
    let count_at = needle + 8;
    let count = u32::from_be_bytes(damaged[count_at..count_at + 4].try_into().expect("count"));
    let inflated = count.saturating_add(1024);
    damaged[count_at..count_at + 4].copy_from_slice(&inflated.to_be_bytes());
    damaged
}

fn damage_mvhd_timescale(data: &[u8]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    let (moov, _) = top(data, b"moov");
    let mut at = moov + 8;
    while at + 8 <= data.len() {
        let size = usize::try_from(u32::from_be_bytes([
            data[at],
            data[at + 1],
            data[at + 2],
            data[at + 3],
        ]))
        .expect("size");
        if &data[at + 4..at + 8] == b"mvhd" {
            let version = data[at + 8];
            let timescale = if version == 1 { at + 28 } else { at + 20 };
            damaged[timescale..timescale + 4].fill(0);
            return damaged;
        }
        at += size;
    }
    panic!("mvhd");
}

fn damage_moov_child_overrun(data: &[u8]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    let (moov, size) = top(data, b"moov");
    let children = top_boxes(&data[moov + 8..moov + size]);
    let (at, _, _) = *children.last().expect("a moov child");
    let absolute = moov + 8 + at;
    let old = u32::from_be_bytes(damaged[absolute..absolute + 4].try_into().expect("size"));
    damaged[absolute..absolute + 4].copy_from_slice(&old.saturating_add(4).to_be_bytes());
    damaged
}

fn stsd_entry(data: &[u8]) -> usize {
    let (moov, size) = top(data, b"moov");
    find_box(data, moov + 8, moov + size, b"stsd").expect("stsd") + 16
}

fn find_box(data: &[u8], start: usize, end: usize, fourcc: &[u8; 4]) -> Option<usize> {
    let mut at = start;
    while at + 8 <= end {
        let size = usize::try_from(u32::from_be_bytes([
            data[at],
            data[at + 1],
            data[at + 2],
            data[at + 3],
        ]))
        .ok()?;
        if size < 8 || at + size > end {
            return None;
        }
        if &data[at + 4..at + 8] == fourcc {
            return Some(at);
        }
        if matches!(
            &data[at + 4..at + 8],
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"dinf" | b"edts" | b"udta" | b"mvex"
        ) && let Some(found) = find_box(data, at + 8, at + size, fourcc)
        {
            return Some(found);
        }
        at += size;
    }
    None
}

fn damage_avc_config(data: &[u8]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    let start = stsd_entry(data);
    let end = start
        + usize::try_from(u32::from_be_bytes(
            data[start..start + 4].try_into().expect("size"),
        ))
        .expect("size");
    let needle = data[start..end]
        .windows(4)
        .position(|w| w == b"avcC")
        .expect("avcC")
        + start;
    damaged[needle..needle + 4].copy_from_slice(b"xxxx");
    damaged
}

fn damage_wave_esds(data: &[u8]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    let (moov, _) = top(data, b"moov");
    let needle = data[moov..]
        .windows(4)
        .position(|w| w == b"esds")
        .expect("esds")
        + moov;
    damaged[needle..needle + 4].copy_from_slice(b"xxxx");
    damaged
}

fn sample_key(sample: &SampleRef) -> (u32, u32, u64, u64, u32) {
    (
        sample.track.value(),
        sample.index,
        sample.decode_time,
        sample.offset,
        sample.size,
    )
}

fn assert_prefix(permissive: &[SampleRef], undamaged: &[SampleRef], before: u64) {
    let expected: Vec<_> = undamaged
        .iter()
        .filter(|sample| sample.offset < before)
        .map(sample_key)
        .collect();
    let got: Vec<_> = permissive
        .iter()
        .filter(|sample| sample.offset < before)
        .map(sample_key)
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn a_moov_child_overrun_is_clamped_with_a_warning() {
    let Some(data) = fixture("quicktime/lavf-aac-tmcd.mov") else {
        return;
    };
    let damaged = damage_moov_child_overrun(&data);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    // The overrun is carried and reported: the walk clamps the box, or keeps
    // the bytes past the last child's end as a reported tail.
    assert!(
        lenient
            .warnings
            .iter()
            .any(|damage| matches!(damage.what(), "clamped-box" | "trailing-bytes")),
        "{:?}",
        lenient.warnings
    );
    assert_eq!(
        lenient.samples.iter().map(sample_key).collect::<Vec<_>>(),
        good.samples.iter().map(sample_key).collect::<Vec<_>>()
    );
}

#[test]
fn an_unparseable_sample_entry_is_kept_raw_with_a_warning() {
    let Some(data) = fixture("camera/gopro-karma.mp4") else {
        return;
    };
    let damaged = damage_avc_config(&data);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    assert!(lenient.warnings.iter().any(|damage| {
        damage.what() == "unparseable-sample-entry" && damage.fourcc() == Some(*b"avc1")
    }));
    assert_eq!(lenient.samples.len(), good.samples.len());
}

#[test]
fn a_wave_atom_without_esds_is_kept_with_a_warning() {
    let Some(data) = fixture("quicktime/lavf-aac-tmcd.mov") else {
        return;
    };
    let damaged = damage_wave_esds(&data);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    assert!(matches!(
        lenient.warnings.as_slice(),
        [damage, ..] if damage.what() == "wave-without-esds"
    ));
    assert_eq!(
        lenient.samples.iter().map(sample_key).collect::<Vec<_>>(),
        good.samples.iter().map(sample_key).collect::<Vec<_>>()
    );
}

#[test]
fn a_zero_movie_timescale_is_reported_with_a_warning() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let damaged = damage_mvhd_timescale(&data);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    // A zero movie timescale cannot be read as a timescale: the header is
    // replaced by a one-tick default and reported.
    assert!(
        lenient
            .warnings
            .iter()
            .any(|damage| matches!(damage.what(), "zero-movie-timescale" | "synthesized-box")),
        "{:?}",
        lenient.warnings
    );
    assert_eq!(
        lenient.samples.iter().map(sample_key).collect::<Vec<_>>(),
        good.samples.iter().map(sample_key).collect::<Vec<_>>()
    );
}

/// Issue #4456: the tolerant read computes with a zero movie timescale as 1,
/// but the plan's movie shell keeps the wire zero, so a rewrite writes it back.
#[test]
fn a_zero_movie_timescale_stays_zero_in_the_plan() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let damaged = damage_mvhd_timescale(&data);
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(damaged.len() as u64)),
    );
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(damaged.len());
                reader
                    .supply(range.offset(), &damaged[start..end])
                    .expect("supply");
            }
            Step::Tracks(_) => break,
            Step::Done => panic!("no track table"),
            _ => {}
        }
    }
    assert_eq!(
        reader.movie_timescale(),
        Some(broadcast_core::timescale!(1)),
        "the reader computes with 1"
    );
    let plan = reader
        .plan()
        .expect("plan")
        .to_owned_plan(&test_harness::isobmff_limits())
        .expect("owned plan");
    let shell = plan.shell().expect("a read plan carries its shell");
    assert_eq!(shell.mvhd.timescale, None, "the shell keeps the wire zero");
}

/// Every `mdhd` offset of `data`, in file order: one per `trak` of the `moov`.
fn mdhd_offsets(data: &[u8]) -> Vec<usize> {
    let (moov, moov_size) = top(data, b"moov");
    let mut out = Vec::new();
    let mut at = moov + 8;
    while at + 8 <= moov + moov_size {
        let size = usize::try_from(u32::from_be_bytes([
            data[at],
            data[at + 1],
            data[at + 2],
            data[at + 3],
        ]))
        .expect("size");
        if &data[at + 4..at + 8] == b"trak" {
            out.push(find_box(data, at + 8, at + size, b"mdhd").expect("mdhd"));
        }
        at += size;
    }
    out
}

/// Zero the `mdhd` timescale of the tracks at these `mdhd` offsets.
fn damage_mdhd_timescales(data: &[u8], mdhds: &[usize]) -> Vec<u8> {
    let mut damaged = data.to_vec();
    for &at in mdhds {
        let timescale = if data[at + 8] == 1 { at + 28 } else { at + 20 };
        damaged[timescale..timescale + 4].fill(0);
    }
    damaged
}

/// Issue #4302: a zero `mdhd` timescale costs that track (reported as a
/// dropped track at its `trak`), never the movie: the other track plays.
#[test]
fn a_zero_media_timescale_drops_that_track_only() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let mdhds = mdhd_offsets(&data);
    assert_eq!(mdhds.len(), 2, "two tracks");
    let damaged = damage_mdhd_timescales(&data, &mdhds[..1]);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    assert!(lenient.error.is_none(), "{:?}", lenient.error);
    assert!(
        lenient
            .warnings
            .iter()
            .any(|damage| damage.kind() == DamageKind::TrackDropped),
        "{:?}",
        lenient.warnings
    );
    let dropped = good.samples.first().expect("samples").track;
    let kept: Vec<_> = good
        .samples
        .iter()
        .filter(|sample| sample.track != dropped)
        .map(sample_key)
        .collect();
    assert!(!kept.is_empty(), "the other track has samples");
    assert_eq!(
        lenient.samples.iter().map(sample_key).collect::<Vec<_>>(),
        kept
    );
}

/// Issue #4302: when every track states a zero `mdhd` timescale, best effort
/// reports each dropped track and finishes; only strict mode fails.
#[test]
fn a_movie_whose_every_track_has_a_zero_media_timescale_finishes_with_damage() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let damaged = damage_mdhd_timescales(&data, &mdhd_offsets(&data));
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let lenient = permissive(&damaged);
    assert!(lenient.error.is_none(), "{:?}", lenient.error);
    assert!(lenient.samples.is_empty());
    assert_eq!(
        lenient
            .warnings
            .iter()
            .filter(|damage| damage.kind() == DamageKind::TrackDropped)
            .count(),
        2,
        "{:?}",
        lenient.warnings
    );
}

/// Issue #4302: a movie whose every `trak` cannot be read at all (here each
/// lost its `tkhd`) reports each one dropped and finishes; only strict mode
/// fails, and only a `moov` that states no `trak` is the no-track error.
#[test]
fn a_movie_whose_every_trak_is_unreadable_finishes_with_damage() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let (moov, moov_size) = top(&data, b"moov");
    let mut damaged = data.clone();
    let mut renamed = 0;
    for at in moov..moov + moov_size - 4 {
        if &data[at..at + 4] == b"tkhd" {
            damaged[at..at + 4].copy_from_slice(b"free");
            renamed += 1;
        }
    }
    assert_eq!(renamed, 2, "two tracks");
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let lenient = permissive(&damaged);
    assert!(lenient.error.is_none(), "{:?}", lenient.error);
    assert!(lenient.samples.is_empty());
    assert_eq!(
        lenient
            .warnings
            .iter()
            .filter(|damage| damage.kind() == DamageKind::TrackDropped)
            .count(),
        2,
        "{:?}",
        lenient.warnings
    );
}

#[test]
fn a_truncated_final_mdat_emits_the_samples_inside_it() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let truncated = &data[..data.len() - 256];
    let strict_drive = strict(truncated);
    assert!(strict_drive.error.is_some());
    let lenient = permissive(truncated);
    assert!(
        matches!(
            lenient.warnings.as_slice(),
            [damage] if damage.kind() == DamageKind::InputTruncated && damage.what() == "truncated-mdat"
        ),
        "{:?}",
        lenient.warnings
    );
    assert_eq!(
        lenient.samples.iter().map(sample_key).collect::<Vec<_>>(),
        strict_drive
            .samples
            .iter()
            .map(sample_key)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_truncated_final_moof_is_reported_after_the_complete_fragments() {
    let Some(data) = fixture("h264-aac-frag.mp4") else {
        return;
    };
    let cut = last_moof(&data) + 12;
    let truncated = &data[..cut];
    assert!(strict(truncated).error.is_some());
    let good = strict(&data);
    let lenient = permissive(truncated);
    assert!(matches!(
        lenient.warnings.as_slice(),
        [damage] if damage.kind() == DamageKind::InputTruncated
            && damage.what() == "truncated-fragment"
    ));
    assert_prefix(
        &lenient.samples,
        &good.samples,
        u64::try_from(cut).expect("cut"),
    );
}

#[test]
fn a_malformed_middle_moof_is_skipped_with_a_warning() {
    let Some(data) = fixture("h264-aac-frag.mp4") else {
        return;
    };
    let damaged = damage_middle_moof(&data);
    assert!(strict(&damaged).error.is_some(), "strict refuses");
    let good = strict(&data);
    let lenient = permissive(&damaged);
    let moofs: Vec<usize> = top_boxes(&data)
        .into_iter()
        .filter(|(_, _, fourcc)| fourcc == b"moof")
        .map(|(at, _, _)| at)
        .collect();
    let fault = u64::try_from(moofs[1]).expect("offset");
    assert!(matches!(
        lenient.warnings.as_slice(),
        [damage] if damage.kind() == DamageKind::Resynchronised
            && damage.location().byte_range().map(|range| range.offset()) == Some(fault)
    ));
    assert_prefix(&lenient.samples, &good.samples, fault);
    assert!(lenient.samples.len() > lenient.samples.iter().filter(|s| s.offset < fault).count());
}

#[test]
fn a_limits_violation_fails_identically_in_both_modes() {
    let Some(data) = fixture("quicktime/lavf-aac-tmcd.mov") else {
        return;
    };
    let limits = test_harness::isobmff_limits().with_max_moov_bytes(64);
    for mode in [Mode::Strict, Mode::Permissive] {
        let drive = drive(
            &data,
            ReaderConfig::new(test_harness::isobmff_limits())
                .with_mode(mode)
                .with_limits(limits),
        );
        assert!(matches!(
            drive.error,
            Some(Error::LimitExceeded(broadcast_core::error::LimitExceeded {
                what: "moov size",
                ..
            }))
        ));
        assert!(drive.warnings.is_empty());
    }
}

#[test]
fn both_drivers_pass_a_warning_through() {
    let Some(data) = fixture("progressive/av-faststart.mp4") else {
        return;
    };
    let damaged = damage_mvhd_timescale(&data);
    let config = ReaderConfig::new(test_harness::isobmff_limits());
    let mut file = FileReader::new(Cursor::new(damaged.clone()), config.clone()).expect("file");
    assert_warning(&mut file);
    let mut forward = ForwardReader::new(Cursor::new(damaged), config);
    assert_warning_forward(&mut forward);
}

fn assert_warning<R: std::io::Read + std::io::Seek>(reader: &mut FileReader<R>) {
    loop {
        match reader.step().expect("driver step") {
            DriverStep::Damage(damage)
                if matches!(damage.what(), "zero-movie-timescale" | "synthesized-box") =>
            {
                return;
            }
            DriverStep::Done => panic!("no warning"),
            _ => {}
        }
    }
}

fn assert_warning_forward<R: std::io::Read>(reader: &mut ForwardReader<R>) {
    loop {
        match reader.step().expect("driver step") {
            DriverStep::Damage(damage)
                if matches!(damage.what(), "zero-movie-timescale" | "synthesized-box") =>
            {
                return;
            }
            DriverStep::Done => panic!("no warning"),
            _ => {}
        }
    }
}

#[test]
fn a_cut_final_mdat_emits_its_complete_prefix() {
    let Some(data) = fixture("h264-aac-frag.mp4") else {
        return;
    };
    let (mdat, size) = top_boxes(&data)
        .into_iter()
        .filter(|(_, _, fourcc)| fourcc == b"mdat")
        .map(|(at, size, _)| (at, size))
        .next_back()
        .expect("truncated-mdat");
    let cut = mdat + 8 + (size - 8) / 2;
    let truncated = &data[..cut];
    assert!(strict(truncated).error.is_some());
    let good = strict(&data);
    let lenient = permissive(truncated);
    assert!(
        matches!(
            lenient.warnings.as_slice(),
            [damage] if damage.kind() == DamageKind::InputTruncated
        ),
        "{:?}",
        lenient.warnings
    );
    let cut64 = u64::try_from(cut).expect("cut");
    let expected: Vec<_> = good
        .samples
        .iter()
        .filter(|sample| u64::from(sample.size).saturating_add(sample.offset) <= cut64)
        .map(sample_key)
        .collect();
    let got: Vec<_> = lenient.samples.iter().map(sample_key).collect();
    assert_eq!(got, expected);
}
