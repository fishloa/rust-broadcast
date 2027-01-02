[broadcast-client: mutation tables][mutation_tables] · [broadcast-client README][crate-readme] · [docs.rs](https://docs.rs/broadcast-client) · Other pages: [sources][sources] · [host contract][host] · [control and DASH][control]

# broadcast-client mutation tables

The session's own mutants (design step W-b) and the DASH source's (design step W-e) each have a table. Each mutant is a small change to production source applied on its own, followed by the tests that cover it, and then reverted; a mutant is killed when a test fails. The scripts next to the tables (`mutants.py`, `mutants_dash.py`) hold the exact edits and re-run them; they are not part of the build.

## the session

Each mutant is a one-line change to production source, applied on its own and followed by the tests that cover it (`cargo test -p broadcast-client --all-features --locked --no-fail-fast --lib --test dash_clock_surface`, and for `dash-runtime` mutants first `cargo test -p dash-runtime --locked --no-fail-fast --test client_config --test datetime --test label_coverage`), then reverted. The harness [`mutants.py`](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/mutants.py) in this directory holds the exact edits (`--dry` checks that every pattern still matches exactly once) and prints `recompiled=True` when the edited crate was rebuilt for that run; every run below recompiled. A mutant is **killed** when at least one test fails.

Result: 40 of 41 mutants killed, 1 equivalent (W38). The first run left two survivors: W40 (the HTTP-date trim, unreachable through the IMF form because the RFC 2822 reader tolerates the whitespace itself; the obsolete forms need it, and a test with padded RFC 850 and asctime inputs now kills it) and W38 (equivalent, see its row).

| Id | Mutation | File | Result | Killed by (first four) |
|---|---|---|---|---|
| W01 | Retry-After status gate: && -> || (always 0) | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W02 | 503 constant -> 502 | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W03 | 60 s clamp removed | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `delta_seconds_and_garbage_behave_as_before_with_an_anchor_set`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W04 | 60 s clamp -> 61 s | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `delta_seconds_and_garbage_behave_as_before_with_an_anchor_set`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W05 | delta beyond u64 ignored instead of saturated | `source/fetch/retry.rs` | killed | `source::fetch::retry::tests::retry_after_is_clamped_to_sixty_seconds` |
| W06 | delta-seconds test: all digits -> any digit | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_in_the_past_falls_back_to_the_backoff_step`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W07 | empty value counts as delta-seconds | `source/fetch/retry.rs` | killed | `delta_seconds_and_garbage_behave_as_before_with_an_anchor_set`, `source::fetch::retry::tests::retry_after_that_is_neither_delta_seconds_nor_a_date_is_ignored` |
| W08 | HTTP-date wait sign flipped (now - date) | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W09 | anchor ignored, Date header always used | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W10 | no-anchor fallback to the Date header removed | `source/fetch/retry.rs` | killed | `an_http_date_without_an_anchor_counts_from_the_response_date`, `source::fetch::retry::tests::an_anchor_replaces_the_response_date`, `source::fetch::retry::tests::an_http_date_in_the_future_is_clamped_to_sixty_seconds`, `source::fetch::retry::tests::an_http_date_without_an_anchor_counts_from_the_response_date` |
| W11 | Date header name misspelt | `source/fetch/retry.rs` | killed | `an_http_date_without_an_anchor_counts_from_the_response_date`, `source::fetch::retry::tests::an_anchor_replaces_the_response_date`, `source::fetch::retry::tests::an_http_date_in_the_future_is_clamped_to_sixty_seconds`, `source::fetch::retry::tests::an_http_date_without_an_anchor_counts_from_the_response_date` |
| W12 | Retry-After header name misspelt | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W13 | header lookup case-sensitive | `source/fetch/retry.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `an_http_date_without_an_anchor_counts_from_the_response_date` |
| W14 | Retry-After value not trimmed | `source/fetch/retry.rs` | killed | `source::fetch::retry::tests::retry_after_tolerates_whitespace_and_header_case` |
| W15 | anchor mapping: mono instant added instead of subtracted | `source/fetch/wall.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `extreme_anchors_are_accepted_and_do_not_wrap`, `source::fetch::retry::tests::an_anchor_replaces_the_response_date`, `source::fetch::retry::tests::extreme_anchors_neither_overflow_nor_wrap` |
| W16 | session never stores the anchor | `session.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W17 | session stores the anchor arguments swapped | `session.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_in_the_past_falls_back_to_the_backoff_step`, `an_http_date_retry_after_counts_from_the_anchor`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W18 | session does not pass the anchor to HLS | `session.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_retry_after_counts_from_the_anchor`, `extreme_anchors_are_accepted_and_do_not_wrap` |
| W19 | Config::validate skips the dash check | `events.rs` | killed | `an_invalid_dash_config_fails_a_session_that_does_not_play_dash`, `every_invalid_dash_field_is_rejected_by_its_dotted_name`, `nonsense_combinations_are_rejected` |
| W20 | dash field names lose their prefix | `events.rs` | killed | `every_invalid_dash_field_is_rejected_by_its_dotted_name` |
| W21 | ClockSynced equality: && -> || | `events.rs` | killed | `clock_synced_compares_by_source_and_uncertainty` |
| W22 | ErrorKind label mpd_parse misspelt | `events.rs` | killed | `the_new_error_kinds_have_stable_names_and_display` |
| W23 | ErrorKind label live_edge_lost -> clock_unavailable | `events.rs` | killed | `the_new_error_kinds_have_stable_names_and_display` |
| W24 | Default dash config replaced by a zeroed timeout | `events.rs` | killed | `a_ts_http_session_ignores_the_anchor_even_with_an_http_date_retry_after`, `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `an_http_date_far_in_the_future_is_clamped_to_sixty_seconds`, `an_http_date_in_the_past_falls_back_to_the_backoff_step` |
| W25 | wait-shorter-than-timeout check: < -> <= | `dash-runtime: client/config.rs` | killed | `the_ladder_wait_may_not_be_shorter_than_one_request`, `the_largest_value_is_accepted_for_every_numeric_field` |
| W26 | wait-shorter-than-timeout check removed | `dash-runtime: client/config.rs` | killed | `every_zero_timeout_and_period_is_rejected_by_name`, `the_ladder_wait_may_not_be_shorter_than_one_request` |
| W27 | zero utc_timeout accepted | `dash-runtime: client/config.rs` | killed | `a_zero_timeout_is_reported_before_the_combination_rule`, `every_zero_timeout_and_period_is_rejected_by_name` |
| W28 | zero utc_max_rtt accepted | `dash-runtime: client/config.rs` | killed | `every_zero_timeout_and_period_is_rejected_by_name` |
| W29 | zero utc_resync accepted | `dash-runtime: client/config.rs` | killed | `every_zero_timeout_and_period_is_rejected_by_name`, `the_error_names_the_field_in_its_message` |
| W30 | zero early_retry accepted | `dash-runtime: client/config.rs` | killed | `every_zero_timeout_and_period_is_rejected_by_name` |
| W31 | zero min_mpd_refresh accepted | `dash-runtime: client/config.rs` | killed | `every_zero_timeout_and_period_is_rejected_by_name` |
| W32 | default utc_wait 5 s -> 3 s | `dash-runtime: client/config.rs` | killed | `defaults_are_the_design_table` |
| W33 | default utc_resync 600 s -> 60 s | `dash-runtime: client/config.rs` | killed | `defaults_are_the_design_table` |
| W34 | default cross_origin_urls true -> false | `dash-runtime: client/config.rs` | killed | `defaults_are_the_design_table` |
| W35 | default early_grace 1 s -> 0 | `dash-runtime: client/config.rs` | killed | `defaults_are_the_design_table` |
| W36 | clock policy label prefer_host misspelt | `dash-runtime: client/config.rs` | killed | `clock_policy_labels` |
| W37 | RFC 850 two-digit year read as four-digit | `dash-runtime: timing/datetime.rs` | killed | `http_date_accepts_the_three_forms_of_rfc_9110_5_6_7`, `http_date_two_digit_years_use_the_posix_window` |
| W38 | asctime day read zero-padded | `dash-runtime: timing/datetime.rs` | equivalent | none: jiff `strtime` parses `%d` and `%e` alike (zero-, space- and unpadded days), so the two formats accept the same strings |
| W39 | obsolete HTTP-date forms not tried | `dash-runtime: timing/datetime.rs` | killed | `http_date_accepts_the_three_forms_of_rfc_9110_5_6_7`, `http_date_two_digit_years_use_the_posix_window` |
| W40 | HTTP-date input not trimmed | `dash-runtime: timing/datetime.rs` | killed | `http_date_accepts_the_three_forms_of_rfc_9110_5_6_7` |
| W41 | anchor mapping: now and mono swapped | `source/fetch/wall.rs` | killed | `an_anchor_taken_after_the_response_instant_still_maps_by_offset`, `extreme_anchors_are_accepted_and_do_not_wrap`, `source::fetch::retry::tests::extreme_anchors_neither_overflow_nor_wrap`, `source::fetch::retry::tests::the_anchor_moves_with_the_response_instant` |

## the DASH source

Each mutant is a small change to production source (`source/dash.rs`, `session.rs`, and for `E` rows `dash-runtime/src/client/engine/mod.rs`), applied on its own
and followed by `cargo test -p broadcast-client --all-features --locked --no-fail-fast` over the DASH test binaries (`dash_static`, `dash_live`, `dash_select`,
`dash_errors`, `dash_http`, `dash_muxed`, `dash_source_kind`, `dash_matrix`, plus `dash_clock_surface` and `label_coverage`; `E` rows first run
`dash-runtime`'s `client_select_audio` and `client_static`), then reverted. [`mutants_dash.py`](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/mutants_dash.py) in this directory holds the exact edits (`--dry` checks that every
pattern matches exactly once). Every run recompiled the edited crate; a run that exceeds ten minutes is killed and counts as a kill (a mutant that makes the
simulation spin). A mutant is **killed** when at least one test fails.

Result: 78 of 79 mutants killed, 1 survives and is equivalent (below). The first run of this table left eleven survivors
(D12, D17, D19, D20, D22, D33, D35, D38, D54, S03, S05); each pointed at a test that could not fail and got a test that does (a `Retry-After` carried into a
later failure, the UTC and segment timeouts told apart by their instants, the body cap proved by an endless body being cut at the cap, features and
`LiveEdgeLost` once per session and per run, stopped audio filtered even when segments are already in flight, the MPD retry honouring `Retry-After`, the
playout gate across a variant switch, a clock given to a closed session). The table below is a complete re-run on the final commit.

| Id | Mutation | File | Result | Killed by (first four) |
|---|---|---|---|---|
| D01 | If-None-Match header name misspelt | `source/dash.rs` | killed | `the_mpd_refresh_is_conditional_and_a_304_is_accepted` |
| D02 | Last-Modified validator never sent | `source/dash.rs` | killed | `a_last_modified_validator_comes_back_as_if_modified_since_and_a_304_is_accepted` |
| D03 | a 304 answer is no longer taken as 'unchanged' | `source/dash.rs` | killed | `a_last_modified_validator_comes_back_as_if_modified_since_and_a_304_is_accepted`, `the_mpd_refresh_is_conditional_and_a_304_is_accepted` |
| D04 | UTCTiming HEAD sent as GET | `source/dash.rs` | killed | `utc_head_is_sent_with_the_head_method_and_a_refused_head_is_retried_as_get` |
| D05 | HEAD Content-Length counted as a truncated body | `source/dash.rs` | killed | `a_head_answer_declares_the_length_of_the_body_it_does_not_send` |
| D06 | range check skipped (any 2xx accepted for a ranged request) | `source/dash.rs` | killed | `a_truncated_mpd_transfer_is_a_transport_failure_not_a_parse_error`, `a_whole_file_answer_to_a_ranged_request_is_sliced_and_a_wrong_range_is_a_failure` |
| D07 | redirect count never grows | `source/dash.rs` | killed | `a_redirect_loop_is_bounded_per_attempt_and_ends_as_a_failed_segment` |
| D08 | 403 not reported as Forbidden | `source/dash.rs` | killed | `a_403_is_reported_and_the_request_is_retried` |
| D09 | 410 no longer 'not found' for the first MPD | `source/dash.rs` | killed | `only_the_first_mpd_not_found_or_gone_is_reported_as_not_found` |
| D10 | NotFound also after the MPD was accepted | `source/dash.rs` | killed | `only_the_first_mpd_not_found_or_gone_is_reported_as_not_found` |
| D11 | Retry-After ignored | `source/dash.rs` | killed | `an_init_that_keeps_failing_is_fatal_init_fetch_failed_and_retry_after_is_honoured`, `an_mpd_retry_waits_for_retry_after`, `retry_after_sets_the_wait_for_a_429_and_cookies_from_the_mpd_are_kept` |
| D12 | Retry-After kept for the next failure | `source/dash.rs` | killed | `retry_after_sets_the_wait_for_a_429_and_cookies_from_the_mpd_are_kept` |
| D13 | data before the response head enters the body | `source/dash.rs` | killed | `a_whole_file_answer_too_short_for_the_range_is_a_failure_and_data_before_the_head_is_ignored` |
| D14 | body cap not enforced | `source/dash.rs` | killed | `an_endless_body_is_cut_at_the_cap_and_the_connection_closed_at_once`, `an_oversize_mpd_is_reported_once_and_retried_forever_with_backoff`, `an_oversize_segment_body_is_reported_once_and_counted_as_a_failure` |
| D15 | oversize body reported every time | `source/dash.rs` | killed | `an_oversize_mpd_is_reported_once_and_retried_forever_with_backoff`, `an_oversize_segment_body_is_reported_once_and_counted_as_a_failure` |
| D16 | truncated transfer delivered as a complete body | `source/dash.rs` | killed | `a_truncated_mpd_transfer_is_a_transport_failure_not_a_parse_error` |
| D17 | range slice failure delivered | `source/dash.rs` | survived |  |
| D18 | timed-out request keeps its connection | `source/dash.rs` | killed | `a_hung_segment_is_closed_at_the_segment_timeout_and_requested_again`, `a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout` |
| D19 | UTCTiming bounded by the manifest timeout | `source/dash.rs` | killed | `a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout` |
| D20 | segment bounded by the manifest timeout | `source/dash.rs` | killed | `a_hung_segment_is_closed_at_the_segment_timeout_and_requested_again` |
| D21 | init and index bounded by the segment timeout | `source/dash.rs` | killed | `a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout` |
| D22 | segment body cap taken from the manifest cap | `source/dash.rs` | killed | `an_endless_body_is_cut_at_the_cap_and_the_connection_closed_at_once` |
| D23 | MPD body cap taken from the segment cap | `source/dash.rs` | killed | `an_endless_body_is_cut_at_the_cap_and_the_connection_closed_at_once`, `an_oversize_mpd_is_reported_once_and_retried_forever_with_backoff` |
| D24 | unsupported MPD kind retried instead of fatal | `source/dash.rs` | killed | `a_list_presentation_is_fatal_unsupported_addressing` |
| D25 | MPD parse failures never fatal | `source/dash.rs` | killed | `an_mpd_that_is_not_xml_is_a_parse_error_reported_once_and_fatal_at_the_key_failure_limit`, `each_mpd_parse_failure_names_its_reason` |
| D26 | a good MPD keeps the parse failure count | `source/dash.rs` | killed | `a_good_mpd_between_bad_ones_resets_the_parse_failure_count` |
| D27 | parse reason not_mpd misspelt | `source/dash.rs` | killed | `an_mpd_that_is_not_xml_is_a_parse_error_reported_once_and_fatal_at_the_key_failure_limit`, `each_mpd_parse_failure_names_its_reason` |
| D28 | parse reason xml misspelt | `source/dash.rs` | killed | `a_good_mpd_after_failures_resets_the_failure_count`, `each_mpd_parse_failure_names_its_reason` |
| D29 | feature name mpd_patch misspelt | `source/dash.rs` | killed | `unsupported_features_are_reported_once_each_and_playback_goes_on` |
| D30 | feature name xlink misspelt | `source/dash.rs` | killed | `an_unresolved_xlink_set_is_reported_as_the_xlink_feature` |
| D31 | feature name utc_timing_scheme misspelt | `source/dash.rs` | killed | `utc_timing_notices_name_the_scheme_and_the_foreign_origin` |
| D32 | feature name utc_cross_origin misspelt | `source/dash.rs` | killed | `utc_timing_notices_name_the_scheme_and_the_foreign_origin` |
| D33 | features reported every time | `source/dash.rs` | killed | `a_feature_is_reported_once_per_session_even_across_a_reconnect` |
| D34 | FellBehind not mapped to LiveEdgeLost | `source/dash.rs` | killed | `falling_behind_the_window_reports_live_edge_lost_and_a_discontinuity_then_recovers`, `live_edge_lost_is_reported_again_after_the_session_recovered` |
| D35 | errors never re-armed by a success | `source/dash.rs` | killed | `live_edge_lost_is_reported_again_after_the_session_recovered` |
| D36 | Live announced with every sample batch | `source/dash.rs` | killed | `the_status_sequence_is_establishing_then_live_once` |
| D37 | Establishing announced with every response | `source/dash.rs` | killed | `the_status_sequence_is_establishing_then_live_once`, `the_variants_event_maps_the_manifest_and_names_the_active_audio` |
| D38 | samples of a stopped audio track still delivered | `source/dash.rs` | killed | `audio_can_be_stopped_and_started_again` |
| D39 | stopped audio still listed in the track set | `source/dash.rs` | killed | `audio_can_be_stopped_and_started_again` |
| D40 | manual video choice not re-applied in a later Period | `source/dash.rs` | killed | `a_manual_variant_choice_survives_a_period_change` |
| D41 | manual audio choice not re-applied in a later Period | `source/dash.rs` | killed | `a_manual_audio_choice_survives_a_period_change_by_name_and_language` |
| D42 | auto_select_audio=false still plays audio | `source/dash.rs` | killed | `auto_select_audio_off_plays_video_only_until_a_rendition_is_chosen` |
| D43 | AudioRendition announced every time | `source/dash.rs` | killed | `a_manual_audio_choice_survives_a_period_change_by_name_and_language` |
| D44 | unknown variant index accepted | `source/dash.rs` | killed | `an_unknown_variant_is_an_error_and_nothing_is_known_before_the_manifest` |
| D45 | reconnect does not announce a discontinuity | `source/dash.rs` | killed | `reconnect_restarts_a_static_presentation_from_a_fresh_mpd_after_a_discontinuity`, `reconnect_starts_a_fresh_presentation_and_keeps_the_host_clock` |
| D46 | reconnect drops the host clock | `source/dash.rs` | killed | `reconnect_starts_a_fresh_presentation_and_keeps_the_host_clock` |
| D47 | reconnect restarts an ended presentation | `source/dash.rs` | killed | `a_closed_session_ignores_everything_and_a_dash_session_reports_ended_once` |
| D48 | the host clock is not remembered | `source/dash.rs` | killed | `reconnect_starts_a_fresh_presentation_and_keeps_the_host_clock` |
| D49 | a static MPD gated as live | `source/dash.rs` | killed | `a_variant_switch_neither_restarts_nor_pauses_the_playout_gate`, `the_live_playout_lead_is_three_segments_at_most`, `the_vod_playout_gate_starts_at_the_vod_lead_and_the_live_gate_at_the_segment_based_lead` |
| D50 | live lead taken from a fixed one-second segment | `source/dash.rs` | killed | `the_live_playout_lead_is_three_segments_at_most` |
| D51 | retry due check off by one microsecond (resource) | `source/dash.rs` | killed | `a_hung_segment_is_closed_at_the_segment_timeout_and_requested_again`, `a_vod_segment_that_keeps_failing_is_fatal_after_the_configured_count_with_backoff`, `an_init_that_keeps_failing_is_fatal_init_fetch_failed_and_retry_after_is_honoured`, `retry_after_sets_the_wait_for_a_429_and_cookies_from_the_mpd_are_kept` |
| D52 | retry due check off by one microsecond (MPD) | `source/dash.rs` | killed | `an_mpd_retry_waits_for_retry_after`, `an_mpd_that_is_not_xml_is_a_parse_error_reported_once_and_fatal_at_the_key_failure_limit`, `live_number_presentation`, `live_timeline_presentation` |
| D53 | backoff ignores the attempt (resource) | `source/dash.rs` | killed | `a_vod_segment_that_keeps_failing_is_fatal_after_the_configured_count_with_backoff`, `retry_after_sets_the_wait_for_a_429_and_cookies_from_the_mpd_are_kept` |
| D54 | MPD retry ignores Retry-After | `source/dash.rs` | killed | `an_mpd_retry_waits_for_retry_after` |
| D55 | redirect target not passed to the core as the MPD base | `source/dash.rs` | killed | `an_mpd_redirect_moves_the_base_for_every_relative_reference` |
| D56 | response Date not passed on | `source/dash.rs` | killed | `live_number_presentation`, `live_timeline_presentation`, `the_date_header_is_the_last_clock_rung` |
| D57 | ETag not passed on | `source/dash.rs` | killed | `the_mpd_refresh_is_conditional_and_a_304_is_accepted` |
| D58 | UTC response Date not passed on | `source/dash.rs` | killed | `a_head_answer_declares_the_length_of_the_body_it_does_not_send`, `utc_head_is_sent_with_the_head_method_and_a_refused_head_is_retried_as_get` |
| D59 | request start not recorded | `source/dash.rs` | killed | `a_host_clock_step_does_not_disturb_a_utc_timing_anchored_session`, `a_hung_segment_is_closed_at_the_segment_timeout_and_requested_again`, `a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout`, `every_addressing_joins_at_the_delay_and_plays_on_utc_timing` |
| D60 | response arrival not recorded | `source/dash.rs` | killed | `a_good_mpd_between_bad_ones_resets_the_parse_failure_count`, `a_head_answer_declares_the_length_of_the_body_it_does_not_send`, `a_host_clock_step_does_not_disturb_a_utc_timing_anchored_session`, `a_last_modified_validator_comes_back_as_if_modified_since_and_a_304_is_accepted` |
| D61 | a challenged request is not parked for credentials | `source/dash.rs` | killed | `a_401_waits_for_credentials_and_replays_the_parked_request` |
| D62 | parked requests not replayed on resume | `source/dash.rs` | killed | `a_401_waits_for_credentials_and_replays_the_parked_request` |
| D63 | a foreign origin's 401 prompts for credentials | `source/dash.rs` | killed | `a_401_from_another_origin_is_a_failed_request_not_a_credential_prompt` |
| D64 | protected-set drop not remembered | `source/dash.rs` | killed | `protected_content_is_reported_and_all_protected_content_is_fatal_unsupported_encryption` |
| D65 | undecodable init not remembered | `source/dash.rs` | killed | `an_undecodable_init_is_init_decode_failed_then_fatal_at_the_limit` |
| D66 | live segment loss reported without its status | `source/dash.rs` | killed | `a_live_segment_that_keeps_failing_is_skipped_with_one_error_and_a_discontinuity` |
| D67 | every drop reported separately | `source/dash.rs` | killed | `cross_origin_urls_off_refuses_a_base_url_on_another_origin`, `protected_content_is_reported_and_all_protected_content_is_fatal_unsupported_encryption` |
| D68 | all-skipped tracks not fatal | `source/dash.rs` | killed | `a_stream_whose_only_track_is_encrypted_is_fatal_unsupported_encryption` |
| D69 | encrypted sample entry not recognised | `source/dash.rs` | killed | `a_stream_whose_only_track_is_encrypted_is_fatal_unsupported_encryption`, `an_encrypted_track_is_reported_and_the_clear_track_still_plays` |
| D70 | non-fragmented MP4 reason misspelt | `source/dash.rs` | killed | `a_progressive_mp4_served_as_a_segment_is_a_fatal_unsupported_container` |
| E01 | core: stopping audio keeps requesting it | `dash-runtime: client/engine.rs` | killed | `stopping_audio_ends_its_requests_and_starting_it_again_resumes_from_the_next_segment` |
| E02 | core: restarting audio on the same set is a no-op | `dash-runtime: client/engine.rs` | killed | `stopping_audio_ends_its_requests_and_starting_it_again_resumes_from_the_next_segment` |
| E03 | core: a set plays its lowest-bandwidth Representation | `dash-runtime: client/engine.rs` | killed | `a_set_with_several_representations_plays_its_highest_bandwidth_one` |
| S01 | Auto never picks DASH for .mpd | `session.rs` | killed | `a_403_is_reported_and_the_request_is_retried`, `a_closed_session_ignores_everything_and_a_dash_session_reports_ended_once`, `a_feature_is_reported_once_per_session_even_across_a_reconnect`, `a_good_mpd_after_failures_resets_the_failure_count` |
| S02 | .mpd extension compared case-sensitively | `session.rs` | killed | `auto_picks_dash_for_an_mpd_path_in_any_case_with_or_without_a_query` |
| S03 | a DASH variant switch resets the playout gate | `session.rs` | killed | `a_variant_switch_neither_restarts_nor_pauses_the_playout_gate` |
| S04 | the playout gate is not engaged for DASH | `session.rs` | killed | `a_variant_switch_neither_restarts_nor_pauses_the_playout_gate`, `the_live_playout_lead_is_three_segments_at_most`, `the_vod_playout_gate_starts_at_the_vod_lead_and_the_live_gate_at_the_segment_based_lead` |
| S05 | set_wall_clock reaches a closed session | `session.rs` | killed | `a_clock_given_to_a_closed_session_produces_no_event` |
| S06 | set_wall_clock never reaches the DASH source | `session.rs` | killed | `a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout`, `host_clock_number_template_joins_near_the_edge_and_plays_without_gaps`, `host_skew_without_utc_timing_is_absorbed_as_early_requests`, `prefer_host_takes_the_host_clock_before_utc_timing` |

## The survivor

- **D17** (`else if req.body.finish()` replaced by one that ignores its result): a `200` whole-file answer too short for the requested byte range is then delivered
  unsliced instead of failing in the adapter. The core's `Rejection::WrongLength` check rejects exactly that body, so the observable result (one counted
  failure, `Status::Reconnecting`, the retry) is identical: an equivalent mutant at the session boundary. The slicing rule itself (`BodyAcc::finish`) is
  pinned by `source::fetch::body`'s unit tests.

[control]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/README.md
[host]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/HOST.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/MUTATION-TABLES.md
[sources]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/SOURCES.md
