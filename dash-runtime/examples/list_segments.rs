//! Parse an MPD file and print its Periods, Representations and the first
//! segment URLs of each, exactly as a player would address them.
//!
//! Static addressing only needs the MPD; a `SegmentBase` (on-demand)
//! Representation also needs its `sidx`, which this example reads from the
//! file next to the MPD.
//!
//! # Usage
//!
//! ```bash
//! cargo run -p dash-runtime --example list_segments
//! cargo run -p dash-runtime --example list_segments -- --mpd fixtures/dash/timeline-gpac/timeline.mpd --first 3
//! ```

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_bounded, read_file_bounded};
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::inherit::{SegmentInfo, resolve_segment_info};
use dash_runtime::address::{
    AddressError, PlanError, PlanOptions, base_index, plan_representation,
};
use dash_runtime::selection::RepRef;
use url::Url;

const DEFAULT_MPD: &str = "../fixtures/dash/manifest.mpd";
const DEFAULT_FIRST: usize = 3;

/// A whole MPD, bounded by the ceiling the MPD parser itself accepts.
const MPD_BYTES: u64 = 4 << 20;
const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(MPD_BYTES as usize)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000)
}

/// A Representation's `sidx`, as its MPD's `indexRange` names it. The MPD is
/// the real bound; this ceiling only stops a hostile or corrupt range from
/// demanding an unbounded read.
const INDEX_RANGE_LIMIT: Limit = Limit::new("DASH sidx index range", 1 << 20);

struct Args {
    mpd: PathBuf,
    first: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        mpd: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_MPD),
        first: DEFAULT_FIRST,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--mpd" => args.mpd = it.next().ok_or("--mpd needs a path")?.into(),
            "--first" => {
                args.first = it
                    .next()
                    .ok_or("--first needs a number")?
                    .parse()
                    .map_err(|e| format!("--first: {e}"))?;
            }
            other => {
                return Err(format!(
                    "unknown argument {other} (use --mpd PATH, --first N)"
                ));
            }
        }
    }
    Ok(args)
}

fn sidx_of(
    mpd: &Mpd,
    at: RepRef,
    doc: &Url,
) -> Result<(isobmff::timing::SegmentIndexBox, u64), Box<dyn std::error::Error>> {
    let (period, set, rep) = at.resolve(mpd).ok_or("no such Representation")?;
    let SegmentInfo::Base(base) = resolve_segment_info(period, set, rep)? else {
        return Err("not a SegmentBase Representation".into());
    };
    let range = base.index_range.ok_or("SegmentBase without indexRange")?;
    let cands = dash_runtime::mpd::urls::representation_candidates(
        mpd,
        period,
        set,
        rep,
        ADDRESS_BOUNDS.max_base_candidates,
    );
    let resolved = cands[0]
        .resolve(Some(doc), "")
        .map_err(|_| "unresolvable BaseURL")?;
    let resolved = match resolved {
        dash_runtime::mpd::base_url::ResolvedRef::Absolute(u) => u,
        dash_runtime::mpd::base_url::ResolvedRef::Relative(_) => {
            return Err("BaseURL is not a file".into());
        }
    };
    let file = resolved
        .to_file_path()
        .map_err(|()| "BaseURL is not a file")?;
    let last = range.last.ok_or("open-ended range")?;
    let len = last
        .checked_sub(range.first)
        .and_then(|span| span.checked_add(1))
        .ok_or("indexRange is not a forward range")?;
    let mut file = std::fs::File::open(file)?;
    file.seek(SeekFrom::Start(range.first))?;
    let bytes = read_bounded(file.by_ref().take(len), INDEX_RANGE_LIMIT)?;
    let sidx = base_index::parse_index(&bytes)?;
    Ok((sidx, base_index::anchor_after(&range)?))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let path = std::fs::canonicalize(&args.mpd)?;
    let doc = Url::from_file_path(&path).map_err(|()| "MPD path is not absolute")?;
    let mpd = Mpd::parse_with(&read_file_bounded(&path, MPD_LIMIT)?, &mpd_limits())?;
    println!(
        "{} ({}), {} period(s)",
        path.display(),
        mpd.kind,
        mpd.periods.len()
    );
    for (pi, period) in mpd.periods.iter().enumerate() {
        println!("Period {} ({})", pi, period.id.as_deref().unwrap_or("-"));
        for (si, set) in period.adaptation_sets.iter().enumerate() {
            for (ri, rep) in set.representations.iter().enumerate() {
                let at = RepRef::at(pi, si, ri);
                let mut planned = plan_representation(&mpd, at, &PlanOptions::new(ADDRESS_BOUNDS));
                let sidx;
                if let Err(PlanError::Address(AddressError::IndexRequired)) = &planned {
                    sidx = sidx_of(&mpd, at, &doc)?;
                    planned = plan_representation(
                        &mpd,
                        at,
                        &PlanOptions::new(ADDRESS_BOUNDS).with_index(&sidx.0, sidx.1),
                    );
                }
                match planned {
                    Err(e) => println!("  rep {} (set {si}): dropped: {e}", rep.id),
                    Ok(p) => {
                        let count = p
                            .plan
                            .len()
                            .map_or("open-ended".to_owned(), |n| n.to_string());
                        println!(
                            "  rep {} bandwidth {} segments {count}",
                            rep.id, rep.bandwidth
                        );
                        if let Some(init) = p.plan.init() {
                            let url = p.candidates[0]
                                .resolve(Some(&doc), &init.reference)
                                .ok()
                                .map(|r| match r {
                                    dash_runtime::mpd::base_url::ResolvedRef::Absolute(u) => {
                                        u.to_string()
                                    }
                                    dash_runtime::mpd::base_url::ResolvedRef::Relative(s) => s,
                                })
                                .unwrap_or_default();
                            println!("    init   {}", url);
                        }
                        for seg in p.plan.iter().take(args.first) {
                            let url = p.candidates[0]
                                .resolve(Some(&doc), &seg.reference)
                                .ok()
                                .map(|r| match r {
                                    dash_runtime::mpd::base_url::ResolvedRef::Absolute(u) => {
                                        u.to_string()
                                    }
                                    dash_runtime::mpd::base_url::ResolvedRef::Relative(s) => s,
                                })
                                .unwrap_or_default();
                            let range = seg
                                .byte_range
                                .map(|r| format!(" bytes {}-{}", r.first, r.last.unwrap_or(0)))
                                .unwrap_or_default();
                            println!(
                                "    #{:<6} t={:>10.3}s d={:>7.3}s {}{range}",
                                seg.number,
                                seg.start.as_micros() as f64 / 1e6,
                                seg.duration.as_secs_f64(),
                                url
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

const ADDRESS_BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);
