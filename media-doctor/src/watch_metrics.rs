//! Prometheus exposition for [`WatchState`] through the `metrics` facade and
//! `metrics-exporter-prometheus` (de-hand-roll W1-P, SP2.3) — replaces the
//! hand-written `render_prometheus` text builder.
//!
//! Every publish builds a **fresh** recorder: the `metrics` registry cannot
//! unregister a series, and `watch` must stop exposing a PID's gauge once the
//! PID is released, exactly as the old snapshot renderer did. Counters carry
//! the accumulated total (`absolute`), not a delta. Findings are exposed only
//! as bounded per-rule counters; their detail stays in `WatchState::report()`.

use metrics::{counter, describe_counter, describe_gauge, gauge, with_local_recorder};
use metrics_exporter_prometheus::PrometheusBuilder;

use crate::WatchState;

const PACKETS_TOTAL: &str = "media_doctor_packets_total";
const DATAGRAMS_TOTAL: &str = "media_doctor_datagrams_total";
const RESYNC_EVENTS_TOTAL: &str = "media_doctor_resync_events_total";
const DROPPED_BYTES_TOTAL: &str = "media_doctor_dropped_bytes_total";
const IN_SYNC: &str = "media_doctor_conformance_in_sync";
const CONFORMANCE_EVENTS_TOTAL: &str = "media_doctor_conformance_events_total";
const SCTE35_EVENTS_TOTAL: &str = "media_doctor_scte35_events_total";
const SCTE35_OPEN_EVENTS: &str = "media_doctor_scte35_open_events";
const SCTE35_CUES_TOTAL: &str = "media_doctor_scte35_cues_total";
const PTS_DTS_ANOMALIES_TOTAL: &str = "media_doctor_pts_dts_anomalies_total";
const PES_DAMAGE_TOTAL: &str = "media_doctor_pes_damage_total";
const PES_DAMAGED: &str = "media_doctor_pes_damaged";
const CODEC_SIGNALLING_MISMATCH: &str = "media_doctor_codec_signalling_mismatch";
const PTS_DTS_ANOMALY: &str = "media_doctor_pts_dts_anomaly";
const LAST_PACKET_CLOCK_SECONDS: &str = "media_doctor_last_packet_clock_seconds";
const HLS_RELOAD_TOTAL: &str = "media_doctor_hls_reload_total";
const HLS_RELOAD_RULE_FINDINGS_TOTAL: &str = "media_doctor_hls_reload_findings_total";

/// Render `state` as Prometheus text exposition format (a `GET /metrics` body).
#[must_use]
pub fn render(state: &WatchState) -> String {
    let recorder = PrometheusBuilder::new().build_recorder();
    with_local_recorder(&recorder, || publish(state));
    recorder.handle().render()
}

/// Write `state`'s snapshot and cross-reload findings into the current
/// `metrics` recorder.
pub fn publish(state: &WatchState) {
    let s = state.snapshot();
    describe_counter!(
        PACKETS_TOTAL,
        "Total well-formed 188-byte TS packets processed (ISO/IEC 13818-1 section 2.4.3.2)."
    );
    describe_counter!(
        DATAGRAMS_TOTAL,
        "Total ingest datagrams fed (e.g. UDP payloads)."
    );
    describe_counter!(
        RESYNC_EVENTS_TOTAL,
        "Times TS byte-stream sync was lost and reacquired (mpeg_ts::resync::TsResync)."
    );
    describe_counter!(
        DROPPED_BYTES_TOTAL,
        "Bytes dropped before/while reacquiring TS packet sync."
    );
    describe_gauge!(
        IN_SYNC,
        "Whether the ETSI TR 101 290 monitor currently considers the stream in sync (1) or not (0)."
    );
    describe_counter!(
        CONFORMANCE_EVENTS_TOTAL,
        "ETSI TR 101 290 indicator events observed, by indicator and priority tier."
    );
    describe_counter!(
        SCTE35_EVENTS_TOTAL,
        "Total SCTE-35 splice_insert events observed (ANSI/SCTE 35 section 9.7.3.1), excluding cancelled events."
    );
    describe_gauge!(
        SCTE35_OPEN_EVENTS,
        "Currently-unmatched (\"out\" with no \"in\" yet, and no auto-return) SCTE-35 splice_insert events."
    );
    describe_counter!(
        SCTE35_CUES_TOTAL,
        "SCTE-35 splice_insert cues observed, by where the target time lands relative to the program's reference decode timestamp (ANSI/SCTE 35 section 9.7.3.1)."
    );
    describe_counter!(
        PES_DAMAGE_TOTAL,
        "PES-assembly losses reported by mpeg-pes PesAssembler (a continuity gap, a short bounded unit, trailing bytes or the unit cap)."
    );
    describe_gauge!(
        PES_DAMAGED,
        "1 when mpeg-pes PesAssembler dropped bytes on the PID."
    );
    describe_counter!(
        PTS_DTS_ANOMALIES_TOTAL,
        "Non-monotonic decode-timestamp (DTS, else PTS) events observed on tracked PES PIDs."
    );
    describe_gauge!(
        CODEC_SIGNALLING_MISMATCH,
        "Whether a PMT-declared codec PID has ever shown bitstream framing disagreeing with the declared stream_type (1) or not (0); only emitted once at least one access unit has been observed on that PID (ISO/IEC 13818-1 Table 2-34)."
    );
    describe_gauge!(
        PTS_DTS_ANOMALY,
        "Whether a tracked PES PID has ever shown a non-monotonic decode timestamp (1) or not (0); only emitted once a decode timestamp has been observed on that PID."
    );
    describe_gauge!(
        LAST_PACKET_CLOCK_SECONDS,
        "Elapsed ingest wall-clock time (seconds) of the most recently processed TS packet."
    );
    describe_counter!(
        HLS_RELOAD_TOTAL,
        "Successive HLS Media Playlist reloads observed by the watch state (RFC 8216bis section 6.2.1)."
    );
    describe_counter!(
        HLS_RELOAD_RULE_FINDINGS_TOTAL,
        "Cross-reload HLS findings observed by the watch state, by rule id (RFC 8216bis sections 6.2.1 and 6.2.2)."
    );

    counter!(PACKETS_TOTAL).absolute(s.packets);
    counter!(DATAGRAMS_TOTAL).absolute(s.datagrams);
    counter!(RESYNC_EVENTS_TOTAL).absolute(s.resync_events);
    counter!(DROPPED_BYTES_TOTAL).absolute(s.dropped_bytes);
    gauge!(IN_SYNC).set(f64::from(u8::from(s.in_sync)));
    for c in &s.conformance {
        counter!(CONFORMANCE_EVENTS_TOTAL, "indicator" => c.indicator, "priority" => c.priority)
            .absolute(c.count);
    }
    counter!(SCTE35_EVENTS_TOTAL).absolute(s.scte35_events);
    counter!(SCTE35_CUES_TOTAL, "timing" => "in_future").absolute(s.scte35_in_future);
    counter!(SCTE35_CUES_TOTAL, "timing" => "in_past").absolute(s.scte35_in_past);
    counter!(SCTE35_CUES_TOTAL, "timing" => "immediate").absolute(s.scte35_immediate);
    gauge!(SCTE35_OPEN_EVENTS).set(f64::from(u32::try_from(s.scte35_open).unwrap_or(u32::MAX)));
    counter!(PTS_DTS_ANOMALIES_TOTAL).absolute(s.pts_dts_anomalies);
    counter!(PES_DAMAGE_TOTAL).absolute(s.pes_damage);
    for f in &s.pes_damaged {
        gauge!(PES_DAMAGED, "pid" => alloc::format!("0x{:04X}", f.pid))
            .set(f64::from(u8::from(f.set)));
    }
    for f in &s.codec_signalling {
        gauge!(CODEC_SIGNALLING_MISMATCH, "pid" => alloc::format!("0x{:04X}", f.pid))
            .set(f64::from(u8::from(f.set)));
    }
    for f in &s.pts_dts_anomaly {
        gauge!(PTS_DTS_ANOMALY, "pid" => alloc::format!("0x{:04X}", f.pid))
            .set(f64::from(u8::from(f.set)));
    }
    gauge!(LAST_PACKET_CLOCK_SECONDS).set(s.last_packet_clock_seconds);
    counter!(HLS_RELOAD_TOTAL).absolute(s.hls_reload_reloads);
    for (rule_id, count) in &s.hls_reload_rule_findings {
        counter!(HLS_RELOAD_RULE_FINDINGS_TOTAL, "rule_id" => rule_id.clone()).absolute(*count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::tests::{drop_header_only_families, parse_exposition};
    use core::time::Duration;

    fn assert_matches_main_golden(fixture: &str, golden_name: &str) {
        let bytes = std::fs::read(test_fixtures::path(&format!("ts/{}", fixture))).unwrap();
        let mut state = WatchState::new(crate::watch::tests::test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        for datagram in bytes.chunks(mpeg_ts::TS_BYTES_PER_DATAGRAM) {
            state.feed_datagram(datagram, clock);
            clock += Duration::from_millis(1);
        }
        let golden = std::fs::read_to_string(test_fixtures::path(golden_name)).unwrap();
        let (mut golden_meta, golden_series) = parse_exposition(&golden);
        drop_header_only_families(&mut golden_meta, &golden_series);
        let (mut new_meta, new_series) = parse_exposition(&render(&state));
        drop_header_only_families(&mut new_meta, &new_series);
        const ADDED_SINCE_GOLDEN: &[&str] = &[
            SCTE35_CUES_TOTAL,
            HLS_RELOAD_TOTAL,
            HLS_RELOAD_RULE_FINDINGS_TOTAL,
            PES_DAMAGE_TOTAL,
            PES_DAMAGED,
        ];
        for name in new_meta.keys() {
            assert!(
                golden_meta.contains_key(name) || ADDED_SINCE_GOLDEN.contains(&name.as_str()),
                "the exposition family {name} is not in {golden_name}"
            );
        }
        for (name, meta) in &golden_meta {
            assert_eq!(
                new_meta.get(name),
                Some(meta),
                "HELP/TYPE of {name} differs from {golden_name}"
            );
        }
        for (key, value) in &golden_series {
            assert_eq!(
                new_series.get(key),
                Some(value),
                "series {key} differs from {golden_name}"
            );
        }
    }

    /// HLS findings are exposed only as bounded per-rule counters: no
    /// message/location/MSN-labelled per-finding gauge family is published.
    #[test]
    fn hls_findings_are_per_rule_counters_not_per_finding_gauges() {
        let bytes = std::fs::read(test_fixtures::path("ts/m6-single.ts")).unwrap();
        let mut state = WatchState::new(crate::watch::tests::test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        for datagram in bytes.chunks(mpeg_ts::TS_BYTES_PER_DATAGRAM) {
            state.feed_datagram(datagram, clock);
            clock += Duration::from_millis(1);
        }
        let body = render(&state);
        assert!(
            !body.contains("media_doctor_hls_reload_finding{"),
            "per-finding gauge family must be gone: {body}"
        );
        assert!(
            !body.contains("message=\"") && !body.contains("location=\""),
            "no finding-detail labels may be published: {body}"
        );
    }

    /// The exposition of the committed capture equals, semantically, the
    /// golden the OLD renderer produced on `main` (see
    /// `fixtures/golden/http/PROVENANCE.md` for the accepted, neutral differences).
    #[test]
    fn real_fixture_exposition_equals_the_main_golden_semantically() {
        assert_matches_main_golden("m6-single.ts", "golden/http/watch/m6-single.prom");
        let golden =
            std::fs::read_to_string(test_fixtures::path("golden/http/watch/m6-single.prom"))
                .unwrap();
        assert_eq!(
            parse_exposition(&golden)
                .1
                .get("media_doctor_packets_total"),
            Some(&1264.0),
            "the golden itself must carry the fixture's packet count"
        );
    }

    /// Same, for a capture with H.264 + AAC PIDs: covers the per-PID labelled
    /// families (`pid="0x0100"`), two conformance indicators and their label
    /// ordering, none of which `m6-single` has.
    #[test]
    fn per_pid_exposition_equals_the_main_golden_semantically() {
        assert_matches_main_golden("h264-aac.ts", "golden/http/watch/h264-aac.prom");
        let golden =
            std::fs::read_to_string(test_fixtures::path("golden/http/watch/h264-aac.prom"))
                .unwrap();
        assert!(
            golden.contains("media_doctor_codec_signalling_mismatch{pid=\"0x0100\"} 0"),
            "the golden must carry per-PID series"
        );
    }
}
