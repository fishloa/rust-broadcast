//! Every committed MP4-family fixture reads to the same typed results it did
//! before this lane: the same files read, the same tracks and sample ranges,
//! the same items and properties.
//!
//! The pinned totals and digest come from `origin/main`; a change here is a
//! change in what a real file reads to, not a change in how it is written.

use std::path::{Path, PathBuf};

use isobmff::Error;
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};
use isobmff::reader::{Mode, Reader, ReaderConfig, Source, Step};
use test_fixtures as fixtures;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// A stable hash of the typed results, independent of `std` hashing.
struct Hash(u64);

impl Hash {
    fn new() -> Self {
        Self(FNV_OFFSET)
    }
    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }
    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_be_bytes());
    }
    fn text(&mut self, value: &str) {
        self.u64(u64::try_from(value.len()).unwrap_or(u64::MAX));
        self.bytes(value.as_bytes());
    }
}

fn movie(bytes: &[u8]) -> Result<(usize, usize, u64), Error> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_source(Source::Seekable)
        .with_mode(Mode::Permissive);
    let mut reader = Reader::new(config);
    let mut hash = Hash::new();
    let mut tracks = 0usize;
    let mut samples = 0usize;
    loop {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader.supply(range.offset(), &bytes[start..start + len])?;
            }
            Step::Tracks(list) => {
                tracks = list.len();
                for info in list {
                    hash.u64(u64::from(info.track_id.value()));
                    hash.bytes(&info.handler);
                    hash.u64(u64::from(info.timescale.get()));
                    hash.u64(info.duration);
                    hash.u64(u64::try_from(info.entries.len()).unwrap_or(u64::MAX));
                    for entry in &info.entries {
                        hash.bytes(&entry.fourcc);
                        hash.u64(u64::try_from(entry.body.len()).unwrap_or(u64::MAX));
                        hash.bytes(&entry.body);
                    }
                }
            }
            Step::Sample(sample) => {
                samples += 1;
                hash.u64(u64::from(sample.track.value()));
                hash.u64(u64::from(sample.index));
                hash.u64(sample.decode_time);
                hash.u64(sample.duration.into());
                hash.u64(sample.offset);
                hash.u64(u64::from(sample.size));
                hash.u64(u64::from(sample.description_index));
            }
            Step::Done => break,
            _ => {}
        }
    }
    Ok((tracks, samples, hash.0))
}

fn item(bytes: &[u8]) -> Result<(usize, usize, u64), Error> {
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    let mut model = None;
    loop {
        match reader.step()? {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader.supply(range.offset(), &bytes[start..start + len])?;
            }
            ItemStep::Loaded(image) => model = Some(image.clone()),
            ItemStep::Done => break,
            _ => {}
        }
    }
    let image = model.ok_or(Error::InvalidInput("no item model"))?;
    let mut hash = Hash::new();
    let mut properties = 0usize;
    for item in image.items() {
        hash.u64(u64::from(item.id().get()));
        hash.bytes(&item.item_type().fourcc());
        hash.bytes(item.item_name());
        hash.u64(u64::try_from(item.data_ranges().len()).unwrap_or(u64::MAX));
        for range in item.data_ranges() {
            hash.u64(range.offset());
            hash.u64(range.len());
        }
        properties += item.properties().len();
        for property in item.properties() {
            hash.bytes(&property.property().fourcc());
            hash.u64(u64::from(property.essential()));
        }
        for reference in item.references_out() {
            hash.text(reference.reference_type().name());
            hash.u64(u64::from(reference.to().get()));
        }
    }
    Ok((image.items().len(), properties, hash.0))
}

fn media_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            media_files(&path, out);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("mp4" | "m4s" | "m4a" | "mov" | "heic" | "avif")
        ) {
            out.push(path);
        }
    }
}

/// Every committed media file with its name relative to its fixture tier
/// (`public/…` or `private/…`), sorted by that name, so the digest is the same
/// wherever the two tiers are checked out.
fn committed_media() -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut tier = |root: &Path, prefix: &str| {
        let mut found = Vec::new();
        media_files(root, &mut found);
        for path in found {
            if let Ok(relative) = path.strip_prefix(root) {
                let name = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.push((format!("{prefix}/{name}"), path));
            }
        }
    };
    tier(&fixtures::root(), "public");
    if let Some(private) = fixtures::private("") {
        tier(&private, "private");
    }
    files.sort();
    files
}

/// Files, movie reads, item reads, track and sample totals, item and property
/// totals, and one digest over every typed result.
#[derive(Debug, Default, PartialEq, Eq)]
struct Totals {
    files: usize,
    movie_reads: usize,
    item_reads: usize,
    tracks: usize,
    samples: usize,
    items: usize,
    properties: usize,
    digest: u64,
}

fn totals() -> Totals {
    let mut total = Totals {
        digest: FNV_OFFSET,
        ..Totals::default()
    };
    let mut hash = Hash::new();
    for (name, path) in committed_media() {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        total.files += 1;
        hash.text(&name);
        match movie(&bytes) {
            Ok((tracks, samples, digest)) => {
                total.movie_reads += 1;
                total.tracks += tracks;
                total.samples += samples;
                hash.u64(1);
                hash.u64(digest);
            }
            Err(_) => hash.u64(0),
        }
        match item(&bytes) {
            Ok((items, properties, digest)) => {
                total.item_reads += 1;
                total.items += items;
                total.properties += properties;
                hash.u64(1);
                hash.u64(digest);
            }
            Err(_) => hash.u64(0),
        }
    }
    total.digest = hash.0;
    total
}

/// The totals `origin/main` reads from the committed fixtures.
///
/// `origin/main`'s own tree reads these 282 files to exactly these results,
/// whichever directory the private tier is checked out in.
/// The eleven `.mov` fixtures `#4204` added (`quicktime/qt-h263.mov`,
/// `qt-mjpeg.mov`, `qt-pcm-s16le.mov`, `qt-pcm-s24le.mov`, the six
/// `qt-prores-ap*.mov` and `qt-svq1.mov`) are the whole difference from the
/// 271-file totals this lane pinned before that merge: each file's own typed
/// results were compared one by one against `origin/main` and every one of
/// the 271 older files is unchanged. (`mp4/3gpp/h263.3gp` is not in the
/// walked extensions.) The four files added since, `mp4/gpac-iod-mpeg4-aac.mp4`
/// and the three `mp4/alac/` files, are the whole difference from the
/// 282-file totals: every older file's own digest was compared one by one.
/// The seven files under `mp4/mpeg4/` and `mp4/cmaf/` (an MPEG-4 Visual file,
/// its fragmented form, a two-track MP4Box file, an ffmpeg ALAC M4A, an
/// embedded `mov_text` subtitle file, and the two GPAC DASH segments) are the
/// whole difference from the 286-file totals. From the 293-file totals: the
/// seven GPAC CMAF headers and segments under `mp4/cmaf-brands/` (three init
/// segments, four media segments), the HEVC tile file `mp4/nalu/hevc-tiles.mp4`,
/// the two OMA DRM PDCF files under `mp4/oma/` (one GPAC, one Bento4), the DECE
/// file `mp4/dece/ffmpeg-dece-boxes.mp4` and the seven GPAC `uncvg` files under
/// `mp4/uncv/` (one `uncv` track, six `unci` items) are the whole difference.
/// From the 311-file totals: the two `tx3g` files under `mp4/timed-text/`
/// (four and two samples), `mp4/dims/gpac-dims.mp4` (two samples) and the
/// three 3GPP2 speech files under `mp4/3gpp2/` (50 samples each) are the
/// whole difference: six files, six tracks, 158 samples.
/// The six #4258 protection and streaming files (`mp4/piff/` Bento4 CTR and CBC and
/// GPAC, `mp4/smooth/`, `mp4/adobe/`, `mp4/isma/`; nine tracks, 566 samples)
/// add to that. The eleven #4258 QuickTime fixtures (`mp4/quicktime/raw-*`, `qt-mpeg2-*`,
/// `qt-aac51-*`, `hevc-vexu-*`, `mp4box-chpl.mp4`) add 11 files, 14 tracks and
/// 9645 samples.
/// The eight #4258 codec files under `mp4/codecs-4258/` (`st3d` and `sv3d` twice,
/// `vp08`, `FFV1`, `iamf`, `mlpa`, `ipcm`, `fpcm`) add 8 files, 8 tracks and
/// 2053 samples.
/// The #4258 `chan` descriptions file (`mp4/quicktime/qt-pcm-chan-descriptions.mov`)
/// adds 1 file, 1 track and 400 samples.
/// The 44 NAL-unit video files under `mp4/nal-video/` (AVC, HEVC and VVC from
/// GPAC, FFmpeg and Bento4) add 44 files, 44 tracks and 176 samples.
/// The tool-written CMAF and fragmented MP4 under `mp4/cmaf-tools/` (GPAC, FFmpeg and
/// Bento4; 40 files) add 40 files, 25 tracks and 774 samples.
/// The 58 files under `mp4/cenc-interop/` (five clear clips and 53 clips protected
/// by Bento4, GPAC and FFmpeg; one track each) add 58 files, 58 tracks and 1743 samples.
/// The 39 slice-header clips under `mp4/avc-slice-headers/` (seven clear AVC clips
/// and 14 `cbcs` files) and `mp4/hevc-slice-headers/` (six clear HEVC clips and 12
/// `cbcs` files; one track each, 24 samples each) add 39 files, 39 tracks and 936
/// samples.
/// The iPhone spatial photo `heif/iphone-spatial-photo.heic` adds 1 file,
/// 123 items and 356 properties; the iPhone spatial video
/// `mp4/quicktime/iphone-spatial-video.mov` adds 1 file, 5 tracks and 201 samples.
/// The private fixtures added for the DASH segment-sequence, URL-parameter
/// and list-MPD tests (47 init and media segments) and the AV1 CENC clips
/// (4 files) add 51 files, 11 tracks and 328 samples; no existing file's
/// result changed (isobmff itself is untouched by that change). The DASH-IF
/// ingest Interface 2 captures (ffmpeg DASH and HLS PUT sessions) add 16
/// files and 4 tracks; their media segments carry no samples in `moov`.
/// The Enhanced RTMP two-audio source (H.264 + AAC + AC-3, ffmpeg 8.1.2) adds
/// 1 file, 3 tracks and 311 samples. The four-tile AV1 clip and its two GPAC
/// encryptions add 3 files, 3 tracks and 75 samples; the pinned private AV1
/// CENC svc-L1T2 set adds three more clips of 8 samples each. The GPAC AC-4
/// MP4 (`fixtures/ts/ac4/gpac-ac4.mp4`, #5061) adds 1 file, 1 track and 88
/// samples. The `mapillary_tools` CAMM file (`fixtures/camm/camm-mapillary.mp4`)
/// adds 1 file, 2 tracks and 12 samples (5 video, 7 CAMM). The one-frame clip
/// (`fixtures/mp4/one-frame.mp4`, #5191) adds 1 file, 1 track and 1 sample; no
/// existing file's result changed. The SVT-AV1 HDR10 clip
/// (`fixtures/video/av1-hdr10/svtav1-hdr10-64x64.mp4`, #5283) adds 1 file,
/// 1 track and 5 samples. The 19 `mp4/quicktime/tmcd-*.mov` start-timecode
/// clips (#5356; two video samples and one timecode sample each) add 19
/// files, 38 tracks and 57 samples; no existing file's result changed.
const EXPECTED: Totals = Totals {
    files: 630,
    movie_reads: 630,
    item_reads: 27,
    tracks: 527,
    samples: 276_970,
    items: 179,
    properties: 573,
    digest: 12_837_363_137_226_560_853,
};

#[test]
fn every_committed_fixture_reads_to_the_same_typed_results() {
    if fixtures::private_root().is_none() {
        eprintln!(
            "fixture_read_equality: SKIPPED - the pinned totals cover both tiers and the \
             private checkout is not available"
        );
        return;
    }
    let total = totals();
    assert_eq!(
        total, EXPECTED,
        "a committed fixture now reads to different typed results"
    );
}
