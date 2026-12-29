#[cfg(all(test, feature = "whip", feature = "whep"))]
mod damage_policy_config_tests {
    use super::super::*;

    /// A route's `damage_policy` is plain JSON: the default reports
    /// everything, and `"fail"` on a severity is what ends that input's run.
    #[test]
    fn a_route_states_its_damage_policy_in_json() {
        let json = serde_json::json!({
            "name": "r",
            "outputs": ["llhls"],
            "input": { "type": "hls_pull", "url": "http://h/x.m3u8" },
        });
        let route: Route = serde_json::from_value(json.clone()).expect("a route");
        assert_eq!(
            route
                .damage_policy
                .policy()
                .decision(&broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "PES packet",
                )),
            broadcast_core::damage::Disposition::Report,
            "the default reports and keeps ingesting"
        );

        let mut fail = json;
        fail["damage_policy"] = serde_json::json!({ "degraded": "Fail" });
        let route: Route = serde_json::from_value(fail).expect("a route with a policy");
        assert_eq!(
            route
                .damage_policy
                .policy()
                .decision(&broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "PES packet",
                )),
            broadcast_core::damage::Disposition::Fail,
        );
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod config_tests {
    use super::super::*;

    fn config_with_input(input: &str, allow_open_ingest: bool) -> Config {
        let json = format!(
            r#"{{
                "allow_open_ingest": {allow_open_ingest},
                "routes": [
                    {{ "name": "cam", "input": {input}, "outputs": [ "llhls" ] }}
                ]
            }}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    /// The three process-wide pull and live input bounds default to the values
    /// the server always used, are read from their JSON keys, and a zero is a
    /// parse error.
    #[test]
    fn the_input_bounds_default_parse_and_reject_zero() {
        let default = Config::default().pull_limits();
        assert_eq!(default, crate::source::PullLimits::default());
        let parsed: Config = serde_json::from_str(
            r#"{"routes": [], "max_http_body_bytes": 1000, "max_inflight_fetches": 3,
                "live_event_queue_bytes": 77}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.pull_limits(),
            crate::source::PullLimits {
                max_http_body_bytes: 1000,
                max_inflight_fetches: 3,
                live_event_queue_bytes: 77,
            }
        );
        assert!(
            serde_json::from_str::<Config>(r#"{"routes": [], "max_inflight_fetches": 0}"#).is_err()
        );
    }

    /// The signalling bounds default to what the listeners always used, are
    /// read from their JSON keys, and a zero count or size is a parse error.
    #[test]
    fn the_signalling_bounds_default_parse_and_reject_zero() {
        assert_eq!(
            Config::default().signalling_limits(),
            SignallingLimits::for_profile(broadcast_core::Profile::Server)
        );
        let parsed: Config = serde_json::from_str(
            r#"{"routes": [], "signalling_max_pending_requests": 3,
                "signalling_max_body_bytes": 99, "signalling_read_timeout_secs": 2,
                "signalling_establish_timeout_secs": 7}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.signalling_limits(),
            SignallingLimits {
                max_pending_requests: 3,
                max_body_bytes: 99,
                read_timeout: Duration::from_secs(2),
                establish_timeout: Duration::from_secs(7),
            }
        );
        assert_eq!(
            Config::default().signalling_establish_timeout,
            Duration::from_secs(15)
        );
        let mut zero = config_with_input(
            r#"{ "type": "rtsp", "url": "rtsp://127.0.0.1:554/s" }"#,
            false,
        );
        zero.signalling_establish_timeout = Duration::ZERO;
        assert!(matches!(
            zero.validate(),
            Err(MultimuxError::ConfigInvalid { field, .. })
                if field == ConfigField::SignallingEstablishTimeoutSecs
        ));
        assert!(
            serde_json::from_str::<Config>(r#"{"routes": [], "signalling_max_body_bytes": 0}"#)
                .is_err()
        );
    }

    #[test]
    fn the_idr_fallback_default_and_tokens() {
        let parse = |value: &str| -> TsHlsIdrFallback { serde_json::from_str(value).unwrap() };
        assert_eq!(parse("\"auto\""), TsHlsIdrFallback::default());
        assert_eq!(parse("\"never\""), TsHlsIdrFallback::Never);
        assert_eq!(parse("{\"targets\": 4}"), TsHlsIdrFallback::Targets(4));
        let target = Duration::from_secs(1);
        assert_eq!(
            TsHlsIdrFallback::Auto.for_segmenter().bound(target),
            IDR_FALLBACK_MIN
        );
    }

    /// The WHEP media socket count defaults to 8, is read from the JSON key and is rejected at
    /// zero, naming its field.
    #[test]
    fn the_whep_media_socket_count_defaults_parses_and_rejects_zero() {
        let default: Config = serde_json::from_str(r#"{"routes": []}"#).unwrap();
        assert_eq!(default.whep_media_sockets_per_ip, 8);
        let set: Config =
            serde_json::from_str(r#"{"routes": [], "whep_media_sockets_per_ip": 3}"#).unwrap();
        assert_eq!(set.whep_media_sockets_per_ip, 3);
        let mut zero = config_with_input(
            r#"{ "type": "rtsp", "url": "rtsp://127.0.0.1:554/s" }"#,
            false,
        );
        zero.validate().expect("the default is valid");
        zero.whep_media_sockets_per_ip = 0;
        assert!(matches!(
            zero.validate(),
            Err(MultimuxError::ConfigInvalid { field, .. }) if field == ConfigField::WhepMediaSocketsPerIp
        ));
    }

    /// Secure-by-default ingest (#1142): a listener that admits a publisher
    /// with no authentication is refused on a non-loopback address unless the
    /// config opts in with `allow_open_ingest`.
    ///
    /// Biting test: drop the check in `Config::validate` and the "refused"
    /// half fails; make the check ignore the flag and the opt-in half fails.
    #[test]
    fn open_ingest_on_a_public_address_needs_an_explicit_opt_in() {
        let open = [
            r#"{ "type": "rtmp", "listen": "0.0.0.0:1935" }"#,
            r#"{ "type": "rtmp", "listen": "[::]:1935", "app": "live" }"#,
            r#"{ "type": "srt", "listen": "192.0.2.10:9000" }"#,
        ];
        for input in open {
            let err = config_with_input(input, false)
                .validate()
                .expect_err(&format!("{input} must be refused"));
            assert!(
                matches!(&err, MultimuxError::ConfigInvalid { field: ConfigField::RoutesInput, reason }
                    if reason.contains("allow_open_ingest")),
                "{input}: {err:?}"
            );
            config_with_input(input, true)
                .validate()
                .unwrap_or_else(|e| panic!("{input} with the opt-in: {e:?}"));
        }
    }

    /// An authenticated RTMP listener, a loopback listener and a caller-mode
    /// SRT input are not open ingest and need no opt-in.
    #[test]
    fn authenticated_loopback_and_caller_inputs_need_no_opt_in() {
        for input in [
            r#"{ "type": "rtmp", "listen": "0.0.0.0:1935", "stream_key": "k" }"#,
            r#"{ "type": "rtmp", "listen": "127.0.0.1:1935" }"#,
            r#"{ "type": "rtmp", "listen": "[::1]:1935" }"#,
            r#"{ "type": "srt", "listen": "127.0.0.1:9000" }"#,
            r#"{ "type": "srt", "remote": "origin.example.com:9000" }"#,
        ] {
            config_with_input(input, false)
                .validate()
                .unwrap_or_else(|e| panic!("{input}: {e:?}"));
        }
    }

    /// `allow_open_ingest` defaults to `false`.
    #[test]
    fn allow_open_ingest_defaults_to_false() {
        assert!(!Config::default().allow_open_ingest);
        let cfg: Config = serde_json::from_str(r#"{ "routes": [] }"#).unwrap();
        assert!(!cfg.allow_open_ingest);
    }

    // --- W5 (audit run 7): route-name safety and router-build panics ---

    /// A route named `..` (or `.`) makes `<archive_root>/<name>` escape the
    /// archive root, so the DVR writes `pN.*` outside it. A name with a
    /// character outside `[A-Za-z0-9._-]` (notably `*`) panics axum's
    /// nest-wildcard handling at router build.
    ///
    /// Biting test: remove the charset/dot-segment check in
    /// `validate_standalone` and every case here validates `Ok`.
    #[test]
    fn route_name_traversal_and_exotic_chars_are_rejected() {
        for bad in ["..", ".", "a/b", "a*b", "a b", "a\u{00e9}b", ""] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": {bad_json},
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [ "llhls" ]
                        }}
                    ]
                }}"#,
                bad_json = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let err = cfg
                .validate()
                .expect_err(&format!("route name {bad:?} must be rejected"));
            assert!(
                matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::RoutesName),
                "route name {bad:?} gave the wrong error: {err:?}"
            );
        }
    }

    /// Case-insensitive duplicate names are rejected: `Cam1` and `cam1`
    /// share one DVR archive directory on a case-insensitive filesystem.
    ///
    /// Biting test: switch `Config::validate`'s seen-set back to
    /// `r.name.as_str()` and this config validates `Ok`.
    #[test]
    fn case_insensitive_duplicate_route_names_are_rejected() {
        let json = r#"{
            "routes": [
                { "name": "Cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/a" },
                  "outputs": [ "llhls" ] },
                { "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/b" },
                  "outputs": [ "llhls" ] }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("names differing only in case must collide");
        assert!(
            matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::Routes),
            "got {err:?}"
        );
    }

    /// An over-long name, and names carrying a NUL or an encoded traversal
    /// component, are rejected as config errors (audit run 7, A4).
    ///
    /// Biting test: drop the length cap / charset check and these validate.
    #[test]
    fn over_long_and_nul_and_encoded_names_are_rejected() {
        let long = "a".repeat(MAX_ROUTE_NAME_LEN + 1);
        let nul = "cam x";
        for bad in [long.as_str(), nul, "cam%2e%2e", "cam "] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": {name},
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#,
                name = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "route name {bad:?} must be rejected"
            );
        }
    }

    /// Item 7: Windows reserved device names (case-insensitive, with or
    /// without an extension) and a trailing '.'/' ' are rejected as route
    /// names.
    ///
    /// Biting test: remove the reserved-name / trailing checks and every case
    /// validates.
    #[test]
    fn windows_reserved_and_trailing_dot_names_are_rejected() {
        for bad in [
            "CON", "con", "Con", "con.txt", "PRN", "AUX", "NUL", "COM1", "com9.log", "LPT1",
            "lpt9", "cam.", "cam ", "CAM1.",
        ] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": {name},
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#,
                name = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "route name {bad:?} must be rejected"
            );
        }
        // A name that merely CONTAINS a reserved token is fine.
        for good in ["contact", "console1", "cam.com1", "com"] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": "{good}",
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("{good:?} must validate, got {e:?}"));
        }
    }

    /// Safe names still validate — the guard must not reject legitimate
    /// hostnames/IDs.
    #[test]
    fn ordinary_route_names_still_validate() {
        for good in ["cam1", "cam-1", "cam_1", "a.b.c", "CAM1"] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "{good}",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [ "llhls" ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("route name {good:?} must validate, got {e:?}"));
        }
    }

    /// A push output's `reconnect` keeps the config spelling multimux has always read:
    /// `max_attempts` as a number, `null` or absent for retry forever.
    #[test]
    fn push_reconnect_reads_max_attempts_as_before() {
        let parse = |reconnect: &str| {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [
                            "llhls",
                            {{ "srt_push": {{
                                "url": "srt://relay.example:9000",
                                "reconnect": {reconnect}
                            }} }}
                          ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let policy = cfg.routes[0]
                .outputs
                .iter()
                .find_map(|output| match output {
                    OutputKind::SrtPush { reconnect, .. } => reconnect.clone(),
                    _ => None,
                })
                .expect("the srt_push output carries its reconnect policy");
            assert_eq!(
                policy.backoff.steps,
                [Duration::from_secs(1), Duration::from_secs(2)]
            );
            assert_eq!(policy.backoff.cap, Duration::from_secs(30));
            policy.limit
        };
        let backoff = r#""backoff": {
            "steps": [{ "secs": 1, "nanos": 0 }, { "secs": 2, "nanos": 0 }],
            "cap": { "secs": 30, "nanos": 0 }
        }"#;
        assert_eq!(
            parse(&format!(r#"{{ {backoff}, "max_attempts": 3 }}"#)),
            broadcast_net::backoff::RetryLimit::AtMost(NonZeroU32::new(3).unwrap())
        );
        assert_eq!(
            parse(&format!(r#"{{ {backoff}, "max_attempts": null }}"#)),
            broadcast_net::backoff::RetryLimit::Forever
        );
        assert_eq!(
            parse(&format!(r#"{{ {backoff} }}"#)),
            broadcast_net::backoff::RetryLimit::Forever
        );
    }

    /// `"outputs": ["llhls","llhls"]` mounts the same axum route twice, which
    /// panics the router build ("Overlapping method route").
    ///
    /// Biting test: remove the manifest-path collision check in
    /// `validate_standalone` and this config validates `Ok` (and would panic
    /// at router build).
    #[test]
    fn duplicate_output_kinds_are_rejected() {
        for outputs in [r#"["llhls","llhls"]"#, r#"["dash","dash"]"#] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": {outputs}
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let err = cfg
                .validate()
                .expect_err("a duplicated mounting output must be rejected");
            match err {
                MultimuxError::ConfigInvalid { field, reason } => {
                    assert_eq!(field.name(), "routes.outputs");
                    assert!(
                        reason.contains("more than one output"),
                        "reason must explain the collision, got {reason:?}"
                    );
                }
                other => panic!("expected ConfigInvalid, got {other:?}"),
            }
        }
    }

    /// Multiple push (or `custom`/`whep`) outputs on ONE route are a
    /// legitimate multi-destination configuration — they mount no HTTP path
    /// at all, so there is nothing to collide. A `mem::discriminant`-based
    /// duplicate-kind check wrongly rejected them.
    ///
    /// Biting test: restore the discriminant check and every case here
    /// fails to validate.
    #[test]
    fn multiple_push_outputs_on_one_route_validate() {
        let json = r#"{
            "routes": [
                {
                  "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/s1" },
                  "outputs": [
                    { "srt_push": { "url": "srt://a:9000" } },
                    { "srt_push": { "url": "srt://b:9000" } },
                    { "rtmp_push": { "url": "rtmp://c/app/key" } },
                    { "rtsp_push": { "url": "rtsp://d/app/key" } }
                  ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("multiple push outputs on one route must be accepted");
        assert_eq!(cfg.routes[0].outputs.len(), 4);
    }

    /// The configurable `playlist_name` can collide with another output's own
    /// manifest path (`catchup.m3u8`, `manifest.mpd`, `Manifest`, …) — the
    /// pre-fix code only guarded against `master.m3u8`.
    ///
    /// Biting test: remove the manifest-path collision check in
    /// `validate_standalone` and this config validates `Ok` (and would panic
    /// at router build with two routes on `/cam1/catchup.m3u8`).
    #[test]
    fn playlist_name_colliding_with_another_output_is_rejected() {
        let json = r#"{
            "playlist_name": "catchup.m3u8",
            "routes": [
                {
                  "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/s1" },
                  "outputs": [ "llhls", "catchup" ],
                  "dvr": { "enabled": true, "archive_root": "/srv/arch",
                           "retention_periods": 2 }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("playlist_name colliding with a catchup output must be rejected");
        match err {
            MultimuxError::ConfigInvalid { field, reason } => {
                assert_eq!(field.name(), "routes.outputs");
                assert!(
                    reason.contains("catchup.m3u8"),
                    "reason must name the colliding path, got {reason:?}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    #[test]
    fn parses_json_config_with_rtsp_routes() {
        let json = r#"{
            "bind": "127.0.0.1:9000",
            "target_duration_secs": 2.0,
            "part_target_ms": 250,
            "window_segments": 6,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } },
                { "name": "cam2", "input": { "type": "rtsp", "url": "rtsp://host/stream2" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.bind, "127.0.0.1:9000");
        // the JSON key and unit are unchanged: `target_duration_secs` loads as
        // seconds into a `Duration`, `part_target_ms` as whole milliseconds.
        assert_eq!(cfg.target_duration, Duration::from_secs(2));
        assert_eq!(cfg.part_target, Duration::from_millis(250));
        assert_eq!(cfg.routes.len(), 2);
        assert_eq!(cfg.routes[1].name, "cam2");
        match &cfg.routes[1].input {
            InputSpec::Rtsp { url, .. } => assert_eq!(url, "rtsp://host/stream2"),
            other => panic!("expected InputSpec::Rtsp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// The renamed `Duration` fields keep their old JSON key names and seconds
    /// unit: a config file written before the rename still parses, each value
    /// landing in its now-suffix-less field (#2731).
    #[test]
    fn renamed_duration_fields_still_load_from_their_old_json_keys() {
        let json = r#"{
            "target_duration_secs": 4.0,
            "request_timeout_secs": 30.0,
            "concurrency_queue_timeout_secs": 5.0,
            "ingest_connect_timeout_secs": 8.0,
            "ingest_read_timeout_secs": 15.0,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.target_duration, Duration::from_secs(4));
        assert_eq!(cfg.request_timeout, Duration::from_secs(30));
        assert_eq!(cfg.concurrency_queue, Duration::from_secs(5));
        assert_eq!(cfg.ingest_connect_timeout, Duration::from_secs(8));
        assert_eq!(cfg.ingest_read_timeout, Duration::from_secs(15));
    }

    /// A zero or over-bound `target_duration` must be rejected by `validate()`:
    /// a `Duration` cannot be NaN, infinite or negative, so only those two
    /// remain rejectable (the former NaN/inf checks are unreachable by type).
    #[test]
    fn validate_rejects_zero_or_over_bound_target_duration() {
        let json = r#"{ "routes": [
            { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
        ] }"#;
        let base: Config = serde_json::from_str(json).unwrap();
        base.validate().unwrap();
        for bad in [
            Duration::ZERO,
            // Over the 24 h bound: would overflow the DASH xs:duration render.
            Duration::from_secs(86_401),
            Duration::MAX,
        ] {
            let mut cfg = base.clone();
            cfg.target_duration = bad;
            match cfg.validate() {
                Err(MultimuxError::ConfigInvalid { field, .. }) => {
                    assert_eq!(field.name(), "target_duration_secs", "{bad:?}");
                }
                other => panic!("{bad:?}: expected ConfigInvalid, got {other:?}"),
            }
        }
        // The exact upper bound is accepted; just past it is rejected.
        let mut at_bound = base.clone();
        at_bound.target_duration = max_target_duration();
        // `part_target_ms` must not exceed the segment, so keep the part tiny.
        at_bound.part_target = Duration::from_millis(1);
        at_bound
            .validate()
            .expect("exactly the 24 h bound must be accepted");
        let mut just_over = base.clone();
        just_over.target_duration = max_target_duration() + Duration::from_millis(100);
        just_over.part_target = Duration::from_millis(1);
        let err = just_over
            .validate()
            .expect_err("just past the 24 h bound must be rejected");
        assert!(
            matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::TargetDurationSecs),
            "got {err:?}"
        );
    }

    /// A part/chunk duration that exceeds a whole segment is rejected: it is
    /// exactly the combination `LlDashPackager::new` refuses, so without this
    /// check an `ll_dash` route would fail every MPD request at runtime.
    ///
    /// Biting test: remove the cross-check in `validate` and the
    /// `target_duration_secs = 0.5, part_target_ms = 1000` case validates `Ok`.
    #[test]
    fn validate_rejects_a_part_larger_than_a_segment() {
        // An otherwise-valid config: one route, positive durations.
        let json = r#"{ "routes": [
            { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
        ] }"#;
        let base: Config = serde_json::from_str(json).unwrap();
        base.validate().unwrap();

        // Exactly one part long is fine; a part longer than the segment is not.
        let mut ok = base.clone();
        ok.target_duration = Duration::from_secs(1);
        ok.part_target = Duration::from_millis(1000);
        ok.validate().expect("a full-segment part is valid");

        let mut bad = base.clone();
        bad.target_duration = Duration::from_millis(500);
        bad.part_target = Duration::from_millis(1000);
        match bad.validate() {
            Err(MultimuxError::ConfigInvalid { field, reason }) => {
                assert_eq!(field.name(), "part_target");
                assert!(
                    reason.contains("must not exceed target_duration_secs"),
                    "unclear reason: {reason}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    // --- push-output format validation (issue #744) ---

    /// `PushFormat::Mp4`/`Mkv` are config surface with no muxer behind them —
    /// `push::drive_push` only ever builds a `TsMuxStage`. Selecting either used to
    /// silently downgrade to TS, so validation must reject them outright.
    ///
    /// Biting test: remove the check in `validate_standalone` and this fails,
    /// because the config is otherwise entirely valid.
    #[test]
    fn push_output_rejects_unimplemented_formats() {
        for bad in ["mp4", "mkv"] {
            for push in ["srt_push", "rtmp_push", "rtsp_push"] {
                let json = format!(
                    r#"{{
                        "routes": [
                            {{
                              "name": "cam1",
                              "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                              "outputs": [
                                {{ "{push}": {{ "url": "srt://host:9000", "format": "{bad}" }} }}
                              ]
                            }}
                        ]
                    }}"#
                );
                let cfg: Config = serde_json::from_str(&json).unwrap();
                let err = cfg
                    .validate()
                    .expect_err("mp4/mkv push format must be rejected");
                match err {
                    MultimuxError::ConfigInvalid { field, reason } => {
                        assert_eq!(field.name(), "routes.outputs[].format");
                        assert!(
                            reason.to_lowercase().contains(bad),
                            "reason should name the rejected format {bad}, got: {reason}"
                        );
                    }
                    other => panic!("expected ConfigInvalid for {push}/{bad}, got {other:?}"),
                }
            }
        }
    }

    /// The supported format, and an omitted format, both still validate — the
    /// rejection above must not have broken the working path.
    #[test]
    fn push_output_accepts_ts_and_default_format() {
        for fmt in [r#", "format": "ts""#, ""] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [
                            {{ "srt_push": {{ "url": "srt://host:9000"{fmt} }} }}
                          ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("ts/default push format must validate, got: {e:?}"));
        }
    }

    // --- issue #663 P5: HTTP-layer resource limits (audit-concurrency #3) ---

    /// A config omitting the new limit fields gets the same defaults
    /// [`crate::origin::HttpLimits::default`] applies — every pre-P5 config
    /// keeps working unchanged.
    #[test]
    fn http_limits_default_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.request_timeout, crate::origin::DEFAULT_REQUEST_TIMEOUT);
        assert_eq!(
            cfg.max_concurrent_requests,
            crate::origin::DEFAULT_MAX_CONCURRENT_REQUESTS
        );
        assert_eq!(
            cfg.max_request_body_bytes,
            crate::origin::DEFAULT_MAX_REQUEST_BODY_BYTES
        );
        cfg.validate().unwrap();
    }

    /// A `request_timeout_secs` at or below the LL-HLS blocking-reload cap
    /// (5 s) must be rejected — it would cut off a legitimate long-poll
    /// blocking request before that engine ever gets a chance to resolve or
    /// fall back.
    #[test]
    fn validate_rejects_request_timeout_at_or_below_blocking_cap() {
        for bad in [Duration::from_secs(1), Duration::from_secs(5)] {
            let cfg = Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                        rtsp_version: Default::default(),
                        tls: Default::default(),
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                request_timeout: bad,
                ..Config::default()
            };
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn validate_rejects_zero_max_concurrent_requests() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            max_concurrent_requests: 0,
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_zero_max_request_body_bytes() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            max_request_body_bytes: 0,
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// The limit fields parse from JSON when given explicitly.
    #[test]
    fn parses_json_config_with_http_limits() {
        let json = r#"{
            "request_timeout_secs": 15.0,
            "max_concurrent_requests": 100,
            "max_request_body_bytes": 2048,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.request_timeout, Duration::from_secs(15));
        assert_eq!(cfg.max_concurrent_requests, 100);
        assert_eq!(cfg.max_request_body_bytes, 2048);
        cfg.validate().unwrap();
    }

    /// A config without `damaged_units` delivers a damaged TS unit flagged
    /// (the live-origin default, #5053); the key states `"drop"` for the
    /// strict choice.
    #[test]
    fn damaged_units_defaults_to_deliver_flagged_and_parses_drop() {
        let omitted: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(
            omitted.damaged_units,
            transmux::UnitLossPolicy::DeliverFlagged
        );
        assert_eq!(
            Config::default().damaged_units,
            transmux::UnitLossPolicy::DeliverFlagged
        );
        let dropped: Config = serde_json::from_str(r#"{"damaged_units": "drop"}"#).unwrap();
        assert_eq!(dropped.damaged_units, transmux::UnitLossPolicy::Drop);
        assert!(serde_json::from_str::<Config>(r#"{"damaged_units": "keep"}"#).is_err());
    }

    /// The ingest PES ceiling defaults to [`DEFAULT_MAX_INGEST_PES_UNIT_BYTES`]
    /// and that constant is 4 MiB — the bound every network TS source applied
    /// before the ceiling became a config field, so no deployed origin loses it.
    #[test]
    fn max_ingest_pes_unit_bytes_defaults_to_four_mib() {
        assert_eq!(DEFAULT_MAX_INGEST_PES_UNIT_BYTES, 4 * 1024 * 1024);
        assert_eq!(
            Config::default().max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(DEFAULT_MAX_INGEST_PES_UNIT_BYTES)
        );
    }

    /// The field is optional in JSON: an omitted key keeps the 4 MiB default,
    /// an explicit number replaces it, and `null` removes the bound.
    #[test]
    fn max_ingest_pes_unit_bytes_parses_omitted_number_and_null() {
        let omitted: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(
            omitted.max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(DEFAULT_MAX_INGEST_PES_UNIT_BYTES)
        );
        let explicit: Config =
            serde_json::from_str(r#"{"max_ingest_pes_unit_bytes": 1024}"#).unwrap();
        assert_eq!(
            explicit.max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(1024)
        );
        let unlimited: Config =
            serde_json::from_str(r#"{"max_ingest_pes_unit_bytes": null}"#).unwrap();
        assert_eq!(unlimited.max_ingest_pes_unit_bytes, None);
    }

    /// Audit W17: an `srt_push` URL is validated at config time — a bad host
    /// or unsupported query is a config error, not a silent dial failure.
    #[test]
    fn validate_rejects_bad_srt_push_url() {
        let mk = |url: &str| Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: vec![OutputKind::SrtPush {
                    encryption: Default::default(),
                    socket: UdpSocketSpec::default(),
                    url: url.to_string(),
                    format: None,
                    reconnect: None,
                }],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(
            matches!(
                mk("srt://").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "empty host"
        );
        assert!(
            matches!(
                mk("srt://h:notaport").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "bad port"
        );
        assert!(
            matches!(
                mk("srt://h:9000?passphrase=x").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "passphrase"
        );
        assert!(mk("srt://h:9000").validate().is_ok(), "a valid URL passes");
    }

    /// An `rtsp_push` URL is validated at config time: a cannot-be-a-base URL
    /// (`rtsp:cam`, no host) is a config error, not a panic when the push task
    /// builds its control URL.
    #[test]
    fn validate_rejects_rtsp_push_url_without_a_host() {
        let mk = |url: &str| Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: vec![OutputKind::RtspPush {
                    url: url.to_string(),
                    format: None,
                    reconnect: None,
                    pacer: None,
                    tls: Default::default(),
                }],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        let err = mk("rtsp:cam").validate().unwrap_err();
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputsUrl, reason }
                    if reason.contains("no host")
            ),
            "a hostless rtsp push URL must be a config error: {err:?}"
        );
        assert!(
            mk("rtsp://cam/live").validate().is_ok(),
            "a valid rtsp push URL passes"
        );
    }

    /// The exact config string the reviewer cited (`rtsp:cam`) must be
    /// rejected by the URL validator itself.
    #[test]
    fn validate_rtsp_push_url_rejects_rtsp_cam() {
        assert!(validate_rtsp_push_url("rtsp:cam").is_err());
        assert!(validate_rtsp_push_url("rtsp://cam").is_ok());
    }

    /// Audit run 7, W19: a zero reconnect backoff is rejected (it would
    /// reconnect with no delay), and an extreme (non-finite) ingest timeout
    /// is rejected at validation rather than panicking later in
    /// `Duration::from_secs_f64`.
    #[test]
    fn validate_rejects_zero_backoff_and_non_finite_timeouts() {
        fn route_with(reconnect: ReconnectPolicy) -> Config {
            Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                        rtsp_version: Default::default(),
                        tls: Default::default(),
                    },
                    outputs: vec![OutputKind::RtmpPush {
                        tls: Default::default(),
                        url: "rtmp://a/live".into(),
                        format: None,
                        reconnect: Some(reconnect),
                    }],
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                ..Config::default()
            }
        }

        // A reconnect schedule is a step table then a cap; a zero step or cap
        // means a reconnect with no delay, a storm against the destination.
        fn rp(steps: &[u64], cap_ms: u64) -> ReconnectPolicy {
            ReconnectPolicy::new(
                broadcast_net::backoff::BackoffSteps {
                    steps: steps
                        .iter()
                        .map(|&ms| std::time::Duration::from_millis(ms))
                        .collect(),
                    cap: std::time::Duration::from_millis(cap_ms),
                },
                broadcast_net::backoff::RetryLimit::Forever,
            )
        }
        assert!(route_with(rp(&[0, 1_000], 30_000)).validate().is_err());
        assert!(route_with(rp(&[1_000], 0)).validate().is_err());
        // A cap past 24 h is rejected.
        assert!(route_with(rp(&[1_000], u64::MAX)).validate().is_err());
        // The same policy is validated on SrtPush and RtspPush outputs too.
        for kind in [
            OutputKind::SrtPush {
                encryption: Default::default(),
                socket: UdpSocketSpec::default(),
                url: "srt://h:9000".into(),
                format: None,
                reconnect: Some(rp(&[0, 1_000], 30_000)),
            },
            OutputKind::RtspPush {
                url: "rtsp://h/live".into(),
                format: None,
                reconnect: Some(rp(&[0, 1_000], 30_000)),
                pacer: None,
                tls: Default::default(),
            },
        ] {
            let cfg = Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                        rtsp_version: Default::default(),
                        tls: Default::default(),
                    },
                    outputs: vec![kind],
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                ..Config::default()
            };
            assert!(
                cfg.validate().is_err(),
                "a zero backoff on any push output must be rejected"
            );
        }
        // A sane policy passes.
        route_with(default_push_reconnect()).validate().unwrap();

        // A zero and an overflowing timeout are both rejected (a `Duration`
        // cannot be NaN or negative, so only these remain reachable).
        for bad in [Duration::ZERO, Duration::MAX] {
            let cfg = Config {
                ingest_read_timeout: bad,
                ..route_with(default_push_reconnect())
            };
            assert!(
                cfg.validate().is_err(),
                "ingest_read_timeout_secs {bad:?} must be rejected"
            );
        }
    }

    /// An unvalidated config with an extreme timeout must not panic
    /// `Timeouts::from` — it falls back to the default.
    #[test]
    fn ingest_timeouts_from_extreme_config_does_not_panic() {
        let cfg = Config {
            ingest_connect_timeout: Duration::ZERO,
            ingest_read_timeout: Duration::ZERO,
            ..Config::default()
        };
        let timeouts = crate::source::ingest_timeouts(&cfg);
        assert_eq!(timeouts.connect, crate::source::DEFAULT_CONNECT_TIMEOUT);
        assert_eq!(timeouts.read_idle, crate::source::DEFAULT_READ_TIMEOUT);
    }

    // --- issue #663 P4: per-route `outputs` ---

    /// `OutputKind` no longer derives `PartialEq` (its `Custom` variant
    /// carries a `serde_json::Value` — see the type's doc comment), so tests
    /// compare a parsed `outputs` list by each kind's `name()` label instead
    /// of `==`.
    fn output_kind_names(kinds: &[OutputKind]) -> Vec<&str> {
        kinds.iter().map(OutputKind::name).collect()
    }

    /// A route with no `outputs` key defaults to LL-HLS only — every
    /// pre-#663-P4 config keeps working unchanged.
    #[test]
    fn route_outputs_defaults_to_llhls_only_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(output_kind_names(&cfg.routes[0].outputs), vec!["llhls"]);
        cfg.validate().unwrap();
    }

    /// A route may name both outputs explicitly (issue #663 P4's headline
    /// config shape: one ingest, LL-HLS + DASH).
    #[test]
    fn route_outputs_parses_llhls_and_dash() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["llhls", "dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(
            output_kind_names(&cfg.routes[0].outputs),
            vec!["llhls", "dash"]
        );
        cfg.validate().unwrap();
    }

    /// A DASH-only route is valid too — `outputs` genuinely selects the set,
    /// it isn't just an LL-HLS toggle.
    #[test]
    fn route_outputs_dash_only_is_valid() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(output_kind_names(&cfg.routes[0].outputs), vec!["dash"]);
        cfg.validate().unwrap();
    }

    /// Issue #663 P4.2: a route may name `ll_dash` alongside `llhls`/`dash` —
    /// the headline config shape for low-latency DASH.
    #[test]
    fn route_outputs_parses_ll_dash() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["llhls", "dash", "ll_dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(
            output_kind_names(&cfg.routes[0].outputs),
            vec!["llhls", "dash", "ll_dash"]
        );
        cfg.validate().unwrap();
    }

    /// An explicitly empty `outputs` list must be rejected at `validate()`
    /// time (a route with nothing to serve is a config mistake, not a
    /// silently-do-nothing route).
    #[test]
    fn validate_rejects_empty_outputs_list() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": []
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// An unknown `outputs` token (e.g. a typo'd `"lldash"`, not yet
    /// implemented) is rejected at parse time, not silently dropped.
    #[test]
    fn rejects_unknown_output_kind() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["lldash"]
                }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown output kind must be rejected"
        );
    }

    /// Issue #887: `"ts_hls"` is mutually exclusive with `"llhls"` (and with
    /// `"dash"`/`"ll_dash"`) on the same route — a `Trunk` has one segment
    /// ring per program, so a program's samples are segmented into fMP4 or
    /// classic TS, never both. Rejected at `Config::validate()` time with a
    /// message naming both offending kinds and the route.
    #[test]
    fn validate_rejects_ts_hls_combined_with_llhls_on_one_route() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["ts_hls", "llhls"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("ts_hls + llhls on one route must be rejected");
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputs, reason }
                    if reason.contains("\"cam1\"")
                        && reason.contains("ts_hls")
                        && reason.contains("llhls")
            ),
            "error must name the route and both offending output kinds: {err:?}"
        );
    }

    /// `"ts_hls"` alone (or alongside another `"ts_hls"`-only route) is fine
    /// — only combined with an fMP4-based output on the SAME route is
    /// rejected.
    #[test]
    fn validate_accepts_ts_hls_alone() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["ts_hls"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("a ts_hls-only route must be accepted");
    }

    // --- issue #900: "catchup" output requires routes.dvr.enabled ---

    /// Biting test: remove the check this test targets from
    /// `validate_standalone` and this fails, because the config is
    /// otherwise entirely valid (a plain rtsp route, one output kind).
    #[test]
    fn validate_rejects_catchup_output_without_dvr_enabled() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["catchup"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("catchup without routes.dvr.enabled must be rejected");
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputs, reason }
                    if reason.contains("\"cam1\"")
                        && reason.contains("catchup")
                        && reason.contains("DVR")
            ),
            "error must name the route, the offending output and why: {err:?}"
        );
    }

    #[test]
    fn validate_accepts_catchup_output_with_dvr_enabled() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["catchup", "llhls"],
                    "dvr": {
                        "enabled": true,
                        "archive_root": "/srv/multimux-dvr",
                        "retention_periods": 8
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("catchup with routes.dvr.enabled must be accepted");
    }

    #[test]
    fn parses_json_config_with_rtp_input() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
                   m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                   a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n";
        let json = serde_json::json!({
            "bind": "127.0.0.1:9000",
            "target_duration_secs": 2.0,
            "part_target_ms": 250,
            "window_segments": 6,
            "routes": [
                {
                    "name": "cam-rtp",
                    "input": {
                        "type": "rtp",
                        "addr": "0.0.0.0:5004",
                        "sdp": sdp,
                        "multicast_group": "239.1.1.1"
                    }
                }
            ]
        });
        let cfg: Config = serde_json::from_value(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::Rtp {
                addr,
                sdp: parsed_sdp,
                multicast_group,
                socket: _,
            } => {
                assert_eq!(addr, "0.0.0.0:5004");
                assert_eq!(parsed_sdp, sdp);
                assert_eq!(multicast_group.as_deref(), Some("239.1.1.1"));
            }
            other => panic!("expected InputSpec::Rtp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_ts_udp_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts",
                    "input": { "type": "ts_udp", "addr": "0.0.0.0:5005" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket: _,
            } => {
                assert_eq!(addr, "0.0.0.0:5005");
                assert_eq!(*multicast_group, None);
            }
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn an_srt_input_and_push_take_socket_options_as_sibling_keys() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-srt",
                    "input": { "type": "srt", "listen": "127.0.0.1:9000", "recv_buffer_bytes": 4194304 },
                    "outputs": [
                        { "srt_push": { "url": "srt://127.0.0.1:9001", "recv_buffer_bytes": 2097152, "reuse_address": true } }
                    ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        let InputSpec::Srt { socket, .. } = &cfg.routes[0].input else {
            panic!("expected InputSpec::Srt");
        };
        let options = socket
            .to_srt_options(ConfigField::RoutesInputRecvBufferBytes)
            .unwrap();
        assert_eq!(options.recv_buffer_bytes, NonZeroU32::new(4_194_304));
        let OutputKind::SrtPush { socket, .. } = &cfg.routes[0].outputs[0] else {
            panic!("expected OutputKind::SrtPush");
        };
        let options = socket
            .to_srt_options(ConfigField::RoutesOutputsRecvBufferBytes)
            .unwrap();
        assert_eq!(options.recv_buffer_bytes, NonZeroU32::new(2_097_152));
        assert!(options.reuse_address);
    }

    #[test]
    fn an_srt_config_that_omits_the_socket_options_leaves_the_system_defaults() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-srt",
                    "input": { "type": "srt", "listen": "127.0.0.1:9000" },
                    "outputs": [ { "srt_push": { "url": "srt://127.0.0.1:9001" } } ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        let InputSpec::Srt { socket, .. } = &cfg.routes[0].input else {
            panic!("expected InputSpec::Srt");
        };
        assert_eq!(
            socket
                .to_srt_options(ConfigField::RoutesInputRecvBufferBytes)
                .unwrap(),
            broadcast_net::net::UdpOptions::new()
        );
    }

    #[test]
    fn an_srt_socket_refuses_a_multicast_interface_and_a_zero_buffer() {
        for key in [
            r#""multicast_interface": "192.168.1.10""#,
            r#""recv_buffer_bytes": 0"#,
        ] {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "x", "input": {{ "type": "srt", "remote": "h:9000", {key} }} }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(cfg.validate().is_err(), "{key} must be refused");
        }
    }

    #[test]
    fn parses_json_config_with_udp_socket_options() {
        // SP1.6: the flattened socket options are sibling keys on the input.
        let json = r#"{
            "routes": [
                {
                    "name": "cam-udp",
                    "input": {
                        "type": "ts_udp",
                        "addr": "0.0.0.0:5005",
                        "multicast_group": "239.1.1.1",
                        "recv_buffer_bytes": 4194304,
                        "reuse_address": true,
                        "multicast_interface": "192.168.1.10"
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket,
            } => {
                assert_eq!(addr, "0.0.0.0:5005");
                assert_eq!(multicast_group.as_deref(), Some("239.1.1.1"));
                assert_eq!(socket.recv_buffer_bytes, Some(4_194_304));
                assert!(socket.reuse_address);
                assert_eq!(socket.multicast_interface.as_deref(), Some("192.168.1.10"));
                let opts = socket.to_bind_options().unwrap();
                assert_eq!(opts.recv_buffer_bytes, NonZeroU32::new(4_194_304));
                assert_eq!(
                    opts.join.unwrap().interface,
                    broadcast_net::net::MulticastInterface::V4(std::net::Ipv4Addr::new(
                        192, 168, 1, 10
                    ))
                );
            }
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn a_zero_receive_buffer_is_rejected() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-udp",
                    "input": { "type": "ts_udp", "addr": "0.0.0.0:5005", "recv_buffer_bytes": 0 }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(
            matches!(
                cfg.validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "a zero SO_RCVBUF request is rejected"
        );
    }

    #[test]
    fn parses_json_config_with_ts_udp_multicast_group() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-mc",
                    "input": {
                        "type": "ts_udp",
                        "addr": "0.0.0.0:5006",
                        "multicast_group": "239.2.2.2"
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                multicast_group, ..
            } => assert_eq!(multicast_group.as_deref(), Some("239.2.2.2")),
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_ts_http_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": { "type": "ts_http", "url": "http://host/stream.ts" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::TsHttp { url, .. } => assert_eq!(url, "http://host/stream.ts"),
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_hls_pull_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-hls-pull",
                    "input": { "type": "hls_pull", "url": "https://origin/live/media.m3u8" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::HlsPull { url, .. } => assert_eq!(url, "https://origin/live/media.m3u8"),
            other => panic!("expected InputSpec::HlsPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn dash_pull_refuses_cross_origin_urls_unless_the_route_opts_in() {
        let route = |extra: &str| {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "d", "input": {{ "type": "dash_pull", "url": "https://origin/live/manifest.mpd"{extra} }} }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate().unwrap();
            match &cfg.routes[0].input {
                InputSpec::DashPull {
                    allow_cross_origin, ..
                } => *allow_cross_origin,
                other => panic!("expected InputSpec::DashPull, got {other:?}"),
            }
        };
        assert!(!route(""), "off unless asked for");
        assert!(!route(r#", "allow_cross_origin": false"#));
        assert!(route(r#", "allow_cross_origin": true"#));
        let debug = format!(
            "{:?}",
            InputSpec::DashPull {
                url: "https://u:p@origin/m.mpd".into(),
                auth: None,
                allow_cross_origin: true
            }
        );
        assert!(debug.contains("allow_cross_origin: true"), "{debug}");
        assert!(!debug.contains(":p@"), "{debug}");
    }

    #[test]
    fn parses_json_config_with_smooth_pull_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-smooth-pull",
                    "input": { "type": "smooth_pull", "url": "https://origin/live.ism/Manifest" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::SmoothPull { url, .. } => {
                assert_eq!(url, "https://origin/live.ism/Manifest")
            }
            other => panic!("expected InputSpec::SmoothPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    // --- issue #663 "Finish client-side multi-scheme auth": config-supplied
    // `auth` (`AuthSpec`) on `Rtsp`/`TsHttp`/`HlsPull` ---

    #[test]
    fn parses_json_config_with_password_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": {
                        "type": "ts_http",
                        "url": "http://host/stream.ts",
                        "auth": { "username": "admin", "password": "hunter2" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsHttp { auth, .. } => match auth {
                Some(AuthSpec::Password { username, password }) => {
                    assert_eq!(username, "admin");
                    assert_eq!(password, "hunter2");
                }
                other => panic!("expected Some(AuthSpec::Password), got {other:?}"),
            },
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_bearer_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-hls-pull",
                    "input": {
                        "type": "hls_pull",
                        "url": "https://origin/live/media.m3u8",
                        "auth": { "bearer_token": "tok123" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::HlsPull { auth, .. } => match auth {
                Some(AuthSpec::Bearer { bearer_token }) => assert_eq!(bearer_token, "tok123"),
                other => panic!("expected Some(AuthSpec::Bearer), got {other:?}"),
            },
            other => panic!("expected InputSpec::HlsPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `Rtsp` also takes config-supplied `auth` — the same field, same
    /// precedence-over-URL-userinfo rule, just for the RTSP transport.
    #[test]
    fn parses_json_config_with_rtsp_password_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": {
                        "type": "rtsp",
                        "url": "rtsp://host/stream",
                        "auth": { "username": "admin", "password": "hunter2" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Rtsp { auth, .. } => {
                assert!(matches!(auth, Some(AuthSpec::Password { .. })));
            }
            other => panic!("expected InputSpec::Rtsp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// A route with no `auth` key at all still parses (backward
    /// compatibility with every pre-existing config) and defaults to `None`.
    #[test]
    fn auth_defaults_to_none_when_omitted() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": { "type": "ts_http", "url": "http://host/stream.ts" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsHttp { auth, .. } => assert!(auth.is_none()),
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
    }

    #[test]
    fn validate_rejects_empty_auth_username() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "http://host/stream.ts".into(),
                    auth: Some(AuthSpec::Password {
                        username: String::new(),
                        password: "p".into(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_empty_bearer_token() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::HlsPull {
                    url: "https://host/media.m3u8".into(),
                    auth: Some(AuthSpec::Bearer {
                        bearer_token: String::new(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }

    /// A `password` may legitimately be empty (some devices use a blank
    /// password) — only `username`/`bearer_token` are rejected when empty.
    #[test]
    fn validate_accepts_empty_password() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "http://host/stream.ts".into(),
                    auth: Some(AuthSpec::Password {
                        username: "admin".into(),
                        password: String::new(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        cfg.validate().unwrap();
    }

    /// Biting test: config-supplied `auth` must never appear in `Debug`
    /// output — neither the password nor the bearer token.
    #[test]
    fn input_spec_debug_redacts_config_supplied_auth() {
        let password_auth = InputSpec::TsHttp {
            url: "http://host/stream.ts".into(),
            auth: Some(AuthSpec::Password {
                username: "admin".into(),
                password: "hunter2secret".into(),
            }),
        };
        let debug = format!("{password_auth:?}");
        assert!(debug.contains("admin"), "username may render: {debug}");
        assert!(
            !debug.contains("hunter2secret"),
            "debug leaked password: {debug}"
        );

        let bearer_auth = InputSpec::HlsPull {
            url: "https://host/media.m3u8".into(),
            auth: Some(AuthSpec::Bearer {
                bearer_token: "supersecrettoken".into(),
            }),
        };
        let debug = format!("{bearer_auth:?}");
        assert!(
            !debug.contains("supersecrettoken"),
            "debug leaked bearer token: {debug}"
        );
    }

    /// `AuthSpec::to_credentials` converts to the scheme-agnostic
    /// `broadcast_auth::Credentials` the sources actually authenticate with.
    #[test]
    fn auth_spec_to_credentials_converts_both_variants() {
        let password = AuthSpec::Password {
            username: "admin".into(),
            password: "hunter2".into(),
        };
        assert_eq!(
            password.to_credentials(),
            Credentials::new("admin", "hunter2")
        );

        let bearer = AuthSpec::Bearer {
            bearer_token: "tok".into(),
        };
        assert_eq!(bearer.to_credentials(), Credentials::bearer("tok"));
    }

    #[test]
    fn validate_rejects_bad_ts_http_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "rtsp://host/stream.ts".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_bad_hls_pull_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::HlsPull {
                    url: "ftp://host/media.m3u8".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_ts_http_url() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "not a url".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// Biting test: an `InputSpec::TsHttp`/`HlsPull`'s credential must never
    /// appear in `Debug` output, mirroring `route_debug_redacts_rtsp_credentials`.
    #[test]
    fn route_debug_redacts_ts_http_and_hls_pull_credentials() {
        let ts_http = Route {
            damage_policy: Default::default(),
            name: "cam-ts-http".into(),
            input: InputSpec::TsHttp {
                url: "http://user:secretpass@host/stream.ts".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{ts_http:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@host"), "debug: {debug}");

        let hls_pull = Route {
            damage_policy: Default::default(),
            name: "cam-hls-pull".into(),
            input: InputSpec::HlsPull {
                url: "https://user:secretpass@origin/media.m3u8".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{hls_pull:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@origin"), "debug: {debug}");
    }

    #[test]
    fn validate_rejects_bad_rtsp_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "http://host/stream".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_udp_addr() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsUdp {
                    addr: "not-an-addr".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_non_multicast_group() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsUdp {
                    addr: "0.0.0.0:5005".into(),
                    // A unicast address, not a valid multicast group.
                    multicast_group: Some("10.0.0.1".into()),
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_empty_rtp_sdp() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: String::new(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_inline_rtp_sdp() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: "not an sdp body".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_accepts_at_path_rtp_sdp_reference_without_reading_it() {
        // The referenced file need not exist yet at validate() time — only
        // connect() reads/parses it (via `crate::source::sdp::load_sdp`).
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: "@/no/such/file/does-not-exist.sdp".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_duplicate_stream_names() {
        let cfg = Config {
            routes: vec![
                Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                        rtsp_version: Default::default(),
                        tls: Default::default(),
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                },
                Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://b".into(),
                        auth: None,
                        rtsp_version: Default::default(),
                        tls: Default::default(),
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                },
            ],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_no_routes() {
        assert!(matches!(
            Config::default().validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn rejects_unknown_config_key() {
        // A typo'd key (e.g. "window_segment" instead of "window_segments")
        // must error rather than silently fall back to the default —
        // `#[serde(deny_unknown_fields)]` on `Config` enforces this.
        let json = r#"{
            "bind": "127.0.0.1:9000",
            "window_segment": 6,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown key must be rejected, not silently ignored"
        );
    }

    #[test]
    fn rejects_unknown_input_type() {
        // A typo'd/unsupported `type` discriminator (e.g. "rtmp") must be
        // rejected by serde's internally-tagged enum, not silently coerced
        // into one of the known variants.
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtmp", "url": "rtmp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown input type must be rejected"
        );
    }

    /// Biting test: an `InputSpec::Rtsp`'s credential must never appear in
    /// its (and therefore `Route`'s) `Debug` output. Fails immediately if
    /// the manual `Debug` impl is reverted to `#[derive(Debug)]` (which
    /// would render `url` verbatim, userinfo included).
    #[test]
    fn route_debug_redacts_rtsp_credentials() {
        let route = Route {
            damage_policy: Default::default(),
            name: "cam1".into(),
            input: InputSpec::Rtsp {
                url: "rtsp://user:secretpass@host/s".into(),
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{route:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@host"), "debug: {debug}");
    }

    /// Same biting property, but through `Config`'s *derived* `Debug` — this
    /// proves the redaction is wired end-to-end (a route embedded in a
    /// config, as it always is at runtime) and not just on a bare `Route`.
    #[test]
    fn config_debug_redacts_route_credentials() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://user:secretpass@host/s".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("user"), "config debug leaked username");
        assert!(
            !debug.contains("secretpass"),
            "config debug leaked password"
        );
        assert!(debug.contains("***@host"));
    }

    /// A raw-RTP route's `Debug` must not dump the full SDP body verbatim
    /// (just its length) — keeps a route's `Debug`/log line short even when
    /// the SDP is large, mirroring the RTSP variant's "no giant blobs in
    /// logs" spirit even though the SDP itself carries no secret.
    #[test]
    fn route_debug_shows_sdp_length_not_full_body() {
        let long_sdp = "v=0\r\n".repeat(50);
        let route = Route {
            damage_policy: Default::default(),
            name: "cam-rtp".into(),
            input: InputSpec::Rtp {
                addr: "0.0.0.0:5004".into(),
                sdp: long_sdp.clone(),
                multicast_group: None,
                socket: Default::default(),
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{route:?}");
        assert!(!debug.contains(&long_sdp), "debug: {debug}");
        assert!(
            debug.contains(&long_sdp.len().to_string()),
            "debug: {debug}"
        );
    }

    // --- issue #663 "configurable `playlist_name`" ---

    fn cfg_with_one_route() -> Config {
        Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://host/stream".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        }
    }

    fn dashif_cfg(extra: &str) -> Result<Config> {
        let json = format!(
            r#"{{ "routes": [ {{ "name": "cam", "input": {{ "type": "dashif_ingest", "listen": "127.0.0.1:8081" {extra} }} }} ] }}"#
        );
        let cfg: Config = serde_json::from_str(&json).expect("parses");
        cfg.validate().map(|()| cfg)
    }

    /// DASH-IF ingest limits: defaults when omitted, the explicit values are
    /// kept, and each invalid value is rejected naming its field.
    #[test]
    fn dashif_ingest_limits_defaults_and_validation() {
        let cfg = dashif_cfg("").expect("defaults valid");
        let InputSpec::DashifIngest {
            auth,
            max_object_bytes,
            body_timeout_secs,
            publishing_point,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert!(auth.is_none() && max_object_bytes.is_none() && body_timeout_secs.is_none());
        assert_eq!(publishing_point, "/");

        let cfg = dashif_cfg(r#", "max_object_bytes": 1024, "body_timeout_secs": 0.5"#)
            .expect("explicit valid");
        let InputSpec::DashifIngest {
            max_object_bytes,
            body_timeout_secs,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert_eq!(*max_object_bytes, Some(1024));
        assert_eq!(*body_timeout_secs, Some(0.5));

        for (extra, field) in [
            (r#", "max_object_bytes": 0"#, "max_object_bytes"),
            (r#", "max_object_bytes": 1073741825"#, "max_object_bytes"),
            (r#", "body_timeout_secs": 0"#, "body_timeout_secs"),
            (r#", "body_timeout_secs": -1.0"#, "body_timeout_secs"),
        ] {
            match dashif_cfg(extra) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert!(f.name().ends_with(field), "{extra}: field {f}");
                }
                other => panic!("{extra}: expected ConfigInvalid, got {other:?}"),
            }
        }
        // The 1 GiB bound itself is allowed.
        dashif_cfg(r#", "max_object_bytes": 1073741824"#).expect("1 GiB allowed");
    }

    fn interface2_cfg(input_extra: &str, route_extra: &str) -> Result<Config> {
        let json = format!(
            r#"{{ "routes": [ {{ "name": "store", "input": {{ "type": "dashif_interface2", "listen": "127.0.0.1:8082" {input_extra} }} {route_extra} }} ] }}"#
        );
        let cfg: Config = serde_json::from_str(&json).expect("parses");
        cfg.validate().map(|()| cfg)
    }

    /// A `dashif_interface2` route has no outputs: the defaults are kept, an
    /// output is refused, and each bad limit names its field.
    #[test]
    fn dashif_interface2_input_defaults_and_validation() {
        let cfg = interface2_cfg("", r#", "outputs": []"#).expect("valid");
        let InputSpec::DashifInterface2 {
            publishing_point,
            on_full,
            max_stored_objects,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert_eq!(publishing_point, "/");
        assert_eq!(*on_full, Interface2StoreFull::EvictOldestMedia);
        assert_eq!(*max_stored_objects, None);
        assert_eq!(
            cfg.routes[0].input.open_ingest_listen(),
            Some("127.0.0.1:8082")
        );

        let cfg = interface2_cfg(r#", "on_full": "refuse""#, r#", "outputs": []"#).unwrap();
        let InputSpec::DashifInterface2 { on_full, .. } = &cfg.routes[0].input else {
            panic!("wrong input");
        };
        assert_eq!(
            on_full.policy(),
            dash_runtime::ingest::interface2::receiver::StoreFull::Refuse
        );
        assert_eq!(on_full.to_string(), "refuse");

        for (input_extra, route_extra, field) in [
            ("", "", ConfigField::RoutesOutputs),
            ("", r#", "outputs": ["llhls"]"#, ConfigField::RoutesOutputs),
            (
                r#", "max_stored_objects": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxStoredObjects,
            ),
            (
                r#", "max_stored_bytes": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxStoredBytes,
            ),
            (
                r#", "max_object_bytes": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxObjectBytes,
            ),
            (
                r#", "publishing_point": "x""#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputPublishingPoint,
            ),
        ] {
            match interface2_cfg(input_extra, route_extra) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert_eq!(f, field, "{input_extra} {route_extra}");
                }
                other => panic!("{input_extra} {route_extra}: got {other:?}"),
            }
        }
        let debug = format!(
            "{:?}",
            interface2_cfg("", r#", "outputs": []"#).unwrap().routes[0].input
        );
        assert!(debug.starts_with("DashifInterface2"), "{debug}");
    }

    /// Every other input still needs an output.
    #[test]
    fn an_ordinary_route_still_needs_an_output() {
        let json = r#"{ "routes": [ { "name": "cam", "input": { "type": "dashif_ingest", "listen": "127.0.0.1:8081" }, "outputs": [] } ] }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            cfg.validate(),
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                ..
            })
        ));
    }

    /// A `dashif_push` output is checked by the engine's own rules at
    /// config time.
    #[test]
    fn dashif_push_output_is_validated() {
        let cfg_with = |output: &str| -> Result<Config> {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "cam", "input": {{ "type": "dashif_ingest", "listen": "127.0.0.1:8081" }}, "outputs": ["llhls", {output}] }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).expect("parses");
            cfg.validate().map(|()| cfg)
        };
        let cfg =
            cfg_with(r#"{ "dashif_push": { "url": "http://rx/live", "delete_after_secs": 10 } }"#)
                .expect("valid");
        assert!(cfg.routes[0].outputs[1].is_push());
        for (output, field) in [
            (
                r#"{ "dashif_push": { "url": "not a url" } }"#,
                ConfigField::RoutesOutputsUrl,
            ),
            (
                r#"{ "dashif_push": { "url": "rtmp://rx/live" } }"#,
                ConfigField::RoutesOutputsUrl,
            ),
            (
                r#"{ "dashif_push": { "url": "http://rx/live", "playlist_name": "a/b" } }"#,
                ConfigField::RoutesOutputsPlaylistName,
            ),
            (
                r#"{ "dashif_push": { "url": "http://rx/live", "delete_after_secs": -1 } }"#,
                ConfigField::RoutesOutputsDeleteAfterSecs,
            ),
        ] {
            match cfg_with(output) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert_eq!(f, field, "{output}")
                }
                other => panic!("{output}: got {other:?}"),
            }
        }
    }

    /// Review m10: a body deadline `Duration` cannot hold is a config error,
    /// not a panic when the route starts.
    #[test]
    fn dashif_body_timeout_out_of_duration_range_is_refused() {
        match dashif_cfg(r#", "body_timeout_secs": 1e300"#) {
            Err(MultimuxError::ConfigInvalid { field, .. }) => {
                assert_eq!(field, ConfigField::RoutesInputBodyTimeoutSecs);
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// Characterization (#4538): each malformed publishing point is refused
    /// naming the field.
    #[test]
    fn dashif_ingest_publishing_point_is_validated() {
        for point in ["live", "/live?x=1", "/a//b"] {
            match dashif_cfg(&format!(r#", "publishing_point": "{point}""#)) {
                Err(MultimuxError::ConfigInvalid { field, .. }) => {
                    assert_eq!(field, ConfigField::RoutesInputPublishingPoint, "{point}");
                }
                other => panic!("{point}: expected ConfigInvalid, got {other:?}"),
            }
        }
        dashif_cfg(r#", "publishing_point": "/live""#).expect("valid point");
    }

    /// The route's `Debug` never prints an ingest credential.
    #[test]
    fn dashif_ingest_debug_redacts_the_auth_secret() {
        let cfg = dashif_cfg(
            r#", "auth": { "scheme": "basic", "username": "alice", "password": "hunter2-secret" }"#,
        )
        .expect("valid");
        let shown = format!("{:?}", cfg.routes[0].input);
        assert!(!shown.contains("hunter2-secret"), "{shown}");
    }

    #[test]
    fn playlist_name_defaults_to_media_m3u8_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.playlist_name, "media.m3u8");
        cfg.validate().unwrap();
    }

    #[test]
    fn playlist_name_parses_from_json() {
        let json = r#"{
            "playlist_name": "index.m3u8",
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.playlist_name, "index.m3u8");
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_empty_playlist_name() {
        let cfg = Config {
            playlist_name: String::new(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_without_m3u8_suffix() {
        let cfg = Config {
            playlist_name: "media.mpd".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_with_slash() {
        let cfg = Config {
            playlist_name: "sub/media.m3u8".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_master_m3u8_collision() {
        let cfg = Config {
            playlist_name: "master.m3u8".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_iframe_m3u8_collision() {
        let cfg = Config {
            playlist_name: "iframe.m3u8".into(),
            ..cfg_with_one_route()
        };
        match cfg.validate() {
            Err(MultimuxError::ConfigInvalid { field, reason }) => {
                assert_eq!(field.name(), "playlist_name");
                assert!(reason.contains("iframe.m3u8"), "reason: {reason}");
            }
            other => panic!("expected the playlist_name collision error, got {other:?}"),
        }
    }

    #[test]
    fn validate_accepts_a_valid_non_default_playlist_name() {
        let cfg = Config {
            playlist_name: "index.m3u8".into(),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    // --- issue #663 "shared output auth" ---

    #[test]
    fn output_auth_defaults_to_none_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(cfg.output_auth.is_none());
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_basic() {
        let json = r#"{
            "output_auth": { "scheme": "basic", "username": "admin", "password": "hunter2" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Basic { username, password }) => {
                assert_eq!(username, "admin");
                assert_eq!(password, "hunter2");
            }
            other => panic!("expected Some(OutputAuthSpec::Basic), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_digest() {
        let json = r#"{
            "output_auth": { "scheme": "digest", "username": "admin", "password": "hunter2" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            &cfg.output_auth,
            Some(OutputAuthSpec::Digest { .. })
        ));
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_bearer() {
        let json = r#"{
            "output_auth": { "scheme": "bearer", "token": "tok123" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Bearer { token }) => assert_eq!(token, "tok123"),
            other => panic!("expected Some(OutputAuthSpec::Bearer), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Issue #663 extensibility wave part 1: the `forwarded` scheme parses
    /// with explicit header names.
    #[test]
    fn output_auth_parses_forwarded() {
        let json = r#"{
            "output_auth": {
                "scheme": "forwarded",
                "user_header": "X-Auth-User",
                "forwarded_for_header": "X-Real-IP"
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                ..
            }) => {
                assert_eq!(user_header, "X-Auth-User");
                assert_eq!(forwarded_for_header.as_deref(), Some("X-Real-IP"));
            }
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Omitting `user_header`/`forwarded_for_header` defaults to
    /// `X-Forwarded-User`/`Some("X-Forwarded-For")`.
    #[test]
    fn output_auth_forwarded_defaults_headers_when_omitted() {
        let json = r#"{
            "output_auth": { "scheme": "forwarded" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                ..
            }) => {
                assert_eq!(user_header, "X-Forwarded-User");
                assert_eq!(forwarded_for_header.as_deref(), Some("X-Forwarded-For"));
            }
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `forwarded_for_header: null` explicitly disables reading it at all.
    #[test]
    fn output_auth_forwarded_for_header_can_be_disabled() {
        let json = r#"{
            "output_auth": {
                "scheme": "forwarded",
                "forwarded_for_header": null
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                forwarded_for_header,
                ..
            }) => assert_eq!(*forwarded_for_header, None),
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_forwarded_trusted_proxies_parse_and_validate() {
        let json = |list: &str| {
            format!(
                r#"{{
                "output_auth": {{ "scheme": "forwarded", "trusted_proxies": {list} }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#
            )
        };
        let ok: Config = serde_json::from_str(&json(r#"["10.0.0.0/8", "::1"]"#)).unwrap();
        ok.validate().unwrap();
        for bad in ["[]", r#"["not-an-ip"]"#, r#"["10.0.0.0/40"]"#] {
            let cfg: Config = serde_json::from_str(&json(bad)).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid {
                        field: ConfigField::OutputAuthTrustedProxies,
                        ..
                    })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn validate_rejects_blank_bearer_tokens() {
        for blank in ["", "   ", "\t"] {
            let output = Config {
                output_auth: Some(OutputAuthSpec::Bearer {
                    token: blank.into(),
                }),
                ..cfg_with_one_route()
            };
            assert!(
                matches!(
                    output.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid {
                        field: ConfigField::OutputAuthToken,
                        ..
                    })
                ),
                "{blank:?}"
            );
            assert!(
                validate_auth(&Some(AuthSpec::Bearer {
                    bearer_token: blank.into()
                }))
                .is_err(),
                "{blank:?}"
            );
        }
    }

    #[test]
    fn validate_rejects_output_auth_forwarded_empty_user_header() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Forwarded {
                user_header: String::new(),
                forwarded_for_header: None,
                trusted_proxies: None,
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_output_auth_forwarded_empty_forwarded_for_header() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Forwarded {
                user_header: "X-Forwarded-User".into(),
                forwarded_for_header: Some(String::new()),
                trusted_proxies: None,
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn output_auth_rejects_unknown_scheme() {
        let json = r#"{
            "output_auth": { "scheme": "hmac", "username": "admin", "password": "p" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown output_auth scheme must be rejected"
        );
    }

    #[test]
    fn validate_rejects_output_auth_empty_username() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Basic {
                username: String::new(),
                password: "p".into(),
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_output_auth_empty_bearer_token() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Bearer {
                token: String::new(),
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_accepts_output_auth_empty_password() {
        // Mirrors AuthSpec's own "empty password is allowed" rule.
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Basic {
                username: "admin".into(),
                password: String::new(),
            }),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_spec_build_verifier_preserves_scheme_exactly() {
        // Unlike `AuthSpec::to_credentials` (which always builds a `Digest`
        // value regardless of what the caller intends, since the *client*
        // answers whichever scheme the server's challenge asks for),
        // `OutputAuthSpec` is the *server* side: it must issue the challenge
        // for the scheme actually configured, so `Basic` must produce a
        // `Verifier` whose challenge is `Basic`, not `Digest` — checked via
        // `Verifier::challenge`'s scheme-distinguishing prefix (the same
        // thing `crate::origin`'s output-auth gate sends on a `401`).
        let basic = OutputAuthSpec::Basic {
            username: "admin".into(),
            password: "p".into(),
        };
        assert!(
            basic
                .build_verifier("realm")
                .expect("verifier")
                .challenge()
                .starts_with("Basic ")
        );

        let digest = OutputAuthSpec::Digest {
            username: "admin".into(),
            password: "p".into(),
        };
        assert!(
            digest
                .build_verifier("realm")
                .expect("verifier")
                .challenge()
                .starts_with("Digest ")
        );

        let bearer = OutputAuthSpec::Bearer {
            token: "tok".into(),
        };
        assert_eq!(
            bearer
                .build_verifier("realm")
                .expect("verifier")
                .challenge(),
            "Bearer"
        );

        let forwarded = OutputAuthSpec::Forwarded {
            user_header: "X-Forwarded-User".into(),
            forwarded_for_header: Some("X-Forwarded-For".into()),
            trusted_proxies: None,
        };
        assert_eq!(
            forwarded
                .build_verifier("realm")
                .expect("verifier")
                .challenge(),
            "Forwarded"
        );
    }

    /// Biting test: `OutputAuthSpec`'s `Debug` must never render the
    /// password/token verbatim.
    #[test]
    fn output_auth_spec_debug_redacts_secret() {
        let basic = OutputAuthSpec::Basic {
            username: "admin".into(),
            password: "supersecretpass".into(),
        };
        let debug = format!("{basic:?}");
        assert!(debug.contains("admin"), "username may render: {debug}");
        assert!(!debug.contains("supersecretpass"), "debug: {debug}");

        let bearer = OutputAuthSpec::Bearer {
            token: "supersecrettoken".into(),
        };
        let debug = format!("{bearer:?}");
        assert!(!debug.contains("supersecrettoken"), "debug: {debug}");
    }

    /// `Forwarded` carries no secret, so its header names render plainly —
    /// still worth a biting test that `Debug` doesn't panic and does name
    /// both fields.
    #[test]
    fn output_auth_spec_forwarded_debug_shows_header_names() {
        let forwarded = OutputAuthSpec::Forwarded {
            user_header: "X-Forwarded-User".into(),
            forwarded_for_header: Some("X-Forwarded-For".into()),
            trusted_proxies: None,
        };
        let debug = format!("{forwarded:?}");
        assert!(debug.contains("X-Forwarded-User"), "debug: {debug}");
        assert!(debug.contains("X-Forwarded-For"), "debug: {debug}");
    }

    // --- issue #747 "signed-URL output auth" ---

    fn valid_signed_url_key() -> String {
        "01234567890123456789012345678901".to_string() // 32 bytes
    }

    #[test]
    fn output_auth_parses_signed_url() {
        let json = format!(
            r#"{{
                "output_auth": {{
                    "scheme": "signed_url",
                    "keys": [{{ "kid": "key-1", "secret": "{}" }}]
                }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#,
            valid_signed_url_key()
        );
        let cfg: Config = serde_json::from_str(&json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::SignedUrl { keys }) => {
                assert_eq!(keys.len(), 1);
                assert_eq!(keys[0].kid, "key-1");
                assert_eq!(keys[0].secret, valid_signed_url_key());
            }
            other => panic!("expected Some(OutputAuthSpec::SignedUrl), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_signed_url_with_multiple_keys_for_rotation() {
        let json = format!(
            r#"{{
                "output_auth": {{
                    "scheme": "signed_url",
                    "keys": [
                        {{ "kid": "old", "secret": "{}" }},
                        {{ "kid": "new", "secret": "{}" }}
                    ]
                }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#,
            valid_signed_url_key(),
            "abcdefghijabcdefghijabcdefghij01"
        );
        let cfg: Config = serde_json::from_str(&json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::SignedUrl { keys }) => assert_eq!(keys.len(), 2),
            other => panic!("expected Some(OutputAuthSpec::SignedUrl), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_output_auth_signed_url_empty_keys() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl { keys: vec![] }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_output_auth_signed_url_empty_kid() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: String::new(),
                    secret: valid_signed_url_key(),
                }],
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    /// Biting test: the 32-byte minimum secret length is enforced at
    /// config-validate time, not silently accepted or deferred to a
    /// per-request failure.
    #[test]
    fn validate_rejects_output_auth_signed_url_secret_too_short() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: "key-1".into(),
                    secret: "too-short".into(),
                }],
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_accepts_output_auth_signed_url_secret_exactly_min_len() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: "key-1".into(),
                    secret: valid_signed_url_key(),
                }],
            }),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    /// `build_verifier` produces a `SignedUrl`-scheme `Verifier` (bare
    /// scheme-name challenge, same as `Forwarded`) once `validate()` has
    /// already guaranteed every secret meets the minimum length.
    #[test]
    fn output_auth_spec_signed_url_build_verifier_produces_signed_url_scheme() {
        let spec = OutputAuthSpec::SignedUrl {
            keys: vec![SignedUrlKeySpec {
                kid: "key-1".into(),
                secret: valid_signed_url_key(),
            }],
        };
        spec.validate().unwrap();
        assert_eq!(
            spec.build_verifier("realm").expect("verifier").challenge(),
            "SignedUrl"
        );
    }

    /// Biting test: `OutputAuthSpec::SignedUrl`'s `Debug` must show `kid`s
    /// but never render a `secret`.
    #[test]
    fn output_auth_spec_signed_url_debug_redacts_secret() {
        let spec = OutputAuthSpec::SignedUrl {
            keys: vec![SignedUrlKeySpec {
                kid: "key-1".into(),
                secret: valid_signed_url_key(),
            }],
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("key-1"), "kid should render: {debug}");
        assert!(
            !debug.contains(&valid_signed_url_key()),
            "secret leaked: {debug}"
        );
    }

    // --- issue #663 external scheme plugin registry: `Custom` variants ---

    /// `InputSpec::Custom` deserializes with the right `type_tag`/`params`,
    /// and always validates (the registry checks `params` at build time, not
    /// `Config::validate`).
    #[test]
    fn input_spec_custom_deserializes_with_type_tag_and_params() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-custom",
                    "input": {
                        "type": "custom",
                        "type_tag": "webrtc",
                        "params": { "offer_url": "https://example/offer" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Custom { type_tag, params } => {
                assert_eq!(type_tag, "webrtc");
                assert_eq!(
                    params.get("offer_url").and_then(|v| v.as_str()),
                    Some("https://example/offer")
                );
            }
            other => panic!("expected InputSpec::Custom, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `InputSpec::Custom`'s `params` defaults to `null` when omitted.
    #[test]
    fn input_spec_custom_params_defaults_to_null_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam-custom", "input": { "type": "custom", "type_tag": "webrtc" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Custom { params, .. } => assert!(params.is_null()),
            other => panic!("expected InputSpec::Custom, got {other:?}"),
        }
    }

    /// Biting test: `InputSpec::Custom`'s `Debug` must show `type_tag` but
    /// never render `params` (which may hold an external scheme's
    /// credentials) — checked with a secret planted in `params`.
    #[test]
    fn input_spec_custom_debug_redacts_params() {
        let spec = InputSpec::Custom {
            type_tag: "webrtc".into(),
            params: serde_json::json!({ "password": "s3cret" }),
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("webrtc"), "type_tag may render: {debug}");
        assert!(!debug.contains("s3cret"), "debug leaked params: {debug}");
    }

    /// `OutputAuthSpec::Custom` deserializes with the right `type_tag`/
    /// `params`, and always validates.
    #[test]
    fn output_auth_spec_custom_deserializes_with_type_tag_and_params() {
        let json = r#"{
            "output_auth": {
                "scheme": "custom",
                "type_tag": "hmac",
                "params": { "key_id": "abc" }
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Custom { type_tag, params }) => {
                assert_eq!(type_tag, "hmac");
                assert_eq!(params.get("key_id").and_then(|v| v.as_str()), Some("abc"));
            }
            other => panic!("expected Some(OutputAuthSpec::Custom), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Biting test: `OutputAuthSpec::Custom`'s `Debug` must show `type_tag`
    /// but never render `params`.
    #[test]
    fn output_auth_spec_custom_debug_redacts_params() {
        let spec = OutputAuthSpec::Custom {
            type_tag: "hmac".into(),
            params: serde_json::json!({ "shared_secret": "topsecret" }),
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("hmac"), "type_tag may render: {debug}");
        assert!(!debug.contains("topsecret"), "debug leaked params: {debug}");
    }

    /// `OutputAuthSpec::Custom`'s `build_verifier` is never called by
    /// production code (`crate::Server` resolves it via
    /// the registry first) — documented via `#[should_panic]` so a future
    /// refactor that accidentally routes a `Custom` value into
    /// `build_verifier` fails loudly instead of silently misbehaving.
    #[test]
    #[should_panic(expected = "SchemeRegistry")]
    fn output_auth_spec_custom_build_verifier_is_unreachable() {
        let spec = OutputAuthSpec::Custom {
            type_tag: "hmac".into(),
            params: serde_json::Value::Null,
        };
        let _ = spec.build_verifier("realm");
    }

    // --- issue #739 review: caller `remote` accepts a hostname ---

    fn srt_input(listen: Option<&str>, remote: Option<&str>) -> InputSpec {
        InputSpec::Srt {
            encryption: Default::default(),
            socket: UdpSocketSpec::default(),
            listen: listen.map(str::to_string),
            remote: remote.map(str::to_string),
            stream_id: None,
            latency: None,
        }
    }

    /// A caller-mode `remote` naming a hostname (not a literal `SocketAddr`)
    /// must pass `validate()` — `SrtSocket::connect` resolves it via
    /// `ToSocketAddrs`/DNS, exactly like the `InputSpec::Srt` doc's own
    /// `"remote-host:9000"` example, so rejecting it here would make that
    /// documented example itself invalid.
    #[test]
    fn srt_caller_remote_accepts_a_hostname() {
        let input = srt_input(None, Some("example.com:9000"));
        input.validate().expect("hostname remote must validate");
    }

    /// A literal `SocketAddr` `remote` (the strict shape) must also still
    /// validate — the looser host:port check must not regress the existing
    /// IP:port case.
    #[test]
    fn srt_caller_remote_accepts_a_literal_socket_addr() {
        let input = srt_input(None, Some("127.0.0.1:9000"));
        input
            .validate()
            .expect("literal socket addr remote must validate");
    }

    /// The `url`-crate host:port check must reject the shapes its OWN parser is
    /// looser about than the old `rsplit_once(':')` + `u16` parse: a path, a
    /// query, a fragment, and a userinfo prefix after/before the authority.
    /// (I10: adopting `url` silently accepted `host:9000/path` etc.)
    #[test]
    fn srt_caller_remote_rejects_a_non_bare_host_port() {
        for bad in [
            "host:9000/path",
            "host:9000/path/", // trailing slash normalised to a path
            "user@host:9000",
            "user:pass@host:9000",
            "host:9000?x=1",
            "host:9000#frag",
        ] {
            let input = srt_input(None, Some(bad));
            assert!(
                input.validate().is_err(),
                "{bad:?} must be rejected as not a bare host:port"
            );
        }
        // The bare forms still pass.
        for ok in ["example.com:9000", "127.0.0.1:9000", "[::1]:9000"] {
            srt_input(None, Some(ok))
                .validate()
                .unwrap_or_else(|e| panic!("{ok:?} must validate: {e:?}"));
        }
    }

    /// A `remote` with no `:port` at all must fail `validate()`, and the
    /// error's `field` must name `remote` (issue #739 review: the field was
    /// previously hardcoded to `"...listen"` even when `remote` is the
    /// branch that actually failed).
    #[test]
    fn srt_caller_remote_without_port_fails_with_remote_field() {
        let input = srt_input(None, Some("nonsense"));
        let err = input.validate().expect_err("remote with no port must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(
                    field,
                    ConfigField::RoutesInputRemote,
                    "field must name remote, got {err:?}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// A `remote` with an empty host (`":9000"`) must also fail, still
    /// against the `remote` field.
    #[test]
    fn srt_caller_remote_with_empty_host_fails_with_remote_field() {
        let input = srt_input(None, Some(":9000"));
        let err = input
            .validate()
            .expect_err("remote with empty host must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.remote");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// A `remote` with a non-numeric port must fail against the `remote`
    /// field too.
    #[test]
    fn srt_caller_remote_with_non_numeric_port_fails_with_remote_field() {
        let input = srt_input(None, Some("example.com:notaport"));
        let err = input
            .validate()
            .expect_err("remote with a non-numeric port must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.remote");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// Listener-mode `listen` keeps the strict `SocketAddr` validator — a
    /// bind address is never resolved via DNS, so a hostname there must
    /// still be rejected (unlike `remote`), against the `listen` field.
    #[test]
    fn srt_listener_listen_rejects_a_hostname() {
        let input = srt_input(Some("example.com:9000"), None);
        let err = input
            .validate()
            .expect_err("hostname listen address must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.listen");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    // --- issue #748 WP5: the file input is the whole feature now ---

    /// A `File` route input parses with its path, and `loop` defaults to
    /// `true` when omitted.
    #[test]
    fn file_input_parses_with_loop_defaulting_to_true() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "/media/slate.ts" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        match &cfg.routes[0].input {
            InputSpec::File { path, loop_file } => {
                assert_eq!(path, "/media/slate.ts");
                assert!(*loop_file, "loop must default to true when omitted");
            }
            other => panic!("expected InputSpec::File, got {other:?}"),
        }
    }

    /// `loop: false` on a `File` input is honored (not silently left at the
    /// default), and the `Debug` arm renders the path without redacting it.
    #[test]
    fn file_input_loop_false_is_honored_and_debug_shows_path() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "/media/slate.ts", "loop": false } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        match &cfg.routes[0].input {
            InputSpec::File { path, loop_file } => {
                assert_eq!(path, "/media/slate.ts");
                assert!(!*loop_file, "loop: false must be honored");
            }
            other => panic!("expected InputSpec::File, got {other:?}"),
        }
        let debug = format!("{:?}", cfg.routes[0].input);
        assert!(
            debug.contains("/media/slate.ts"),
            "the path is not a credential and must render: {debug}"
        );
    }

    /// An empty `path` on a `File` input is rejected at validate time — it is
    /// always invalid and would otherwise spin the route's supervisor retrying
    /// the same empty path forever.
    #[test]
    fn file_input_rejects_empty_path() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("empty file path must fail validation");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.path");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    #[test]
    fn program_date_time_rejects_unknown_variant() {
        let err = serde_json::from_str::<Config>(r#"{"program_date_time":"bogus"}"#)
            .expect_err("unknown variant must be rejected");
        let msg = err.to_string();
        // serde's derived error does not repeat the field name; it does
        // name the bad value and the valid variants.
        assert!(msg.contains("bogus"), "bad value missing: {msg}");
        assert!(msg.contains("arrival"), "valid variant missing: {msg}");
        assert!(msg.contains("off"), "valid variant missing: {msg}");
    }
    /// The part target loads from the documented `part_target_ms` key in whole
    /// milliseconds, not a `Duration` struct.
    #[test]
    fn the_part_target_key_is_whole_milliseconds() {
        let cfg: Config = serde_json::from_str(r#"{"part_target_ms": 1500}"#).expect("parses");
        assert_eq!(cfg.part_target, Duration::from_secs(3) / 2);
        let missing: Config = serde_json::from_str("{}").expect("defaults");
        assert_eq!(missing.part_target, Config::default().part_target);
    }

    /// A temporary, existing root for the `admin.allowed_roots` tests.
    fn allowed_roots_dir(tag: &str) -> test_fixtures::process::Scratch {
        test_fixtures::process::scratch_dir(&format!("multimux-allowed-roots-{tag}"))
    }

    fn confined_config(root: &std::path::Path, input: &str) -> Config {
        let json = format!(
            r#"{{
                "routes": [ {{ "name": "cam", "input": {input}, "outputs": [ "llhls" ] }} ],
                "admin": {{
                    "bind": "127.0.0.1:1",
                    "auth": {{ "scheme": "bearer", "token": "t" }},
                    "allowed_roots": ["{}"]
                }}
            }}"#,
            root.display()
        );
        serde_json::from_str(&json).expect("parses")
    }

    /// `admin.allowed_roots` confines a `File` input path: inside is accepted,
    /// outside is rejected with the path field named (audit 20 finding 64 —
    /// an admin-created route could otherwise read any local file).
    /// MUTATION VERIFIED: with no confinement check the outside path
    /// validates and this fails.
    #[test]
    fn admin_allowed_roots_confines_a_file_input_path() {
        fn field_of(err: &MultimuxError) -> ConfigField {
            match err {
                MultimuxError::ConfigInvalid { field, .. } => *field,
                other => panic!("not a ConfigInvalid: {other}"),
            }
        }

        let root = allowed_roots_dir("file");
        let inside = root.join("clip.ts");
        std::fs::write(&inside, b"x").expect("inside file");
        confined_config(
            &root,
            &format!(r#"{{ "type": "file", "path": "{}" }}"#, inside.display()),
        )
        .validate()
        .expect("a path inside the root is accepted");

        let outside_dir = test_fixtures::process::scratch_dir("multimux-outside-clip");
        let outside = outside_dir.join("clip.ts");
        std::fs::write(&outside, b"x").expect("outside file");
        let err = confined_config(
            &root,
            &format!(r#"{{ "type": "file", "path": "{}" }}"#, outside.display()),
        )
        .validate()
        .expect_err("a path outside the root is rejected");
        assert_eq!(field_of(&err), ConfigField::RoutesInputPath, "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The same confinement covers an `@path` SDP reference and an enabled
    /// DVR `archive_root`.
    #[test]
    fn admin_allowed_roots_confines_sdp_and_archive_paths() {
        fn field_of(err: &MultimuxError) -> ConfigField {
            match err {
                MultimuxError::ConfigInvalid { field, .. } => *field,
                other => panic!("not a ConfigInvalid: {other}"),
            }
        }

        let root = allowed_roots_dir("sdp-archive");
        let outside = test_fixtures::process::scratch_dir("multimux-outside-root");
        let err = confined_config(
            &root,
            &format!(
                r#"{{ "type": "rtp", "addr": "127.0.0.1:5004", "sdp": "@{}" }}"#,
                outside.join("stream.sdp").display()
            ),
        )
        .validate()
        .expect_err("an SDP path outside the root is rejected");
        assert_eq!(field_of(&err), ConfigField::RoutesInputSdp, "{err}");

        let mut cfg = confined_config(&root, r#"{ "type": "rtsp", "url": "rtsp://host/s" }"#);
        cfg.routes[0].dvr = crate::dvr::DvrConfig {
            enabled: true,
            archive_root: outside.join("archive").display().to_string(),
            retention_periods: 1,
            period_duration_secs: 3600,
            ..crate::dvr::DvrConfig::default()
        };
        let err = cfg
            .validate()
            .expect_err("an archive root outside the allowed roots is rejected");
        assert_eq!(field_of(&err), ConfigField::ArchiveRoot, "{err}");

        cfg.routes[0].dvr.archive_root = root.join("archive").display().to_string();
        cfg.validate().expect("an archive root inside is accepted");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What is missing inside a root (a disk that is not mounted) is the
    /// route's own trouble; only a path that leads outside is a mistake
    /// (#5225).
    #[cfg(unix)]
    #[test]
    fn admin_allowed_roots_accept_a_missing_directory_and_follow_dead_links() {
        let root = allowed_roots_dir("missing");
        let outside = test_fixtures::process::scratch_dir("multimux-missing-outside");
        let link = |name: &str, target: std::path::PathBuf| {
            std::os::unix::fs::symlink(target, root.join(name)).expect("link");
        };
        link("in", root.join("disk/media"));
        link("out", outside.join("disk/media"));
        link("loop", root.join("loop"));
        std::fs::write(root.join("file"), b"x").expect("file");
        for (path, accepted) in [
            ("disk/media/clip.ts", true),
            ("in/clip.ts", true),
            ("in", true),
            ("file/clip.ts", true),
            ("out/clip.ts", false),
            ("out", false),
            ("loop/clip.ts", false),
            ("disk/../../clip.ts", false),
        ] {
            let input = format!(
                r#"{{ "type": "file", "path": "{}" }}"#,
                root.join(path).display()
            );
            let checked = confined_config(&root, &input).validate();
            assert_eq!(checked.is_ok(), accepted, "{path}: {checked:?}");
        }
    }

    /// A configured `allowed_roots` entry that does not exist is a config
    /// error rather than a silently useless constraint.
    #[test]
    fn admin_allowed_roots_must_exist() {
        let parent = test_fixtures::process::scratch_dir("multimux-no-such-allowed-root");
        let missing = parent.join("absent");
        let cfg = confined_config(&missing, r#"{ "type": "rtsp", "url": "rtsp://host/s" }"#);
        let err = cfg.validate().expect_err("a missing root is rejected");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field, ConfigField::AdminAllowedRoots);
            }
            other => panic!("not a ConfigInvalid: {other}"),
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod pinned_limits {
    use super::super::*;

    fn route_named(name: &str) -> Route {
        Route {
            damage_policy: Default::default(),
            name: name.into(),
            input: InputSpec::Rtsp {
                url: "rtsp://a".into(),
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }
    }

    fn route_with_outputs(outputs: Vec<OutputKind>) -> Route {
        Route {
            damage_policy: Default::default(),
            outputs,
            ..route_named("cam")
        }
    }

    fn valid_config() -> Config {
        Config {
            routes: vec![route_named("cam")],
            ..Config::default()
        }
    }

    fn is_invalid(result: Result<()>, expected: ConfigField) -> bool {
        matches!(result, Err(MultimuxError::ConfigInvalid { field, .. }) if field == expected)
    }

    fn enabled_dvr(root: &str) -> DvrConfig {
        DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.into())
            .with_retention_periods(2)
    }

    /// #3666: an enabled DVR with no archive root is a route config error naming
    /// `routes.dvr`; a fully specified one validates.
    #[test]
    fn validate_dvr_rejects_an_enabled_dvr_without_an_archive_root() {
        let mut route = route_named("cam");
        route.dvr = enabled_dvr("");
        assert!(is_invalid(route.validate_dvr(), ConfigField::RoutesDvr));
        route.dvr = enabled_dvr("/var/archive");
        route.validate_dvr().expect("valid enabled dvr");
        route.dvr = DvrConfig::default();
        route.validate_dvr().expect("disabled dvr");
    }

    /// #3950: a non-default program archives into `<route>@<program_number>`.
    /// `@` is not a route-name character, so no route can be named like
    /// another route's program archive, and a DVR route name leaves room for
    /// the longest `program_number`.
    #[test]
    fn a_program_archive_name_can_never_be_a_route_name() {
        let derived =
            crate::dvr::program_archive_name("news", crate::dvr::ProgramArchive::Program(1538))
                .expect("program archive name");
        assert_eq!(derived.as_str(), "news@1538");
        let err = route_named("news@1538")
            .validate_standalone("media.m3u8")
            .expect_err("a route named like a program archive");
        assert!(is_invalid(Err(err), ConfigField::RoutesName));

        assert_eq!(crate::dvr::MAX_DVR_ROUTE_NAME_LEN, 249);
        let mut route = route_named(&"a".repeat(crate::dvr::MAX_DVR_ROUTE_NAME_LEN));
        route.dvr = enabled_dvr("/var/archive");
        route.validate_dvr().expect("at the DVR limit");
        let longest = crate::dvr::program_archive_name(
            &route.name,
            crate::dvr::ProgramArchive::Program(u16::MAX),
        )
        .expect("the longest program archive name is valid");
        assert_eq!(longest.as_str().len(), 255);
        route.name.push('a');
        assert!(is_invalid(route.validate_dvr(), ConfigField::RoutesName));
        route.dvr = DvrConfig::default();
        route.validate_dvr().expect("no DVR, no archive name limit");
    }

    /// #3667: a route name of exactly `MAX_ROUTE_NAME_LEN` bytes is accepted,
    /// one byte more is refused.
    #[test]
    fn route_name_length_boundary() {
        route_named(&"a".repeat(MAX_ROUTE_NAME_LEN))
            .validate_standalone("media.m3u8")
            .expect("at the limit");
        assert!(is_invalid(
            route_named(&"a".repeat(MAX_ROUTE_NAME_LEN + 1)).validate_standalone("media.m3u8"),
            ConfigField::RoutesName
        ));
        assert_eq!(MAX_ROUTE_NAME_LEN, 255);
    }

    /// #3667: `declared_bandwidth_bps` accepts 1..=u32::MAX only.
    #[test]
    fn declared_bandwidth_boundaries() {
        let check = |bps| {
            let mut r = route_named("cam");
            r.declared_bandwidth_bps = bps;
            r.validate_standalone("media.m3u8")
        };
        check(None).expect("unset");
        assert!(is_invalid(
            check(Some(0)),
            ConfigField::RoutesDeclaredBandwidthBps
        ));
        check(Some(1)).expect("1");
        check(Some(u64::from(u32::MAX))).expect("u32::MAX");
        assert!(is_invalid(
            check(Some(u64::from(u32::MAX) + 1)),
            ConfigField::RoutesDeclaredBandwidthBps
        ));
    }

    /// #3667: ingest timeouts and the concurrency queue accept exactly
    /// `max_timeout()` and refuse a nanosecond more; zero is refused.
    #[test]
    fn timeout_boundaries() {
        assert_eq!(MAX_TIMEOUT_SECS, 86_400.0);
        let over = max_timeout() + Duration::from_nanos(1);

        let mut cfg = valid_config();
        cfg.ingest_connect_timeout = max_timeout();
        cfg.validate().expect("connect timeout at the limit");
        cfg.ingest_connect_timeout = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestConnectTimeoutSecs
        ));
        cfg.ingest_connect_timeout = Duration::ZERO;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestConnectTimeoutSecs
        ));

        let mut cfg = valid_config();
        cfg.ingest_read_timeout = max_timeout();
        cfg.validate().expect("read timeout at the limit");
        cfg.ingest_read_timeout = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestReadTimeoutSecs
        ));

        let mut cfg = valid_config();
        cfg.concurrency_queue = max_timeout();
        cfg.validate().expect("queue timeout at the limit");
        cfg.concurrency_queue = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::ConcurrencyQueueTimeoutSecs
        ));
        cfg.concurrency_queue = Duration::ZERO;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::ConcurrencyQueueTimeoutSecs
        ));
    }

    /// #3667: a push reconnect backoff cap of exactly 86_400 s is accepted,
    /// 86_401 s is refused.
    #[test]
    fn reconnect_backoff_cap_boundary() {
        let policy = |cap_secs| {
            ReconnectPolicy::doubling(
                Duration::from_secs(1),
                Duration::from_secs(cap_secs),
                broadcast_net::backoff::RetryLimit::Forever,
            )
        };
        validate_push_reconnect(&policy(86_400)).expect("24 h");
        assert!(is_invalid(
            validate_push_reconnect(&policy(86_401)),
            ConfigField::RoutesOutputsReconnectBackoffCap
        ));
    }

    fn rendition(uri: &str) -> hls_runtime::server::AudioRenditionDecl {
        hls_runtime::server::AudioRenditionDecl {
            group_id: "aac".into(),
            name: uri.into(),
            language: "en".into(),
            default: false,
            autoselect: true,
            channels: Some("2".into()),
            uri: uri.into(),
            characteristics: Vec::new(),
        }
    }

    fn split_audio_route(uris: &[&str]) -> Route {
        let mut r = route_named("cam");
        r.audio_renditions = uris.iter().map(|u| rendition(u)).collect();
        r.audio_rendition_sources = (0..uris.len() as u32)
            .map(transmux::audio_profile::AudioTrackSelector::Index)
            .collect();
        r
    }

    /// #3668: every unsafe or reserved audio rendition uri is refused with the
    /// split-audio field; a plain relative path is accepted.
    #[test]
    fn audio_rendition_uri_safety() {
        let check = |uris: &[&str]| split_audio_route(uris).validate_standalone("media.m3u8");
        check(&["en/audio.m3u8"]).expect("plain relative uri");
        check(&["en/audio.m3u8", "de/audio.m3u8"]).expect("two unique uris");
        for bad in [
            "/abs",
            "../x",
            "a/../b",
            "a//b",
            "./a",
            "master.m3u8",
            "iframe.m3u8",
            "media.m3u8",
        ] {
            assert!(
                is_invalid(check(&[bad]), ConfigField::AudioRenditionSources),
                "{bad:?}"
            );
        }
        assert!(is_invalid(
            check(&["a.m3u8", "a.m3u8"]),
            ConfigField::AudioRenditionSources
        ));
    }

    /// #3668: a selector count differing from the rendition count, a non-llhls
    /// output and a repeated selector are each refused.
    #[test]
    fn audio_rendition_selector_shape() {
        let mut r = split_audio_route(&["a.m3u8", "b.m3u8"]);
        r.audio_rendition_sources.pop();
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));

        let mut r = split_audio_route(&["a.m3u8"]);
        r.outputs = vec![OutputKind::LlHls, OutputKind::Dash];
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));

        let mut r = split_audio_route(&["a.m3u8", "b.m3u8"]);
        r.audio_rendition_sources = vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ];
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));
    }

    /// #3669: each output kind mounts exactly its expected manifest paths and
    /// two outputs that mount the same path are refused.
    #[test]
    fn manifest_paths_and_collisions() {
        let paths = |kind| route_with_outputs(vec![kind]).manifest_paths("media.m3u8");
        assert_eq!(
            paths(OutputKind::LlHls),
            ["/master.m3u8", "/media.m3u8", "/iframe.m3u8"]
        );
        assert_eq!(paths(OutputKind::TsHls), ["/master.m3u8", "/media.m3u8"]);
        assert_eq!(paths(OutputKind::Dash), ["/manifest.mpd"]);
        assert_eq!(
            paths(OutputKind::LlDash),
            [format!(
                "/{}",
                crate::output::ll_dash::LL_DASH_MANIFEST_NAME
            )]
        );
        assert_eq!(paths(OutputKind::Smooth), ["/Manifest"]);
        assert_eq!(paths(OutputKind::Catchup), ["/catchup.m3u8"]);

        for outputs in [
            vec![OutputKind::LlHls, OutputKind::TsHls],
            vec![OutputKind::TsHls, OutputKind::TsHls],
            vec![OutputKind::LlDash, OutputKind::LlDash],
            vec![OutputKind::Smooth, OutputKind::Smooth],
        ] {
            let label = format!("{outputs:?}");
            assert!(
                is_invalid(
                    route_with_outputs(outputs).validate_standalone("media.m3u8"),
                    ConfigField::RoutesOutputs
                ),
                "{label}"
            );
        }
        route_with_outputs(vec![
            OutputKind::LlHls,
            OutputKind::Dash,
            OutputKind::LlDash,
            OutputKind::Smooth,
        ])
        .validate_standalone("media.m3u8")
        .expect("distinct paths");
    }

    /// #3670: each `UdpSocketSpec` setter stores its argument.
    #[test]
    fn udp_socket_spec_setters_store_their_argument() {
        let spec = UdpSocketSpec::default()
            .with_recv_buffer_bytes(4096)
            .with_reuse_address(true)
            .with_reuse_port(true);
        assert_eq!(spec.recv_buffer_bytes, Some(4096));
        assert!(spec.reuse_address);
        assert!(spec.reuse_port);
        let off = spec.with_reuse_address(false).with_reuse_port(false);
        assert!(!off.reuse_address);
        assert!(!off.reuse_port);
        assert_eq!(off.recv_buffer_bytes, Some(4096));
    }

    /// #3670: each `Config` setter stores its argument and leaves the rest alone.
    #[test]
    fn config_setters_store_their_argument() {
        let base = Config::default();
        let cfg = Config::default()
            .with_bind("127.0.0.1:1".into())
            .with_request_timeout(Duration::from_secs(41))
            .with_max_concurrent_requests(42)
            .with_max_blocking_reloads_per_route(43)
            .with_whep_media_sockets_per_ip(44)
            .with_max_request_body_bytes(45)
            .with_concurrency_queue_timeout(Duration::from_secs(46))
            .with_ingest_connect_timeout(Duration::from_secs(47))
            .with_ingest_read_timeout(Duration::from_secs(48))
            .with_playlist_name("x.m3u8".into())
            .with_program_date_time(ProgramDateTimeSource::Off)
            .with_output_auth(OutputAuthSpec::Bearer { token: "t".into() })
            .with_allow_open_ingest(true);
        assert_eq!(cfg.bind, "127.0.0.1:1");
        assert_eq!(cfg.request_timeout, Duration::from_secs(41));
        assert_eq!(cfg.max_concurrent_requests, 42);
        assert_eq!(cfg.max_blocking_reloads_per_route, 43);
        assert_eq!(cfg.whep_media_sockets_per_ip, 44);
        assert_eq!(cfg.max_request_body_bytes, 45);
        assert_eq!(cfg.concurrency_queue, Duration::from_secs(46));
        assert_eq!(cfg.ingest_connect_timeout, Duration::from_secs(47));
        assert_eq!(cfg.ingest_read_timeout, Duration::from_secs(48));
        assert_eq!(cfg.playlist_name, "x.m3u8");
        assert_eq!(cfg.program_date_time, ProgramDateTimeSource::Off);
        assert!(matches!(
            cfg.output_auth,
            Some(OutputAuthSpec::Bearer { ref token }) if token == "t"
        ));
        assert!(cfg.allow_open_ingest);
        assert_eq!(cfg.target_duration, base.target_duration);
        assert_eq!(cfg.window_segments, base.window_segments);
        assert!(cfg.routes.is_empty());
    }

    /// #3670: `PreboundBinds::with_udp` registers the socket under its key and
    /// a take consumes it.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn prebound_with_udp_registers_one_takeable_socket() {
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut binds = PreboundBinds::default();
        binds.with_udp("k", sock);
        assert!(binds.take_udp("other").is_none());
        assert!(binds.take_udp("k").is_some());
        assert!(binds.take_udp("k").is_none());
    }

    fn route_json(input: &str) -> Route {
        serde_json::from_str(&format!(r#"{{"name":"r","input":{input}}}"#)).unwrap()
    }

    /// #3671: an SRT input's `latency` is read as whole milliseconds, `null` and
    /// absence leave it unset, and a value past `u16` is a parse error.
    #[test]
    fn srt_latency_deserialises_as_milliseconds() {
        let latency = |input: &str| match route_json(input).input {
            InputSpec::Srt { latency, .. } => latency,
            other => panic!("not srt: {other:?}"),
        };
        assert_eq!(
            latency(r#"{"type":"srt","remote":"h:1","latency":200}"#),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            latency(r#"{"type":"srt","remote":"h:1","latency":null}"#),
            None
        );
        assert_eq!(latency(r#"{"type":"srt","remote":"h:1"}"#), None);
        assert!(
            serde_json::from_str::<Route>(
                r#"{"name":"r","input":{"type":"srt","remote":"h:1","latency":65536}}"#
            )
            .is_err()
        );
    }

    /// #3671: omitted `subtitles` is on, omitted `hold_cold_playlist` is the
    /// engine default, and both literals are pinned.
    #[test]
    fn serde_defaults_are_pinned() {
        let route = route_json(r#"{"type":"rtsp","url":"rtsp://a"}"#);
        assert!(route.subtitles);
        let cfg: Config = serde_json::from_str(r#"{"routes":[]}"#).unwrap();
        assert_eq!(
            cfg.hold_cold_playlist,
            hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT
        );
        assert!(cfg.hold_cold_playlist);
        assert!(std::hint::black_box(
            hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT
        ));
    }

    /// #3672: label strings are exact.
    #[test]
    fn config_labels_are_exact() {
        assert_eq!(TsHlsIdrFallback::Auto.name(), "auto");
        assert_eq!(TsHlsIdrFallback::Targets(2).name(), "targets");
        assert_eq!(TsHlsIdrFallback::Never.name(), "never");
        assert_eq!(TsHlsIdrFallback::Never.to_string(), "never");
        assert_eq!(ProgramDateTimeSource::Arrival.name(), "arrival");
        assert_eq!(ProgramDateTimeSource::Off.name(), "off");
        assert_eq!(ProgramDateTimeSource::Off.to_string(), "off");
    }

    /// #3672: `SignedUrlKeySpec`'s `Debug` shows the key id and never the secret.
    #[test]
    fn signed_url_key_debug_redacts_the_secret() {
        let key = SignedUrlKeySpec::new("kid-7".into(), "s3cr3t".into());
        let rendered = format!("{key:?}");
        assert!(rendered.contains("kid-7"), "{rendered}");
        assert!(rendered.contains("***"), "{rendered}");
        assert!(!rendered.contains("s3cr3t"), "{rendered}");
        assert_eq!(
            rendered,
            r#"SignedUrlKeySpec { kid: "kid-7", secret: "***" }"#
        );
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod udp_push_config_tests {
    use super::super::*;

    fn route_with(output: OutputKind) -> Config {
        Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: vec![output],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        }
    }

    fn field(err: MultimuxError) -> ConfigField {
        match err {
            MultimuxError::ConfigInvalid { field, .. } => field,
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    fn udp(output: &str, packets: Option<u8>, socket: UdpSocketSpec) -> OutputKind {
        OutputKind::UdpPush {
            url: output.into(),
            format: None,
            reconnect: None,
            socket,
            datagram_packets: packets,
            pacer: None,
        }
    }

    /// `udp_push` accepts `udp://` and `rtp://` host:port destinations and
    /// refuses another scheme, a missing port or a non-IP host at config time.
    #[test]
    fn udp_push_validates_its_url_and_datagram_range() {
        for good in [
            "udp://239.0.0.1:5000",
            "rtp://127.0.0.1:5004",
            "udp://[ff02::1]:5000",
        ] {
            route_with(udp(good, None, UdpSocketSpec::default()))
                .validate()
                .unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        assert_eq!(
            field(
                route_with(udp("tcp://127.0.0.1:5000", None, UdpSocketSpec::default()))
                    .validate()
                    .unwrap_err(),
            ),
            ConfigField::RoutesOutputsUrl
        );
        assert_eq!(
            field(
                route_with(udp("udp://127.0.0.1", None, UdpSocketSpec::default()))
                    .validate()
                    .unwrap_err(),
            ),
            ConfigField::RoutesOutputsUrl
        );
        assert_eq!(
            field(
                route_with(udp(
                    "udp://relay.example:5000",
                    None,
                    UdpSocketSpec::default()
                ))
                .validate()
                .unwrap_err(),
            ),
            ConfigField::RoutesOutputsUrl
        );
        for bad in [0u8, 8] {
            assert_eq!(
                field(
                    route_with(udp(
                        "udp://239.0.0.1:5000",
                        Some(bad),
                        UdpSocketSpec::default(),
                    ))
                    .validate()
                    .unwrap_err(),
                ),
                ConfigField::RoutesOutputsDatagramPackets
            );
        }
        for good in [1u8, 7] {
            route_with(udp(
                "udp://239.0.0.1:5000",
                Some(good),
                UdpSocketSpec::default(),
            ))
            .validate()
            .unwrap();
        }
    }

    /// A `udp_push` route to 239.0.0.1:5000 with `send_ttl` 16 and interface
    /// 127.0.0.1 validates, and the socket options carry both (applied and
    /// read back with the socket2 getters).
    #[test]
    fn a_udp_push_route_accepts_and_applies_send_ttl_and_interface() {
        let socket = UdpSocketSpec::default()
            .with_send_ttl(16)
            .with_send_interface("127.0.0.1".into());
        let config = route_with(udp("udp://239.0.0.1:5000", None, socket.clone()));
        config
            .validate()
            .expect("a udp_push with send_ttl and interface validates");
        let options = push_udp_options(&socket, socket.send_ttl, socket.send_interface.as_deref())
            .expect("options");
        let std_socket = broadcast_net::udp_bind::bind_udp(
            std::net::SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0)),
            &options,
        )
        .expect("bind");
        let sock = socket2::SockRef::from(&std_socket);
        assert_eq!(sock.multicast_ttl_v4().expect("TTL"), 16);
        assert_eq!(
            sock.multicast_if_v4().expect("interface"),
            std::net::Ipv4Addr::LOCALHOST
        );
    }

    /// Config validation matches the bind: `send_interface` is checked
    /// against the destination URL's address family and a `send_ttl` above
    /// 255 is refused, each as a typed config error.
    #[test]
    fn udp_push_send_keys_are_validated_against_the_destination() {
        let cases: [(&str, UdpSocketSpec, ConfigField); 4] = [
            (
                "udp://239.0.0.1:5000",
                UdpSocketSpec::default().with_send_interface("eth0".into()),
                ConfigField::RoutesOutputsSendInterface,
            ),
            (
                "udp://[ff02::1]:5000",
                UdpSocketSpec::default().with_send_interface("127.0.0.1".into()),
                ConfigField::RoutesOutputsSendInterface,
            ),
            (
                "udp://239.0.0.1:5000",
                UdpSocketSpec::default().with_send_interface("3".into()),
                ConfigField::RoutesOutputsSendInterface,
            ),
            (
                "udp://239.0.0.1:5000",
                UdpSocketSpec::default().with_send_ttl(300),
                ConfigField::RoutesOutputsSendTtl,
            ),
        ];
        for (url, socket, expected) in cases {
            let err = route_with(udp(url, None, socket))
                .validate()
                .expect_err("the config error must match the bind's refusal");
            assert_eq!(field(err), expected, "{url}");
        }
        // The matching kinds are accepted: an IPv4 address on a v4
        // destination, an index on a v6 destination, a TTL up to 255.
        for (url, socket) in [
            (
                "udp://239.0.0.1:5000",
                UdpSocketSpec::default().with_send_interface("127.0.0.1".into()),
            ),
            (
                "udp://[ff02::1]:5000",
                UdpSocketSpec::default().with_send_interface("3".into()),
            ),
            (
                "udp://239.0.0.1:5000",
                UdpSocketSpec::default().with_send_ttl(255),
            ),
        ] {
            route_with(udp(url, None, socket))
                .validate()
                .unwrap_or_else(|error| panic!("{url}: {error}"));
        }
    }

    /// The RTCP port only exists for `rtp://`: an `rtp://` destination on
    /// port 65535 has no port + 1 and is refused at config validation (a
    /// typed error), while a raw `udp://` destination on 65535 needs no RTCP
    /// port and validates.
    #[test]
    fn rtp_push_on_port_65535_is_refused_at_config_validation() {
        let err = route_with(udp("rtp://127.0.0.1:65535", None, UdpSocketSpec::default()))
            .validate()
            .expect_err("rtp:// on port 65535 has no RTCP port (port + 1)");
        assert_eq!(field(err), ConfigField::RoutesOutputsUrl);
        route_with(udp("udp://127.0.0.1:65535", None, UdpSocketSpec::default()))
            .validate()
            .expect("a raw udp:// destination on 65535 needs no RTCP port");
    }

    /// A zero `send_ttl` is refused, and the send keys belong to `udp_push`
    /// only (an SRT push or an input refuses them).
    #[test]
    fn send_ttl_and_interface_are_validated() {
        let zero = UdpSocketSpec::default().with_send_ttl(0);
        assert_eq!(
            field(
                route_with(udp("udp://239.0.0.1:5000", None, zero))
                    .validate()
                    .unwrap_err(),
            ),
            ConfigField::RoutesOutputsSendTtl
        );
        let ttl = UdpSocketSpec::default()
            .with_send_ttl(4)
            .with_send_interface("127.0.0.1".into());
        let options = push_udp_options(&ttl, ttl.send_ttl, ttl.send_interface.as_deref()).unwrap();
        assert_eq!(options.send_ttl, std::num::NonZeroU32::new(4));
        assert!(options.send_interface.is_some());
        route_with(OutputKind::SrtPush {
            encryption: Default::default(),
            socket: UdpSocketSpec::default().with_send_ttl(4),
            url: "srt://h:9000".into(),
            format: None,
            reconnect: None,
        })
        .validate()
        .unwrap_err();
    }

    /// The `pacer` keys resolve over the live-edge preset; a key the pacer
    /// refuses is a config error naming the `pacer` field.
    #[test]
    fn pacer_keys_resolve_over_the_live_edge_preset() {
        let spec = PacerSpec {
            latency_budget_secs: Some(0.05),
            ..PacerSpec::default()
        };
        assert_eq!(
            spec.resolve().unwrap().latency_budget,
            Some(std::time::Duration::from_millis(50))
        );
        let bad = PacerSpec {
            behind_threshold_secs: Some(0.0),
            ..PacerSpec::default()
        };
        assert_eq!(
            field(
                route_with(OutputKind::RtspPush {
                    url: "rtsp://h/live".into(),
                    format: None,
                    reconnect: None,
                    pacer: Some(bad),
                    tls: Default::default(),
                })
                .validate()
                .unwrap_err(),
            ),
            ConfigField::RoutesOutputsPacer
        );
    }
}
