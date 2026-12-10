pub mod live_fuzz_driver;

use std::collections::HashMap;
use std::path::PathBuf;

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::{PlanOptions, PlannedRepresentation, plan_representation};
use dash_runtime::selection::RepRef;
use url::Url;

pub struct Loaded {
    pub mpd: Mpd,
    pub url: Url,
}

pub fn load(rel: &str) -> Loaded {
    let path = test_fixtures::path(rel);
    load_path(rel, path)
}

/// Load from any fixture tier (public or private).
pub fn load_any(rel: &str) -> Option<Loaded> {
    test_fixtures::require(rel, "dash segment sequences").map(|path| load_path(rel, path))
}

fn load_path(rel: &str, path: PathBuf) -> Loaded {
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mpd = Mpd::parse_with(&bytes, &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("{rel}: {e}"));
    let path = std::fs::canonicalize(&path).unwrap();
    let url = Url::from_file_path(&path).unwrap();
    Loaded { mpd, url }
}

impl Loaded {
    pub fn reps(&self) -> Vec<RepRef> {
        let mut out = Vec::new();
        for (pi, p) in self.mpd.periods.iter().enumerate() {
            for (si, s) in p.adaptation_sets.iter().enumerate() {
                for ri in 0..s.representations.len() {
                    out.push(RepRef::at(pi, si, ri));
                }
            }
        }
        out
    }

    pub fn plan(&self, at: RepRef) -> PlannedRepresentation {
        plan_representation(&self.mpd, at, &PlanOptions::new(ADDRESS_BOUNDS))
            .unwrap_or_else(|e| panic!("{at:?}: {e}"))
    }

    pub fn file_of(&self, planned: &PlannedRepresentation, reference: &str) -> PathBuf {
        let resolved = planned.candidates[0]
            .resolve(Some(&self.url), reference)
            .unwrap_or_else(|_| panic!("cannot resolve {reference:?}"));
        let text = match resolved {
            dash_runtime::mpd::base_url::ResolvedRef::Absolute(u) => u.to_string(),
            dash_runtime::mpd::base_url::ResolvedRef::Relative(s) => s,
        };
        Url::parse(&text)
            .unwrap()
            .to_file_path()
            .unwrap_or_else(|()| panic!("not a file URL: {text}"))
    }
}

impl Loaded {
    /// The bytes of the single file a SegmentBase Representation lives in.
    pub fn base_file_bytes(&self, at: RepRef) -> Vec<u8> {
        let (period, set, rep) = at.resolve(&self.mpd).unwrap();
        let cands = dash_runtime::mpd::urls::representation_candidates(
            &self.mpd,
            period,
            set,
            rep,
            ADDRESS_BOUNDS.max_base_candidates,
        );
        let resolved = cands[0].resolve(Some(&self.url), "").unwrap();
        let resolved = match resolved {
            dash_runtime::mpd::base_url::ResolvedRef::Absolute(u) => u,
            dash_runtime::mpd::base_url::ResolvedRef::Relative(_) => {
                panic!("not a file URL");
            }
        };
        let path = resolved.to_file_path().unwrap();
        std::fs::read(path).unwrap()
    }
}

/// `file name -> first tfdt` lines of the MP4Box block of `<dir>/oracle.txt`.
pub fn oracle_tfdt(dir: &str) -> HashMap<String, Vec<u64>> {
    let text = test_fixtures::read_to_string(&format!("{dir}/oracle.txt"));
    let mut out = HashMap::new();
    let mut in_block = false;
    for line in text.lines() {
        if line.starts_with("## MP4Box -diso") {
            in_block = true;
            continue;
        }
        if line.starts_with("## ") {
            in_block = false;
        }
        if !in_block {
            continue;
        }
        let Some((name, rest)) = line.trim().split_once(": ") else {
            continue;
        };
        let Some(tf) = rest.split("tfdt=").nth(1) else {
            continue;
        };
        let list = tf.split_whitespace().next().unwrap_or_default();
        let vals: Vec<u64> = list
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        out.insert(name.to_owned(), vals);
    }
    out
}

/// `file name -> sidx earliest_presentation_time` of the MP4Box block.
pub fn oracle_epct(dir: &str) -> HashMap<String, u64> {
    let text = test_fixtures::read_to_string(&format!("{dir}/oracle.txt"));
    let mut out = HashMap::new();
    for line in text.lines() {
        let Some((name, rest)) = line.trim().split_once(": ") else {
            continue;
        };
        if let Some(v) = rest.split("earliest_presentation_time=").nth(1) {
            let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse() {
                out.insert(name.to_owned(), n);
            }
        }
    }
    out
}

/// xorshift64*: deterministic, dependency-free randomness for property tests.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
}
pub mod checks;
pub mod scan;
pub mod scenario;
pub use test_harness::dash::capture;
pub use test_harness::dash::loopback;
pub use test_harness::dash::synth;
pub use test_harness::dash::world;

/// `segment` with its `moof` body overwritten: the top-level box framing (and
/// so `container_probe`'s media-fragment check) survives, the fragment does
/// not.
pub fn damage_moof(segment: &[u8]) -> Vec<u8> {
    let body = isobmff::BoxIter::new(segment)
        .filter_map(|step| step.ok())
        .find(|item| item.header.box_type.is(&isobmff::segments::MOOF))
        .map(|item| item.end - item.body.len()..item.end)
        .expect("the fixture segment carries a moof");
    let mut damaged = segment.to_vec();
    for byte in &mut damaged[body] {
        *byte = u8::MAX;
    }
    damaged
}

#[cfg(feature = "server")]
pub fn ingest_config() -> dash_runtime::ingest::DashifIngestConfig {
    dash_runtime::ingest::DashifIngestConfig::new(
        dash_runtime::ingest::DashifIngestLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_object_bytes(64 << 20)
            .with_max_buffered_object_bytes(8 << 20)
            .with_buffered_budget_bytes(64 << 20)
            .with_max_buffered_samples(64)
            .with_max_read_bytes(65_536),
        test_harness::isobmff_limits(),
        test_harness::limits::dash(),
    )
}

const ADDRESS_BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

/// The `baseMediaDecodeTime` of a CMAF segment's first track fragment.
pub fn tfdt(segment: &[u8]) -> u64 {
    let child = |body: &[u8], kind: &[u8; 4]| {
        isobmff::BoxIter::new(body)
            .filter_map(Result::ok)
            .find(|b| b.header.box_type.is(kind))
            .map(|b| b.body.to_vec())
            .unwrap()
    };
    let moof = child(segment, &isobmff::segments::MOOF);
    let traf = child(&moof, &isobmff::movie_fragment::TRAF);
    let body = child(&traf, &isobmff::movie_fragment::TFDT);
    isobmff::movie_fragment::TrackFragmentBaseMediaDecodeTimeBox::parse_body(&body)
        .unwrap()
        .base_media_decode_time()
}
