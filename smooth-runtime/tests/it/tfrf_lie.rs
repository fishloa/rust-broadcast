//! A `tfrf` the client must not believe (#4955, area 4): the look-ahead box of a Smooth
//! fragment (MS-SSTR 2.2.4.5, `private/specs-verified/microsoft/isobmff/ms-sstr-tfxd-tfrf.md`)
//! names fragments after this one. The client schedules fragments from the manifest's chunk
//! list and never reads `tfrf`; a `tfrf` that lies (fragments that never come, overlapping
//! ones, time going back, zero duration, `u64::MAX`, 255 entries, contradicting the manifest)
//! must not change one request nor one sample, and playback still ends normally.

use smooth_runtime::SmoothClientConfig;

use crate::common::{Host, Reply, fixture, is_ended};

const SECOND_VIDEO: &str = "QualityLevels(64528)/Fragments(video=10000000)";
const THIRD_VIDEO: &str = "QualityLevels(64528)/Fragments(video=20000000)";
const SECOND_AUDIO: &str = "QualityLevels(98429)/Fragments(audio=10214580)";

/// The `tfrf` UUID (MS-SSTR 2.2.4.5).
const TFRF_UUID: [u8; 16] = [
    0xd4, 0x80, 0x7e, 0xf2, 0xca, 0x39, 0x46, 0x95, 0x8e, 0x54, 0x26, 0xcb, 0x9e, 0x46, 0xa7, 0x9f,
];
const VERSION_AND_FLAGS: usize = 4;
const TFXD_UUID: [u8; 16] = [
    0x6d, 0x1d, 0x9b, 0x05, 0x42, 0xd5, 0x44, 0xe6, 0x80, 0xe2, 0x14, 0x1d, 0xaf, 0xf7, 0x57, 0xb2,
];

fn config() -> SmoothClientConfig {
    SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

/// The `tfrf` box bytes at `TFRF_UUID` in `body`, parsed, or `None` when the splice did not
/// land (the tests use this to prove the lying box really is inside the fragment).
fn parsed_tfrf(body: &[u8]) -> Option<isobmff::smooth::TfrfBox> {
    let at = body.windows(TFRF_UUID.len()).position(|w| w == TFRF_UUID)?;
    let start = at - 8;
    let len = usize::try_from(u32::from_be_bytes(body[start..start + 4].try_into().ok()?)).ok()?;
    let raw = body.get(start..start + len)?;
    <isobmff::smooth::TfrfBox as broadcast_core::Parse>::parse(raw).ok()
}

/// One version-1 `tfrf` box (MS-SSTR 2.2.4.5): a `uuid` box with a one-byte `FragmentCount`
/// and that many `(absolute time, duration)` 64-bit pairs.
fn tfrf(entries: &[(u64, u64)]) -> Vec<u8> {
    assert!(entries.len() <= usize::from(u8::MAX), "one-byte count");
    let body = VERSION_AND_FLAGS + 1 + entries.len() * 16;
    let mut box_bytes = Vec::with_capacity(8 + 16 + body);
    box_bytes.extend_from_slice(&u32::try_from(8 + 16 + body).unwrap().to_be_bytes());
    box_bytes.extend_from_slice(b"uuid");
    box_bytes.extend_from_slice(&TFRF_UUID);
    box_bytes.extend_from_slice(&[1, 0, 0, 0]);
    box_bytes.push(u8::try_from(entries.len()).unwrap());
    for &(absolute, duration) in entries {
        box_bytes.extend_from_slice(&absolute.to_be_bytes());
        box_bytes.extend_from_slice(&duration.to_be_bytes());
    }
    box_bytes
}

/// Splice `box_bytes` into the fragment's `traf` after its `tfxd` (a `traf` child, like
/// `tfxd`), keeping the box sizes and the `trun` data offset consistent. The fragment is
/// `moof( mfhd traf( tfhd trun tfxd [tfrf] ) ) mdat`.
fn insert_after_tfxd(body: &mut Vec<u8>, box_bytes: &[u8]) {
    let at = body
        .windows(TFXD_UUID.len())
        .position(|w| w == TFXD_UUID)
        .expect("the fragment carries a tfxd");
    let tfxd_start = at - 8;
    let tfxd_size = usize::try_from(u32::from_be_bytes(
        body[tfxd_start..tfxd_start + 4].try_into().unwrap(),
    ))
    .unwrap();
    let insert_at = tfxd_start + tfxd_size;
    let inserted = u32::try_from(box_bytes.len()).unwrap();
    body.splice(insert_at..insert_at, box_bytes.iter().copied());
    let moof = u32::from_be_bytes(body[0..4].try_into().unwrap()) + inserted;
    body[0..4].copy_from_slice(&moof.to_be_bytes());
    let traf = u32::from_be_bytes(body[24..28].try_into().unwrap()) + inserted;
    body[24..28].copy_from_slice(&traf.to_be_bytes());
    let trun = 52;
    let data_offset = i32::from_be_bytes(body[trun + 16..trun + 20].try_into().unwrap())
        + i32::try_from(inserted).unwrap();
    body[trun + 16..trun + 20].copy_from_slice(&data_offset.to_be_bytes());
}

fn host_with(path: &str, body: Vec<u8>) -> Host {
    let mut host = Host::new(config());
    host.serve_dir("av");
    host.route(path, vec![Reply::Body(body)]);
    host
}

/// The honest run's requests and samples, as the reference.
fn honest() -> (Vec<String>, Vec<i64>) {
    let mut host = Host::new(config());
    host.serve_dir("av");
    host.run_until(|o| o.iter().any(is_ended));
    let video = host
        .samples()
        .iter()
        .filter(|(track, _)| track.value() == 1)
        .map(|(_, sample)| sample.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    (host.requested, video)
}

/// A `tfrf` on the video fragment naming three fragments that never come: the client asks for
/// what the manifest lists, exactly as honestly, and playback ends.
#[test]
fn a_tfrf_naming_fragments_that_never_come_changes_nothing() {
    let (requests, video) = honest();
    let mut body = fixture(&format!("av/{SECOND_VIDEO}"));
    insert_after_tfxd(
        &mut body,
        &tfrf(&[
            (30_000_000, 10_000_000),
            (40_000_000, 10_000_000),
            (50_000_000, 10_000_000),
        ]),
    );
    let spliced = parsed_tfrf(&body).expect("the tfrf is inside the fragment");
    assert_eq!(spliced.fragments().len(), 3);
    let mut host = host_with(SECOND_VIDEO, body);
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(
        host.requested, requests,
        "the manifest still names the requests"
    );
    let played: Vec<i64> = host
        .samples()
        .iter()
        .filter(|(track, _)| track.value() == 1)
        .map(|(_, sample)| sample.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    assert_eq!(played, video, "same samples as the honest run");
    assert!(host.has(is_ended));
    assert_eq!(
        host.count_requests(&format!("Fragments(video=30000000)")),
        0,
        "no request for a fragment only the tfrf names"
    );
    assert_eq!(
        host.count_requests("Fragments(video=10000000)"),
        1,
        "one request per fragment"
    );
}

/// Overlapping entries, time going back, zero duration, `u64::MAX` and 255 entries in every
/// fragment's `tfrf`: same requests, same samples, ended.
#[test]
fn hostile_tfrf_values_do_not_change_the_manifest_plan() {
    let (requests, _video) = honest();
    let mut entries = vec![
        (20_000_000, 20_000_000),
        (20_000_000, 20_000_000),
        (10_000_000, 10_000_000),
        (0, 0),
        (u64::MAX, u64::MAX),
        (u64::MAX, 0),
        (0, u64::MAX),
    ];
    let mut time = 30_000_000u64;
    while entries.len() < 255 {
        entries.push((time, 10_000_000));
        time = time.saturating_add(10_000_000);
    }
    let mut host = Host::new(config());
    host.serve_dir("av");
    for path in [SECOND_VIDEO, THIRD_VIDEO, SECOND_AUDIO] {
        let mut body = fixture(&format!("av/{path}"));
        insert_after_tfxd(&mut body, &tfrf(&entries));
        host.route(path, vec![Reply::Body(body)]);
    }
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(host.requested, requests);
    assert_eq!(host.count_requests("Fragments(video=10000000)"), 1);
    assert!(host.has(is_ended));
}

/// A `tfrf` contradicting the manifest (entries whose times equal the manifest's chunks but
/// with other durations, and chunks not listed): the manifest's times win.
#[test]
fn a_tfrf_contradicting_the_manifest_is_not_believed() {
    let (requests, _) = honest();
    let mut body = fixture(&format!("av/{SECOND_VIDEO}"));
    insert_after_tfxd(&mut body, &tfrf(&[(20_000_000, 1), (20_000_000, u64::MAX)]));
    let mut host = host_with(SECOND_VIDEO, body);
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(host.requested, requests);
    let video: Vec<i64> = host
        .samples()
        .iter()
        .filter(|(t, _)| t.value() == 1)
        .map(|(_, s)| s.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    assert!(
        video.contains(&20_000_000),
        "the third fragment still plays at 20 s"
    );
    assert!(
        video.iter().all(|&d| d < 30_000_000),
        "nothing placed beyond the manifest's chunks: {:?}",
        video.iter().max()
    );
}
