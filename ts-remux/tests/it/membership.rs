//! Inputs joining, leaving and restarting, a caller-supplied NIT, and configuration refusals.

use broadcast_core::Parse;
use broadcast_core::Serialize;
use broadcast_core::stage::{Instant, Stage};
use dvb_si::tables::SectionVersion;
use dvb_si::tables::nit::{NitKind, NitSection};
use mpeg_ts::pid::Pid;
use test_fixtures as fx;
use ts_remux::{
    Bitrate, ConfigError, Event, Fed, InputConfig, InputId, Overflow, PidAllocator, Remux,
    Selection,
};

use crate::support::*;

const CBR: u64 = 38_000_000;
const NIT_PID: u16 = 0x10;

fn nit_section() -> Vec<u8> {
    NitSection::new(
        NitKind::Actual,
        0x3001,
        SectionVersion::new(1, true, 0, 0),
        dvb_si::descriptors::any::DescriptorLoop::new(&[]),
        Vec::new(),
    )
    .try_to_bytes()
    .expect("nit")
}

fn sections_on(bytes: &[u8], pid: u16) -> Vec<Vec<u8>> {
    use dvb_si::demux::{SiDemux, SiDemuxConfig};
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(nz(1024))
            .with_emit_repeats(true),
    );
    let mut out = Vec::new();
    for pkt in packets(bytes) {
        for ev in demux.feed(pkt) {
            if ev.pid().value() == pid {
                out.push(ev.bytes().to_vec());
            }
        }
    }
    out
}

#[test]
fn a_supplied_nit_is_repeated_and_the_pat_names_its_pid() {
    let nit = nit_section();
    let mut cfg = config(CBR);
    cfg.nit = vec![nit.clone()];
    let run = run_free(
        cfg,
        vec![(
            InputId::new(0),
            input(Selection::All),
            fx::read("ts/gulli-opengop.ts"),
        )],
    );
    let si = read_si(&run.bytes);
    assert!(
        si.pat.contains(&(0, NIT_PID)),
        "network_PID entry: {:?}",
        si.pat
    );
    let seen = sections_on(&run.bytes, NIT_PID);
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|s| *s == nit));
    assert!(NitSection::parse(&nit).is_ok());
}

#[test]
fn an_input_removed_mid_stream_takes_its_programme_and_a_new_pat_version_with_it() {
    let a = fx::read("ts/gulli-opengop.ts");
    let b = fx::read("ts/h264-aac-40s.ts");
    let mut r = Remux::new(config(CBR)).expect("remux");
    r.add_input(InputId::new(0), input(Selection::All))
        .expect("input");
    r.add_input(InputId::new(1), input(Selection::All))
        .expect("input");
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    let mut pos = [0usize; 2];
    let data = [&a, &b];
    let mut removed = false;
    loop {
        let want: Vec<InputId> = r.starving().collect();
        if want.is_empty() {
            drain(&mut r, &mut run);
            if r.starving().next().is_none() {
                break;
            }
            continue;
        }
        for id in want {
            let i = usize::from(id.get());
            if removed && i == 1 {
                continue;
            }
            if pos[i] >= data[i].len() {
                r.finish_input(id);
                continue;
            }
            let end = (pos[i] + 188 * 16).min(data[i].len());
            r.feed(
                Fed {
                    input: id,
                    bytes: &data[i][pos[i]..end],
                },
                Instant::ZERO,
            )
            .expect("feed");
            pos[i] = end;
        }
        drain(&mut r, &mut run);
        if !removed && pos[1] > 188 * 2000 {
            r.remove_input(InputId::new(1));
            removed = true;
        }
    }
    r.finish().expect("finish");
    drain(&mut r, &mut run);
    assert!(removed);
    assert!(run.events.iter().any(|e| match e {
        Event::ProgrammeRemoved { input, .. } => *input == InputId::new(1),
        _ => false,
    }));
    let pat_versions: Vec<u8> = run
        .events
        .iter()
        .filter_map(|e| match e {
            Event::TableVersion {
                table: ts_remux::TableKind::Pat,
                version,
            } => Some(*version),
            _ => None,
        })
        .collect();
    assert!(pat_versions.len() >= 3, "{pat_versions:?}");
    assert!(pat_versions.windows(2).all(|w| w[1] == (w[0] + 1) % 32));
    let all_pats = sections_on(&run.bytes, 0);
    let last_pat = all_pats.last().cloned().expect("a PAT");
    let parsed = dvb_si::tables::pat::PatSection::parse(&last_pat).expect("pat");
    assert_eq!(parsed.entries.len(), 1, "only the remaining programme");
}

#[test]
fn a_restarted_input_keeps_its_continuity_counters_contiguous_across_the_seam() {
    let bytes = fx::read("ts/gulli-opengop.ts");
    let mut r = Remux::new(config(CBR)).expect("remux");
    r.add_input(InputId::new(0), input(Selection::All))
        .expect("input");
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    for pass in 0..2 {
        let mut pos = 0;
        while pos < bytes.len() {
            let want: Vec<InputId> = r.starving().collect();
            if !want.is_empty() {
                let end = (pos + 188 * 16).min(bytes.len());
                r.feed(
                    Fed {
                        input: InputId::new(0),
                        bytes: &bytes[pos..end],
                    },
                    Instant::ZERO,
                )
                .expect("feed");
                pos = end;
            }
            drain(&mut r, &mut run);
        }
        if pass == 0 {
            r.restart_input(InputId::new(0));
        }
    }
    r.finish_input(InputId::new(0));
    r.finish().expect("finish");
    drain(&mut r, &mut run);
    assert!(
        run.events
            .iter()
            .filter(|e| matches!(e, Event::Anchored { .. }))
            .count()
            >= 2
    );
    let counts = conformance(&run.bytes, CBR);
    assert_eq!(
        counts.get("Continuity_count_error").copied().unwrap_or(0),
        0,
        "the seam is renumbered contiguous: {counts:?}"
    );
    assert!(
        pcrs(&run.bytes).iter().any(|p| p.3),
        "the new time base is flagged"
    );
}

#[test]
fn configuration_mistakes_are_typed_errors() {
    let r = |c| Remux::new(c).map(|_| ()).expect_err("refused");
    let mut cfg = config(CBR);
    cfg.limits.pre_resolve_packets = cfg.limits.max_queued_packets_per_input.get() + 1;
    assert!(matches!(r(cfg), ConfigError::PreResolve(_)));
    let mut cfg = config(CBR);
    cfg.limits.max_programmes = nz(10_000);
    assert!(
        Remux::new(cfg).is_ok(),
        "a large programme budget is allowed: PAT/CAT split into sections"
    );
    let mut cfg = config(CBR);
    cfg.nit = vec![vec![0u8; 3]];
    assert!(matches!(r(cfg), ConfigError::NitSection { index: 0, .. }));

    assert!(Bitrate::bps(0).is_none());
    assert!(Bitrate::bps(Bitrate::MAX_BPS + 1).is_none());
    assert!(PidAllocator::new(Pid::from_const(0x0010), Pid::from_const(0x0100)).is_err());
    assert!(PidAllocator::new(Pid::from_const(0x0200), Pid::from_const(0x0100)).is_err());
    assert!(PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x1FFF)).is_err());

    let mut remux = Remux::new(config(CBR)).expect("remux");
    remux
        .add_input(InputId::new(0), input(Selection::All))
        .expect("input");
    assert_eq!(
        remux.add_input(InputId::new(0), input(Selection::All)),
        Err(ConfigError::DuplicateInput(InputId::new(0)))
    );
    let mut clash = InputConfig::new(Selection::All, Overflow::Backpressure);
    clash.pid_overrides = vec![
        (Pid::from_const(0x0100), Pid::from_const(0x0300)),
        (Pid::from_const(0x0101), Pid::from_const(0x0300)),
    ];
    assert_eq!(
        remux.add_input(InputId::new(1), clash),
        Err(ConfigError::PidOverrideConflict(Pid::from_const(0x0300)))
    );
    let mut reserved = InputConfig::new(Selection::All, Overflow::Backpressure);
    reserved.pid_overrides = vec![(Pid::from_const(0x0100), Pid::from_const(0x0011))];
    assert!(matches!(
        remux.add_input(InputId::new(2), reserved),
        Err(ConfigError::PidOverrideConflict(_))
    ));
    let mut progs = InputConfig::new(Selection::All, Overflow::Backpressure);
    progs.programme_overrides = vec![(1, 5), (2, 5)];
    assert_eq!(
        remux.add_input(InputId::new(3), progs),
        Err(ConfigError::ProgrammeOverrideConflict(5))
    );
    assert_eq!(
        remux.set_time_source(Some(InputId::new(9))),
        Err(ConfigError::TimeSource(InputId::new(9)))
    );
}
