[dash-runtime: mutation tables][mutation_tables] · [dash-runtime README][crate-readme] · [docs.rs](https://docs.rs/dash-runtime) · Other pages: [the client][client] · [standards and coverage][coverage]

# dash-runtime mutation tables

The mutants of the core (`address`, `timing`, `selection`), the static `DashClient` and the live `DashClient` each have a table. Each mutant is a one-line change to production source applied on its own, followed by the crate's tests, and then reverted; a mutant is killed when a test fails. The scripts next to the tables (`mutants.py`, `mutants_client.py`, `mutants_live.py`) hold the exact edits and re-run them; they are not part of the build.

## the core

Each mutant is a one-line change to the production source of this crate, applied on its own, followed by a full
`cargo test -p dash-runtime --locked --no-fail-fast` (the run recompiled the crate: `Compiling dash-runtime` appeared
in every run) and then reverted. A mutant is **killed** when at least one test fails. The first column is the
mutant id, the last lists the tests that failed (first four).

Result: 55 of 55 mutants killed.

M53 additionally turns the crate-level doctest into an endless loop over an open-ended plan (it was stopped by hand; the integration tests fail on their own).

The first run of this table left three survivors (M01, M03, M17); the tests that kill them were added in the same change, the table above is the second run. [`mutants.py`](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/mutants.py) in this directory holds the exact edits and re-runs them (`--dry` checks that every pattern still matches exactly once). It is not part of the build.

| Id | Mutation | File | Result | Killed by |
|---|---|---|---|---|
| M01 | template width bound `>` -> `>=` | `broadcast-dash: template.rs` | killed | `template_widths_escapes_and_invalid_forms` |
| M02 | template zero flag constant '0' -> '1' | `broadcast-dash: template.rs` | killed | `ffmpeg_live_number_window_matches_the_capture`, `ffmpeg_live_timeline_window_matches_the_capture`, `ffmpeg_quirk_time_is_the_sidx_value_not_tfdt`, `ffmpeg_timeline_manifest_matches_disk` |
| M03 | `$$` escape not recognised | `broadcast-dash: template.rs` | killed | `template_widths_escapes_and_invalid_forms` |
| M04 | media template allows Number and Time together | `broadcast-dash: template.rs` | killed | `template_widths_escapes_and_invalid_forms` |
| M05 | negative r count: ceil -> floor | `address/timeline.rs` | killed | `differential_c_lazy_timeline_equals_transmux_resolve`, `timeline_numbers_gaps_negative_r_and_n` |
| M06 | @n ignored | `address/timeline.rs` | killed | `timeline_numbers_gaps_negative_r_and_n` |
| M07 | @t gap treated as contiguous | `address/timeline.rs` | killed | `differential_a_new_parser_agrees_with_transmux_on_shared_mpds`, `differential_c_lazy_timeline_equals_transmux_resolve`, `ffmpeg_live_timeline_window_matches_the_capture`, `ffmpeg_quirk_time_is_the_sidx_value_not_tfdt` |
| M08 | r+1 -> r (off by one repeat count) | `address/timeline.rs` | killed | `differential_a_new_parser_agrees_with_transmux_on_shared_mpds`, `differential_b_generator_output_is_consumed`, `differential_c_lazy_timeline_equals_transmux_resolve`, `ffmpeg_live_timeline_window_matches_the_capture` |
| M09 | index_at_or_before not clamped to the run | `address/timeline.rs` | killed | `timeline_numbers_gaps_negative_r_and_n` |
| M10 | PTO not subtracted from S@t | `address/plan.rs` | killed | `multiperiod_continuous_numbers_and_pto`, `time_substitution_is_the_raw_s_at_even_with_a_presentation_time_offset` |
| M11 | $Number$ base: startNumber + k instead of + k - 1 | `address/plan.rs` | killed | `differential_a_new_parser_agrees_with_transmux_on_shared_mpds`, `differential_b_generator_output_is_consumed`, `extreme_inputs_never_panic_or_wrap`, `ffmpeg_live_number_window_matches_the_capture` |
| M12 | segment count floor instead of ceil | `address/plan.rs` | killed | `end_number_caps_and_a_short_last_segment_is_shortened`, `iop_table_10_worked_example`, `multiperiod_restart_plans_each_period_and_keeps_the_tail_quirk` |
| M13 | last segment not shortened to the Period end | `address/plan.rs` | killed | `end_number_caps_and_a_short_last_segment_is_shortened`, `iop_table_10_worked_example`, `multiperiod_restart_plans_each_period_and_keeps_the_tail_quirk` |
| M14 | endNumber cap off by one | `address/plan.rs` | killed | `end_number_caps_and_a_short_last_segment_is_shortened` |
| M15 | ATO sign flipped | `timing/availability.rs` | killed | `availability_time_offset_makes_segments_available_earlier_only_when_applied`, `closed_form_equals_brute_force_over_segment_formulas`, `public_formulas_on_hand_computed_numbers` |
| M16 | TSB omitted from availability end | `timing/availability.rs` | killed | `ffmpeg_live_number_window_matches_the_capture`, `iop_table_10_worked_example`, `livesim2_time_timeline_window_and_numbers`, `newest_and_oldest_follow_the_closed_form_on_an_open_ended_plan` |
| M17 | availability end counts one duration, not two (segment given in ticks) | `timing/availability.rs` | killed | `ffmpeg_live_number_window_matches_the_capture`, `iop_table_10_worked_example`, `newest_and_oldest_follow_the_closed_form_on_an_open_ended_plan` |
| M18 | segment duration dropped from availability start | `timing/availability.rs` | killed | `closed_form_equals_brute_force_over_segment_formulas`, `ffmpeg_live_number_window_matches_the_capture`, `ffmpeg_live_timeline_window_matches_the_capture`, `iop_table_10_worked_example` |
| M19 | newest-complete boundary `<=` -> `<` | `timing/live_edge.rs` | killed | `livesim2_time_timeline_window_and_numbers` |
| M20 | presentation delay floor: max -> min | `timing/live_edge.rs` | killed | `derived_presentation_delay_and_clamp` |
| M21 | join time adds the delay | `timing/live_edge.rs` | killed | `ffmpeg_live_number_window_matches_the_capture`, `livesim2_time_timeline_window_and_numbers`, `newest_and_oldest_follow_the_closed_form_on_an_open_ended_plan` |
| M22 | join not clamped into the window | `timing/live_edge.rs` | killed | `closed_form_equals_brute_force_over_segment_formulas`, `ffmpeg_live_number_window_matches_the_capture` |
| M23 | exchange midpoint taken from the received side | `timing/utc_timing.rs` | killed | `midpoint_and_uncertainty_follow_the_exchange` |
| M24 | uncertainty subtracts the resolution | `timing/utc_timing.rs` | killed | `bodies_by_scheme`, `date_header_gets_the_half_second`, `midpoint_and_uncertainty_follow_the_exchange`, `same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped` |
| M25 | Date half second dropped | `timing/utc_timing.rs` | killed | `date_header_gets_the_half_second` |
| M26 | same-source treated as higher trust | `timing/clock.rs` | killed | `same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped` |
| M27 | step threshold `>` -> `>=` | `timing/clock.rs` | killed | `same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped` |
| M28 | resync period `>=` -> `>` | `timing/clock.rs` | killed | `same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped` |
| M29 | refine precision `<=` -> `<` | `timing/clock.rs` | killed | `same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped` |
| M30 | downgrade ignores the policy flag | `timing/clock.rs` | killed | `replacement_never_loses_the_most_trusted_anchor_under_random_offers`, `replacement_order` |
| M31 | PeriodStart chain ignores previous duration | `timing/period.rs` | killed | `period_start_rules_one_to_five` |
| M32 | early-terminated needs both conditions | `timing/period.rs` | killed | `period_start_rules_one_to_five` |
| M33 | inheritance: higher level wins | `broadcast-dash: inherit.rs` | killed | `inheritance_lower_level_wins_attribute_by_attribute` |
| M34 | timeline level still inherits @duration | `broadcast-dash: inherit.rs` | killed | `inheritance_lower_level_wins_attribute_by_attribute` |
| M35 | BaseURL alternates not ordered by priority | `mpd/urls.rs` | killed | `base_url_alternates_are_ordered_by_priority_then_document_order` |
| M36 | useMPDUrlQuery ignored | `mpd/urls.rs` | killed | `url_query_info_minimal_form` |
| M37 | sidx anchor off by one | `address/base_index.rs` | killed | `on_demand_sidx_ranges_tile_the_real_file` |
| M38 | video picks the lowest bandwidth | `selection.rs` | killed | `video_picks_highest_bandwidth_within_policy_else_lowest` |
| M39 | language prefix without subtag boundary | `selection.rs` | killed | `audio_language_role_and_fallbacks` |
| M40 | hour 24 accepted with a fraction | `broadcast-dash: xs_datetime.rs` | killed | `rejected_table` |
| M41 | zone +14:mm accepted | `broadcast-dash: xs_datetime.rs` | killed | `rejected_table` |
| M42 | depth bound off by one | `broadcast-common: xml_chars.rs / xml.rs` | killed | `depth_bound` |
| M43 | DOCTYPE accepted | `broadcast-common: xml_chars.rs / xml.rs` | killed | `billion_laughs_is_refused_before_any_expansion` |
| M44 | timeline @t going backwards accepted | `address/timeline.rs` | killed | `timeline_rejects_going_backwards_and_bounds_the_count` |
| M45 | availability end counts one duration, not two (microsecond form) | `timing/availability.rs` | killed | `public_formulas_on_hand_computed_numbers` |
| M46 | join picks the segment after T_join | `timing/live_edge.rs` | killed | `livesim2_time_timeline_window_and_numbers` |
| M47 | first static Period has no PeriodStart | `timing/period.rs` | killed | `end_number_caps_and_a_short_last_segment_is_shortened`, `end_number_truncates_a_timeline`, `gpac_timeline_video_matches_tfdt_and_audio_quirk_is_kept`, `hierarchical_sidx_is_a_typed_unsupported_error` |
| M48 | endNumber does not truncate a timeline run | `address/timeline.rs` | killed | `end_number_truncates_a_timeline` |
| M49 | `http-xsdate` classified as `http-iso` | n/a (equivalent) | equivalent | none: the `UTCTiming` scheme table moved to `broadcast-dash: utc_timing.rs` (#2355), so the row's two arms are the same enum in one crate; the classifier's own crate test pins every scheme URI |
| M50 | $Time$ takes S@t - PTO instead of the raw S@t (D3) | `address/plan.rs` | killed | `differential_a_new_parser_agrees_with_transmux_on_shared_mpds`, `time_substitution_is_the_raw_s_at_even_with_a_presentation_time_offset` |
| M51 | hierarchical sidx accepted | `address/base_index.rs` | killed | `hierarchical_sidx_is_a_typed_unsupported_error` |
| M52 | DASH-IF role Main not recognised | `broadcast-dash: descriptors.rs` | killed | `video_prefers_the_main_role_set` |
| M53 | Period end of the last Period ignores mediaPresentationDuration | `timing/period.rs` | killed | `end_number_caps_and_a_short_last_segment_is_shortened`, `inheritance_lower_level_wins_attribute_by_attribute`, `iop_table_10_worked_example`, `period_start_rules_one_to_five` |
| M54 | xlink resolve-to-zero Period kept | `broadcast-dash: parse.rs` | killed | `drops_and_their_reasons`, `resolve_to_zero_xlink_removes_the_element` |
| M55 | timescale default 1 -> 1000 | `broadcast-dash: inherit.rs` | killed | `timescale_defaults_to_one_when_no_level_declares_it` |

## the static client

Each mutant is a one-line change to `src/client/` applied on its own, followed by
`cargo test -p dash-runtime --no-fail-fast` over the four client test files
(`client_static`, `client_periods`, `client_faults`, `client_misc`); every run
recompiled the crate (`Compiling dash-runtime` appeared) and the edit was then
reverted. A mutant is **killed** when at least one test fails. The last column
lists the first three failing tests.

Result: 48 of 48 mutants killed.

The first run left two survivors (C02: any segment, not only a short last one, may be a
tail; C23: the origin pin ignores the scheme) and one mutant that did not compile (C48,
rewritten). The tests that kill them (`a_short_segment_in_the_middle_is_not_a_tail`, the
`https://dash.test:80/` row of `cross_origin_urls_are_refused_when_pinned_and_never_requested`)
were added in the same change; C02, C23 and C48 were then re-run and are killed. [`mutants_client.py`](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/mutants_client.py)
in this directory holds the exact edits and re-runs them (`--dry` checks that every pattern
still matches exactly once). It is not part of the build.

The formulas of the core (`address`, `timing`, `selection`) have their own table, the core table above.

| Id | Mutation | File | Result | Killed by |
|---|---|---|---|---|
| C01 | tail threshold `<` -> `>=`: a short last segment is not a tail | `client/engine.rs` | killed | `a_gone_tail_ends_the_period_like_a_not_found_tail`, `a_missing_full_length_last_segment_is_not_a_tail`, `a_tail_that_fails_for_another_reason_is_retried_like_any_segment` |
| C02 | any segment, not only the last, may be a tail | `client/engine.rs` | killed | `a_short_segment_in_the_middle_is_not_a_tail` |
| C03 | the missing tail is never recognised | `client/engine.rs` | killed | `a_gone_tail_ends_the_period_like_a_not_found_tail`, `a_missing_full_length_last_segment_is_not_a_tail`, `a_tail_that_fails_for_another_reason_is_retried_like_any_segment` |
| C04 | 404/410 classified Server, not Missing | `client/engine.rs` | killed | `counted_failure_kinds_follow_the_status` |
| C05 | 425 classified Server, not TooEarly | `client/engine.rs` | killed | `counted_failure_kinds_follow_the_status` |
| C06 | give-up `>=` -> `>` (cap off by one) | `client/engine.rs` | killed | `a_cap_of_zero_or_one_makes_the_first_failure_final`, `a_missing_full_length_last_segment_is_not_a_tail`, `a_missing_middle_segment_is_not_a_tail` |
| C07 | failure counter never grows | `client/engine.rs` | killed | `a_body_over_the_size_cap_is_a_counted_failure`, `a_missing_full_length_last_segment_is_not_a_tail`, `a_missing_middle_segment_is_not_a_tail` |
| C08 | init/index use the segment cap | `client/engine.rs` | killed | `after_a_fatal_everything_is_ignored`, `init_and_segment_failure_caps_are_independent` |
| C09 | window `<` -> `<=` (one request too many) | `client/engine.rs` | killed | `a_representation_switch_continues_on_the_new_representation_and_reannounces`, `a_switch_that_is_not_segment_aligned_is_marked_with_a_discontinuity`, `completion_order_and_window_do_not_change_the_samples` |
| C10 | a zero window is accepted | `client/config.rs` | killed | `a_zero_window_is_refused_by_validate_not_raised_to_one` |
| C11 | alternate rotation after 3 failures, not 2 | `client/engine.rs` | killed | `a_failing_alternate_is_rotated_away_after_two_failures`, `alternates_rotate_every_two_failures_in_a_fixed_order` |
| C12 | alternates never rotated | `client/engine.rs` | killed | `a_failing_alternate_is_rotated_away_after_two_failures`, `alternates_rotate_every_two_failures_in_a_fixed_order`, `alternates_that_all_fail_end_at_the_cap_having_tried_both` |
| C13 | consecutive-failure run not reset after a rotation | `client/engine.rs` | killed | `alternates_rotate_every_two_failures_in_a_fixed_order` |
| C14 | continuity signal ignored | `client/engine.rs` | killed | `continuity_naming_another_period_is_not_continuity`, `without_the_continuity_signal_the_same_boundary_is_a_discontinuity` |
| C15 | continuity ignores a changed init | `client/engine.rs` | killed | `continuity_with_a_different_init_url_is_not_continuous` |
| C16 | continuity ignores the AdaptationSet id | `client/engine.rs` | killed | `continuity_needs_the_same_adaptation_set_id` |
| C17 | no Discontinuity at a Period boundary | `client/engine.rs` | killed | `continuity_naming_another_period_is_not_continuity`, `continuity_needs_the_same_adaptation_set_id`, `continuity_with_a_different_init_url_is_not_continuous` |
| C18 | Discontinuity before the very first Period | `client/engine.rs` | killed | `a_representation_switch_continues_on_the_new_representation_and_reannounces`, `a_skipped_segment_is_one_discontinuity_and_the_rest_plays`, `a_switch_that_is_not_segment_aligned_is_marked_with_a_discontinuity` |
| C19 | Init re-announced across a continuous boundary | `client/engine.rs` | killed | `continuous_periods_join_without_a_discontinuity_or_a_second_init` |
| C20 | init identity keeps the URL query | `client/engine.rs` | killed | `init_identity_ignores_the_query` |
| C21 | origin pin never refuses | `client/engine.rs` | killed | `an_absolute_segment_template_cannot_escape_the_pin`, `cross_origin_urls_are_refused_when_pinned_and_never_requested` |
| C22 | origin comparison ignores the port | `client/engine.rs` | killed | `cross_origin_urls_are_refused_when_pinned_and_never_requested` |
| C23 | origin comparison ignores the scheme | `client/engine.rs` | killed | `cross_origin_urls_are_refused_when_pinned_and_never_requested` |
| C24 | MPD URL query appended to init and index too | `client/engine.rs` | killed | `the_mpd_url_query_is_appended_to_media_segments_only_when_the_mpd_asks` |
| C25 | a switch is always treated as aligned | `client/engine.rs` | killed | `a_switch_that_is_not_segment_aligned_is_marked_with_a_discontinuity` |
| C26 | switch continues one segment late | `client/engine.rs` | killed | `a_representation_switch_continues_on_the_new_representation_and_reannounces` |
| C27 | window slot never released on delivery | `client/engine.rs` | killed | `a_cross_origin_base_url_is_followed_by_default`, `a_failing_alternate_is_rotated_away_after_two_failures`, `a_gone_tail_ends_the_period_like_a_not_found_tail` |
| C28 | skipped segment leaves no Discontinuity | `client/engine.rs` | killed | `a_skipped_segment_is_one_discontinuity_and_the_rest_plays` |
| C29 | retry queued behind later requests | `client/engine.rs` | killed | `a_retried_resource_is_requested_before_anything_queued_behind_it` |
| C30 | newest segment requested first across lanes | `client/engine.rs` | killed | `with_a_window_of_one_requests_follow_the_media_timeline` |
| C31 | Period starts before its inits arrived | `client/engine.rs` | killed | `a_cross_origin_base_url_is_followed_by_default`, `a_failing_alternate_is_rotated_away_after_two_failures`, `a_gone_tail_ends_the_period_like_a_not_found_tail` |
| C32 | second lane reuses the first lane's track ids | `client/engine.rs` | killed | `a_cross_origin_base_url_is_followed_by_default`, `a_failing_alternate_is_rotated_away_after_two_failures`, `a_gone_tail_ends_the_period_like_a_not_found_tail` |
| C33 | segments held for an init are never demuxed | `client/engine.rs` | killed | `a_server_that_ignores_the_range_header_is_caught_on_the_init`, `a_transient_init_fault_recovers_with_every_sample`, `completion_order_and_window_do_not_change_the_samples` |
| C34 | a second delivery is not detected | `client/engine.rs` | killed | `protocol_misuse_is_a_typed_error_and_changes_nothing` |
| C35 | an unrequested delivery is accepted | `client/engine.rs` | killed | `protocol_misuse_is_a_typed_error_and_changes_nothing` |
| C36 | PeriodChanged carries start 0 | `client/engine.rs` | killed | `restart_boundary_is_one_discontinuity_before_the_new_periods_samples` |
| C37 | progressive MP4 segment not fatal | `client/engine.rs` | killed | `a_progressive_mp4_served_as_a_segment_is_fatal_at_once` |
| C38 | init without a complete moov accepted | `client/engine.rs` | killed | `rejection_reasons_are_typed` |
| C39 | structural media check bypassed | `client/engine.rs` | killed | `a_permanent_segment_fault_ends_after_the_cap_with_the_typed_fatal`, `a_transient_segment_fault_recovers_with_every_sample`, `counted_failure_kinds_follow_the_status` |
| C40 | size cap `>` -> `>=` | `client/engine.rs` | killed | `the_size_cap_accepts_a_body_of_exactly_the_cap` |
| C41 | ranged response length not checked | `client/engine.rs` | killed | `a_server_that_ignores_the_range_header_is_caught_on_the_init`, `a_short_or_overlong_sidx_response_is_a_length_rejection`, `a_short_subsegment_is_a_length_rejection_not_a_demux_of_half_a_fragment` |
| C42 | dynamic MPD accepted | `client/engine.rs` | killed | `a_dynamic_mpd_is_refused_cleanly_and_nothing_else_is_requested` |
| C43 | track set re-announced every Period | `client/engine.rs` | killed | `continuous_periods_join_without_a_discontinuity_or_a_second_init` |
| C44 | no encryption notice | `client/engine.rs` | killed | `a_protected_video_set_is_dropped_with_a_notice_and_the_audio_plays_alone_as_track_one` |
| C45 | failed resource cannot be retried | `client/engine.rs` | killed | `a_body_over_the_size_cap_is_a_counted_failure`, `a_failing_alternate_is_rotated_away_after_two_failures`, `a_missing_full_length_last_segment_is_not_a_tail` |
| C46 | byte ranges dropped from init/index requests | `client/engine.rs` | killed | `a_server_that_ignores_the_range_header_is_caught_on_the_init`, `a_short_or_overlong_sidx_response_is_a_length_rejection`, `a_short_subsegment_is_a_length_rejection_not_a_demux_of_half_a_fragment` |
| C47 | lane exhausted one segment late | `client/engine.rs` | killed | `a_cross_origin_base_url_is_followed_by_default`, `a_failing_alternate_is_rotated_away_after_two_failures`, `a_gone_tail_ends_the_period_like_a_not_found_tail` |
| C48 | dropped sets are not reported | `client/engine.rs` | killed | `a_protected_video_set_is_dropped_with_a_notice_and_the_audio_plays_alone_as_track_one`, `a_subtitle_set_is_reported_and_ignored`, `every_set_kind_the_client_cannot_play_is_reported_not_misplayed` |

## the live client

Each mutant is a one-line change to the core (`src/client/`, `src/timing/`, `src/address/`) applied on its own,
followed by `cargo nextest run -p dash-runtime --all-features --locked` over every test (the crate recompiled for each; the edit
was then reverted with `git checkout`). A mutant is **killed** when a test fails. [`mutants_live.py`](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/mutants_live.py) holds the edits
(`--dry` checks every pattern matches once).

Result: 54 of 60 mutants killed; 6 survive and are explained below the table.

| Id | DESIGN 8.4 row | File | Change | Result | Killed by |
|---|---|---|---|---|---|
| M01 | Availability | `timing/availability.rs` | `ticks_to_us(start_ticks.saturating_add(duration_ticks), time` -> `ticks_to_us(start_ticks, timescale),` | killed | closed_form_equals_brute_force_over_segment_formulas |
| M02 | Availability | `timing/availability.rs` | `.saturating_sub(ato_us) }` -> `.saturating_add(ato_us) }` | killed | availability_time_offset_makes_segments_available_earlier_only_when_applied, closed_form_equals_brute_force_over_segment_formulas |
| M03 | Availability | `timing/availability.rs` | `.saturating_add(tsb)     })` -> `.saturating_add(0)     })` | killed | public_formulas_on_hand_computed_numbers |
| M04 | Availability | `timing/live_edge.rs` | `s.available_from_us.is_some_and(\|a\| a <= utc_now_us)` -> `s.available_from_us.is_some_and(\|a\| a < utc_now_us)` | killed | livesim2_time_timeline_window_and_numbers |
| M05 | Availability | `timing/live_edge.rs` | `s.available_until_us.is_some_and(\|u\| u < utc_now_us)` -> `s.available_until_us.is_some_and(\|u\| u <= utc_now_us)` | killed | a_segment_is_in_the_window_through_its_availability_end_and_out_one_microsecond_later |
| M06 | Live edge | `timing/live_edge.rs` | `.saturating_sub(delay_us)         .saturating_sub(ast_us` -> `.saturating_add(delay_us)         .saturating_sub(ast_us` | killed | the_real_livesim2_refresh_pair_plays_across_the_update_without_gap_or_early_request, a_utc_server_behind_the_origin_joins_late_but_plays_cleanly |
| M07 | Live edge | `timing/live_edge.rs` | `pub const MIN_PRESENTATION_DELAY_US: i128 = 4 * MICROS_PER_S` -> `pub const MIN_PRESENTATION_DELAY_US: i128 = 0;` | killed | derived_presentation_delay_and_clamp |
| M08 | Live edge | `timing/live_edge.rs` | `Some(at.clamp(w.oldest, w.newest))` -> `Some(at)` | killed | closed_form_equals_brute_force_over_segment_formulas |
| M09 | Live edge | `address/plan.rs` | `Some(s) if s.start_us <= period_time_us => lo = mid + 1,` -> `Some(s) if s.start_us < period_time_us => lo = mid + 1,` | killed | livesim2_time_timeline_window_and_numbers |
| M10 | Clock | `timing/utc_timing.rs` | `seconds_us.saturating_add(half_second),` -> `seconds_us,` | killed | date_header_gets_the_half_second |
| M11 | Clock | `timing/utc_timing.rs` | `Timestamp::from_micros(exchange.sent.as_micros() + micros(half))` -> `Timestamp::from_micros(exchange.sent.as_micros().saturating_sub(micros(half)))` | killed | bodies_by_scheme, midpoint_and_uncertainty_follow_the_exchange |
| M12 | Clock | `timing/clock.rs` | `if policy.allow_downgrade {` -> `if true {` | killed | replacement_never_loses_the_most_trusted_anchor_under_random_offers, replacement_order |
| M13 | Clock | `timing/clock.rs` | `if diff > bars {` -> `if diff >= bars {` | killed | same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped |
| M14 | Clock | `timing/clock.rs` | `now_us.saturating_sub(old.mono_us) >= policy.resync_us` -> `now_us.saturating_sub(old.mono_us) > policy.resync_us` | killed | same_source_refines_only_when_at_least_as_precise_unless_stale_or_stepped |
| M15 | Refresh | `client/engine/live.rs` | `mup.map(\|m\| mid.saturating_add(m.max(floor)))` -> `mup.map(\|m\| mid.saturating_add(m))` | killed | minimum_update_period_zero_is_floored_at_one_second |
| M16 | Refresh | `client/engine/live.rs` | `(Some(n), Some(o)) if n < o` -> `(Some(n), Some(o)) if n > o` | killed | the_real_livesim2_refresh_pair_plays_across_the_update_without_gap_or_early_request |
| M17 | Refresh | `client/engine/live.rs` | `self.note_exchange(now_us, meta);         self.schedule_refr` -> `self.note_exchange(now_us, meta);         self.mpd_failed(no` | killed | an_unchanged_mpd_answers_304_and_the_conditional_headers_are_sent |
| M18 | Refresh | `client/engine/live.rs` | `validators = live.refresh.validators.clone();` -> `validators = MpdValidators::default();` | killed | an_unchanged_mpd_answers_304_and_the_conditional_headers_are_sent |
| M19 | Refresh | `client/engine/live.rs` | `(stale, live.refresh.body == bytes)` -> `(stale, false)` | killed | a_reset_descriptor_in_an_unchanged_mpd_resets_nothing |
| M20 | URLs | `client/engine/live.rs` | `live.refresh.redirect_url.clone()     }` -> `None     }` | killed | a_redirect_target_becomes_the_update_url_when_there_is_no_location |
| M21 | Errors | `client/engine/live.rs` | `\|\| from.is_some_and(\|f\| utc < f.saturating_add(grace));` -> `\|\| from.is_some_and(\|f\| utc < f);` | killed | a_404_inside_the_grace_window_is_early_and_after_it_is_missing |
| M22 | Errors | `client/engine/live.rs` | `status == Some(STATUS_TOO_EARLY)                 \|\| from` -> `false                 \|\| from` | killed | a_utc_server_ahead_of_the_origin_makes_early_requests_that_are_absorbed, a_425_is_never_counted_and_retried_at_250ms_doubling_to_one_second |
| M23 | Errors | `client/engine/live.rs` | `if until.is_some_and(\|u\| utc > u) {` -> `if false && until.is_some_and(\|u\| utc > u) {` | killed | a_response_that_arrives_after_its_segment_left_the_window_is_expired_not_counted |
| M24 | Errors | `client/engine.rs` | `if count >= self.max_failures(id) {` -> `if count > self.max_failures(id) {` | killed | a_cap_of_zero_or_one_makes_the_first_failure_final, a_permanent_init_fault_ends_after_the_cap_with_the_typed_fatal |
| M25 | Errors | `client/engine/live.rs` | `let delay = base.saturating_mul(1u64 << shift).min(cap);` -> `let delay = base.min(cap);` | killed | a_425_is_never_counted_and_retried_at_250ms_doubling_to_one_second |
| M26 | Errors | `client/engine/live.rs` | `let delay = base.saturating_mul(1u64 << shift).min(cap);` -> `let delay = base.saturating_mul(1u64 << shift);` | killed | a_425_is_never_counted_and_retried_at_250ms_doubling_to_one_second |
| M27 | Errors | `client/engine/live.rs` | `const EXPIRED_REJOIN_RUN: u32 = 3;` -> `const EXPIRED_REJOIN_RUN: u32 = 1_000_000;` | survived |  |
| M28 | Periods | `client/engine.rs` | `if !first && !continuous {             self.discontinuity();` -> `if !first && !continuous {}` | killed | continuity_naming_another_period_is_not_continuity, continuity_needs_the_same_adaptation_set_id |
| M29 | Periods | `client/engine.rs` | `SlotState::Marker => self.discontinuity(),` -> `SlotState::Marker => {}` | killed | a_switch_that_is_not_segment_aligned_is_marked_with_a_discontinuity |
| M30 | Availability | `client/engine/live.rs` | `if utc < from {                 return Candidate::Wait(from)` -> `if utc + 1_000_000 < from {                 return Candidate` | killed | the_ffmpeg_number_capture_plays_exactly_the_segments_the_clock_selects, the_ffmpeg_timeline_capture_joins_on_s_t_not_on_tfdt |
| M31 | Availability | `client/engine/live.rs` | `.unwrap_or(i128::MIN)                 .saturating_add(margin` -> `.unwrap_or(i128::MIN)                 .saturating_add(0);` | killed | the_availability_margin_delays_every_request_past_availability |
| M32 | Availability | `client/engine/live.rs` | `.with_availability_time_offset(self.dash.use_availability_ti` -> `.with_availability_time_offset(false);` | killed | use_availability_time_offset_requests_early_by_the_offset |
| M33 | Periods | `client/engine/live.rs` | `utc < ast.saturating_add(end).saturating_add(grace)` -> `false` | killed | expired_periods_dropping_out_of_the_mpd_do_not_disturb_playback, playing_through_two_boundaries_changes_period_twice_with_a_discontinuity_each |
| M34 | Errors | `client/engine.rs` | `self.outstanding < self.cfg.window()` -> `self.outstanding <= self.cfg.window()` | killed | completion_order_and_window_do_not_change_the_samples, the_window_fills_when_the_cap_allows_it |
| M35 | Memory | `client/engine.rs` | `.periods.first().is_some_and(\|p\| p.finished)` -> `.periods.first().is_some_and(\|_\| false)` | killed | twenty_four_hours_with_a_new_period_every_ten_minutes_keeps_every_collection_bounded |
| M36 | Memory | `client/engine.rs` | `while self.remembered_done.len() > MAX_REMEMBERED_DONE {` -> `while self.remembered_done.len() > usize::MAX {` | killed | twenty_four_hours_of_a_single_period_keeps_every_collection_bounded, twenty_four_hours_with_a_new_period_every_ten_minutes_keeps_every_collection_bounded |
| M37 | Refresh | `client/engine/live.rs` | `old.availability_start_time_us != new.availability_start_tim` -> `false` | killed | an_availability_start_change_is_an_mpd_reset_and_rejoins_the_live_edge |
| M38 | Clock | `client/engine/live.rs` | `let stepped = matches!(outcome, OfferOutcome::Adopted(AdoptR` -> `let stepped = false && matches!(outcome, OfferOutcome::Adopt` | survived |  |
| M39 | Clock | `client/utc_sampler.rs` | `let head_refused = inflight.method == UtcMethod::Head` -> `let head_refused = false && inflight.method == UtcMethod::He` | killed | head_refused_with_405_is_reissued_as_get_and_still_anchors |
| M40 | Clock | `client/utc_sampler.rs` | `if !inflight.rtt_retried => {` -> `if true => {` | killed | a_utc_round_trip_over_the_limit_is_discarded_and_retried_once |
| M41 | Clock | `client/utc_sampler.rs` | `deadline: now.checked_add(cfg.utc_timeout),` -> `deadline: Some(now),` | killed | the_real_livesim2_refresh_pair_plays_across_the_update_without_gap_or_early_request, a_utc_round_trip_inside_the_limit_is_used_with_a_wider_error_bar |
| M42 | Clock | `client/engine/live.rs` | `sampler.wait_deadline = now.checked_add(self.dash.utc_wait);` -> `sampler.wait_deadline = Some(now);` | killed | the_real_livesim2_refresh_pair_plays_across_the_update_without_gap_or_early_request, a_utc_round_trip_inside_the_limit_is_used_with_a_wider_error_bar |
| M43 | Clock | `client/engine/live.rs` | `const FORCED_RESYNC_MIN_GAP: core::time::Duration = core::time::Duration::from_secs(30);` -> `const FORCED_RESYNC_MIN_GAP: core::time::Duration = core::time::Duration::from_secs(0);` | killed | randomised_sessions_never_panic_and_keep_their_invariants |
| M44 | Clock | `client/engine/live.rs` | `if self.clock.anchor().is_none() {             self.go_fatal` -> `if false {             self.go_fatal(FatalKind::ClockUnavail` | killed | a_dynamic_mpd_with_no_clock_source_is_fatal_and_nothing_else_is_requested, no_clock_source_at_all_is_a_typed_fatal_error |
| M45 | Clock | `client/engine/live.rs` | `let host_first = self.dash.clock_policy == DashClockPolicy::` -> `let host_first = false && self.dash.clock_policy == DashCloc` | killed | prefer_host_keeps_the_host_clock_through_a_forced_resync, prefer_host_uses_the_host_clock_and_never_asks_a_utc_server |
| M46 | Clock | `client/utc_sampler.rs` | `if let Some(url) = accept(v) {                         last.` -> `if let Some(url) = accept(v) {                         first` | killed | http_head_is_tried_after_the_other_http_schemes |
| M47 | Periods | `client/engine.rs` | `.ok_or(Error::NotSwitchable)?,             };` -> `.unwrap_or(0),             };` | survived |  |
| M48 | Errors | `client/engine/live.rs` | `if let Some((pi, li, _)) = self.rep_loc.get(&rep).copied()  ` -> `if let Some((pi, li, _)) = self.rep_loc.get(&rep).copied()  ` | survived |  |
| M49 | Periods | `client/engine/live.rs` | `&& m.media_presentation_duration.is_none()` -> `&& true` | killed | a_media_presentation_duration_ends_a_dynamic_presentation |
| M50 | Refresh | `client/engine/live.rs` | `self.force_refresh_after(now_us, wait);` -> `let _ = wait;` | killed | a_timeline_that_runs_out_before_the_next_refresh_forces_one |
| M51 | Clock | `client/engine/live.rs` | `ClockSource::UtcTiming,             now_us,             Offe` -> `ClockSource::Host,             now_us,             OfferPoli` | killed | a_utc_round_trip_inside_the_limit_is_used_with_a_wider_error_bar, a_utc_server_ahead_of_the_origin_makes_early_requests_that_are_absorbed |
| M52 | Refresh | `client/engine/live.rs` | `l.refresh.last_request_us = Some(meta.sent_us.min(meta.recei` -> `` | killed | a_timeline_that_runs_out_before_the_next_refresh_forces_one, minimum_update_period_zero_is_floored_at_one_second |
| M53 | Periods | `client/engine.rs` | `(exhausted && !self.period_open(pi, now_us))` -> `exhausted` | killed | the_real_livesim2_refresh_pair_plays_across_the_update_without_gap_or_early_request |
| M54 | Refresh | `client/engine/live.rs` | `if !self.mpd_inflight \|\| self.live.is_none() {             r` -> `if self.live.is_none() {             return Err(Error::MpdNo` | survived |  |
| M55 | Availability | `client/engine/live.rs` | `Some(a) if a > utc => Candidate::Wait(a),` -> `Some(a) if a >= utc => Candidate::Wait(a),` | survived |  |
| M56 | Errors | `client/engine/live.rs` | `if from.is_some_and(\|f\| utc >= f) {             self.request` -> `if false {             self.request_resync(now_us);` | killed | an_early_answer_the_clock_disagrees_with_asks_for_a_resync, early_answers_trigger_a_rate_limited_clock_resync_even_without_periodic_resync |
| M57 | Number | `address/plan.rs` | `let number = start_number.saturating_add(index);` -> `let number = start_number.saturating_add(index + 1);` | killed | extreme_inputs_never_panic_or_wrap |
| M58 | Timeline | `address/plan.rs` | `i128::from(s.time) - i128::from(self.pto),                  ` -> `i128::from(s.time),                     s.duration,         ` | killed | twenty_four_hours_with_a_new_period_every_ten_minutes_keeps_every_collection_bounded, playing_through_two_boundaries_changes_period_twice_with_a_discontinuity_each |
| M59 | Live edge | `timing/live_edge.rs` | `count.checked_sub(1) }` -> `Some(count) }` | killed | closed_form_equals_brute_force_over_segment_formulas, extreme_inputs_never_panic_or_wrap |
| M60 | Live edge | `client/engine/live.rs` | `Some(fetch.saturating_add(mup))` -> `None` | killed | a_trailing_negative_repeat_runs_to_the_fetch_time_plus_the_update_period |

Survivors:

- M27 (rejoin after 3 expiries becomes never) and M48 (the expiry run is not reset by a delivery): the effect is which segment a lane skips to after repeated expiry, which only a long adversarial schedule distinguishes; the single-expiry skip, the sleep and the late-response cases are tested.
- M38 (a `UTCTiming` step does not force a refresh): another forced refresh (an early or missing answer) fires in the same scenarios, so the extra trigger is not isolated by a black-box test.
- M47 (switching a Representation when the listed segments are used up): the fallback is exercised only when the lists are exhausted at the instant of the switch; the test hits it on some timings, not deterministically.
- M54 (`on_mpd_unchanged` without a request awaited): guarded twice (`live.is_none()`), the second guard makes the first redundant for a static client; a live client in that state is not reachable from the public API without a pending request.
- M55 (`a > utc` to `a >= utc` for the first-segment wake): equivalent; at equality the segment is already available and the lane is then evaluated as ready on the next pass.

Rows of DESIGN 8.4 not repeated here: `$Number$`, Timeline and URLs are in the core table, Containers and the Period/URL rows of the static client in the static client's table; the adapter-level `Retry-After` row belongs to the `broadcast-client` adapter (W-e).

[client]: https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/CLIENT.md
[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/README.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/MUTATION-TABLES.md
