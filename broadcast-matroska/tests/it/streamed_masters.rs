//! The element cap bounds what a reader hands over whole, never a master the
//! reader only walks: a Segment or Cluster larger than the cap is read through.

use broadcast_matroska::Limits;
use broadcast_matroska::reader::{Mode, Reader, Source, Step};

const CAP: u64 = 64 << 10;
const CLUSTERS: usize = 16;
const BLOCKS_PER_CLUSTER: usize = 128;
const FRAME_BYTES: usize = 1024;

pub(crate) fn caps() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(CAP)
        .with_max_children(1_000_000)
        .with_max_master_bytes(CAP)
        .with_max_tracks(256)
        .with_max_lace_frames(256)
        .with_max_cues(1_000_000)
        .with_max_clusters(1_000_000)
        .with_max_block_header_bytes(1 << 10)
        .with_max_read_bytes(1 << 20)
        .with_max_resync_bytes(1 << 20)
}

fn vint8(len: u64) -> Vec<u8> {
    let mut out = vec![0x01];
    out.extend_from_slice(&len.to_be_bytes()[1..]);
    out
}

const UNKNOWN8: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

pub(crate) fn element(id: &[u8], body: &[u8], known: bool) -> Vec<u8> {
    let mut out = id.to_vec();
    if known {
        out.extend(vint8(body.len() as u64));
    } else {
        out.extend_from_slice(&UNKNOWN8);
    }
    out.extend_from_slice(body);
    out
}

pub(crate) fn leaf(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.push(0x80 | body.len() as u8);
    out.extend_from_slice(body);
    out
}

pub(crate) fn preamble() -> (Vec<u8>, Vec<u8>) {
    let ebml = element(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &leaf(&[0x42, 0x82], b"webm"),
        true,
    );
    let info = element(
        &[0x15, 0x49, 0xA9, 0x66],
        &leaf(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]),
        true,
    );
    let mut entry = leaf(&[0xD7], &[1]);
    entry.extend(leaf(&[0x73, 0xC5], &[1]));
    entry.extend(leaf(&[0x83], &[1]));
    entry.extend(leaf(&[0x86], b"V_VP9"));
    let mut video = leaf(&[0xB0], &[16]);
    video.extend(leaf(&[0xBA], &[16]));
    entry.extend(element(&[0xE0], &video, true));
    let tracks = element(
        &[0x16, 0x54, 0xAE, 0x6B],
        &element(&[0xAE], &entry, true),
        true,
    );
    let mut head = info;
    head.extend(tracks);
    (ebml, head)
}

pub(crate) fn simple_block(index: u8, relative: i16, size: usize) -> Vec<u8> {
    let mut payload = vec![0x81];
    payload.extend_from_slice(&relative.to_be_bytes());
    payload.push(0x80);
    payload.resize(4 + size, index);
    element(&[0xA3], &payload, true)
}

pub(crate) const CLUSTER_ID: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];

pub(crate) fn assemble(known_segment: bool, clusters: &[Vec<u8>]) -> Vec<u8> {
    let (ebml, mut body) = preamble();
    for cluster in clusters {
        body.extend_from_slice(cluster);
    }
    let mut out = ebml;
    out.extend(element(&[0x18, 0x53, 0x80, 0x67], &body, known_segment));
    out
}

fn file(known_segment: bool, known_cluster: bool) -> Vec<u8> {
    let clusters: Vec<Vec<u8>> = (0..CLUSTERS)
        .map(|cluster| {
            let mut body = leaf(&[0xE7], &[cluster as u8]);
            for block in 0..BLOCKS_PER_CLUSTER {
                body.extend(simple_block(block as u8, 0, FRAME_BYTES));
            }
            element(&CLUSTER_ID, &body, known_cluster)
        })
        .collect();
    assemble(known_segment, &clusters)
}

pub(crate) fn walk(bytes: &[u8], source: Source, mode: Mode) -> (usize, usize, usize) {
    let mut reader = Reader::new(source, mode, caps());
    let (mut tracks, mut blocks, mut warnings) = (0, 0, 0);
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                let end = start.saturating_add(len).min(bytes.len());
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Tracks { tracks: found, .. } => tracks = found.len(),
            Step::Block(_) => blocks += 1,
            Step::Warning(_) => warnings += 1,
            Step::Done => return (tracks, blocks, warnings),
            _ => {}
        }
    }
}

#[test]
fn a_master_larger_than_the_element_cap_is_walked_not_refused() {
    for known_segment in [true, false] {
        for known_cluster in [true, false] {
            let bytes = file(known_segment, known_cluster);
            assert!(bytes.len() as u64 > 16 * CAP);
            for mode in [Mode::Permissive, Mode::Strict] {
                for source in [
                    Source::Seekable {
                        len: bytes.len() as u64,
                    },
                    Source::ForwardOnly,
                ] {
                    let got = walk(&bytes, source, mode);
                    assert_eq!(
                        got,
                        (1, CLUSTERS * BLOCKS_PER_CLUSTER, 0),
                        "segment known {known_segment}, cluster known {known_cluster}, {mode:?}, {source:?}"
                    );
                }
            }
        }
    }
}

fn one_cluster(first_block_bytes: usize) -> Vec<u8> {
    let mut full = file(true, true);
    let marker = [0x1F, 0x43, 0xB6, 0x75];
    let at = full
        .windows(4)
        .position(|window| window == marker)
        .expect("a cluster");
    full.truncate(at);
    let mut body = leaf(&[0xE7], &[0]);
    for (index, size) in [first_block_bytes, FRAME_BYTES, FRAME_BYTES]
        .iter()
        .enumerate()
    {
        let mut payload = vec![0x81, 0x00, index as u8, 0x80];
        payload.resize(4 + size, 0xCD);
        body.extend(element(&[0xA3], &payload, true));
    }
    full.extend(element(&marker, &body, true));
    let segment = full
        .windows(4)
        .position(|window| window == [0x18, 0x53, 0x80, 0x67])
        .expect("a segment");
    let size_at = segment + 4;
    let new_len = (full.len() - size_at - 8) as u64;
    full[size_at..size_at + 8].copy_from_slice(&vint8(new_len));
    full
}

#[test]
fn a_block_over_the_element_cap_is_skipped_with_a_warning_or_refused_in_strict() {
    let bytes = one_cluster(usize::try_from(CAP).expect("cap") + 1);
    let seekable = Source::Seekable {
        len: bytes.len() as u64,
    };
    assert_eq!(walk(&bytes, seekable, Mode::Permissive), (1, 2, 1));
    assert_eq!(
        walk(&bytes, Source::ForwardOnly, Mode::Permissive),
        (1, 2, 1)
    );
    let mut reader = Reader::new(seekable, Mode::Strict, caps());
    let error = loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = (start + usize::try_from(range.len()).expect("len")).min(bytes.len());
                if let Err(error) = reader.supply(range.offset(), &bytes[start..end]) {
                    break error;
                }
            }
            Ok(Step::Done) => panic!("a block over the cap was accepted"),
            Ok(_) => {}
            Err(error) => break error,
        }
    };
    assert!(matches!(error, broadcast_matroska::Error::LimitExceeded(_)));
}

#[test]
fn ffprobe_agrees_on_the_track_and_packet_counts_of_every_shape() {
    use test_fixtures::process::{output_bounded, tool, tool_available};

    if !tool_available("ffprobe", "-version") {
        eprintln!("SKIPPED: ffprobe is not available");
        return;
    }
    let dir = test_fixtures::process::scratch_dir("matroska-streamed-masters");
    for known_segment in [true, false] {
        for known_cluster in [true, false] {
            let bytes = file(known_segment, known_cluster);
            let path = dir.join(format!("shape-{known_segment}-{known_cluster}.mkv"));
            std::fs::write(&path, &bytes).expect("write");
            let mut command = std::process::Command::new(tool("ffprobe"));
            command
                .args(["-v", "error", "-count_packets", "-show_entries"])
                .arg("stream=index,nb_read_packets")
                .args(["-of", "csv=p=0"])
                .arg(&path);
            let output = output_bounded(&mut command, std::time::Duration::from_secs(60))
                .expect("ffprobe runs");
            let text = String::from_utf8_lossy(&output.stdout);
            let lines: Vec<&str> = text.lines().collect();
            let packets = (CLUSTERS * BLOCKS_PER_CLUSTER).to_string();
            assert_eq!(
                lines.len(),
                1,
                "ffprobe reads one track ({known_segment}, {known_cluster}): {text}"
            );
            assert!(
                lines[0].ends_with(&format!(",{packets}"))
                    || lines[0].starts_with(&format!("{packets},")),
                "ffprobe packet count ({known_segment}, {known_cluster}): {text}"
            );
        }
    }
}
