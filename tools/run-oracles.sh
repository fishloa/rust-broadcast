#!/usr/bin/env bash
# Runs every external-oracle suite with each REQUIRE flag set and fails when a
# suite skipped for want of a tool. An oracle that skips proves nothing, so a
# `SKIP` line in the output is a failure here. The soak opt-ins are allowed in
# both modes; the macOS-only `mediastreamvalidator` skips are allowed in `ci`
# only, where no such tool can exist; the Homebrew ffmpeg's missing `dash` demuxer is allowed in `local` only, because the Ubuntu one has it and `ci` must exercise it; the Ubuntu ffmpeg's missing `whip` muxer (FFmpeg 7.1) is allowed in `ci` only, and `local` requires it (REQUIRE_FFMPEG_WHIP). Only cargo's own exit status marks a suite
# failed, so an expected-panic test that passed is never misread.
#
# Usage: tools/run-oracles.sh [ci|local]
#   ci     the lane the `oracles` job in ci.yml runs on a Linux runner
#   local  ci plus the suites that need Apple's `mediastreamvalidator`
#          (macOS only); the release engineer runs this before every tag
#          (docs/RELEASE-AUDIT.md)
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

mode="${1:-ci}"
case "$mode" in ci | local) ;; *) echo "usage: $0 [ci|local]" >&2; exit 2 ;; esac

export REQUIRE_EXTERNAL_TOOLS=1 REQUIRE_FFPROBE=1 REQUIRE_FFMPEG=1 REQUIRE_TSDUCK=1
export SRT_REQUIRE_LIBSRT=1 MULTIMUX_ALLOW_ORACLE_SKIP=
[ "$mode" = local ] && export REQUIRE_FFMPEG_WHIP=1

tools=(ffprobe ffmpeg MP4Box mp4dump mp4decrypt tsp tsanalyze srt-live-transmit xmllint mediamtx)
[ "$mode" = local ] && tools+=(mediastreamvalidator)
missing=()
for t in "${tools[@]}"; do command -v "$t" >/dev/null 2>&1 || missing+=("$t"); done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "run-oracles: missing oracle tools on PATH: ${missing[*]}" >&2
  exit 1
fi

allowed_skip='RUST_BROADCAST_SOAK'
if [ "$mode" = ci ]; then
  allowed_skip="$allowed_skip|mediastreamvalidator|has no whip muxer"
else
  allowed_skip="$allowed_skip|has no .?dash.? demuxer"
fi
skip_pattern='(^|[[:space:]:])SKIP(PED)?([[:space:]:]|$)'

log_dir="$(mktemp -d "${TMPDIR:-/tmp}/run-oracles.XXXXXX")"
failed=0
skipped=0

suite() {
  local name="$1"
  shift
  local log="$log_dir/$name.log"
  echo "::group::oracle suite $name"
  if cargo test "$@" >"$log" 2>&1; then
    tail -n 3 "$log"
  else
    cat "$log"
    echo "run-oracles: suite $name FAILED (cargo test exit status; see $log)" >&2
    failed=1
  fi
  local hits
  hits="$(grep -nE "$skip_pattern" "$log" | grep -Ev '^[0-9]+:test ' | grep -Ev "$allowed_skip" || true)"
  if [ -n "$hits" ]; then
    echo "$hits" | sed "s|^|run-oracles: $name $log:|" >&2
    echo "run-oracles: suite $name skipped an oracle (lines above)" >&2
    skipped=1
  fi
  echo "::endgroup::"
}

common=(--all-features --locked)
nocap=(--nocapture)

suite transmux -p transmux "${common[@]}" --test it -- "${nocap[@]}" \
  cenc_ ts_mux ts_hls audio_srat opus_isobmff vp8_isobmff ts_vvc_ac4_carriage \
  ffmpeg_oracle timeline_oracle cli_binary cli_discontinuity cli_matrix damage_matrix \
  display_demux display_mux paff_pairing progressive uuid_child_roundtrip \
  dash_mpd fmp4_frag_layouts hdr10plus
suite isobmff -p isobmff "${common[@]}" --test it -- "${nocap[@]}" \
  ffprobe_agreement quicktime_write writer_fragmented container_child_order
suite mpeg-ts -p mpeg-ts "${common[@]}" --tests -- "${nocap[@]}"
suite ts-fix -p ts-fix "${common[@]}" --tests -- "${nocap[@]}"
suite ts-remux -p ts-remux "${common[@]}" --tests -- "${nocap[@]}"
suite dvb-conformance -p dvb-conformance "${common[@]}" --tests -- "${nocap[@]}"
suite compliance-probe -p compliance-probe "${common[@]}" --tests -- "${nocap[@]}"
suite srt-runtime -p srt-runtime "${common[@]}" --tests -- "${nocap[@]}" libsrt
suite broadcast-client -p broadcast-client "${common[@]}" --test it -- "${nocap[@]}" \
  srt_wire rtsp_avsync
suite rtmp-runtime -p rtmp-runtime "${common[@]}" --test it -- "${nocap[@]}" ffmpeg_publish
suite caption-convert -p caption-convert "${common[@]}" --test it -- "${nocap[@]}" webvtt_cc_fixture
suite multimux -p multimux "${common[@]}" --test it -- "${nocap[@]}" \
  emsg_mp4box dovi_route hdr10_route hdr10plus_route smooth_oracle smooth_output \
  ts_hls_oracle cold_playlist_hold rtp_ffmpeg_route whip_ffmpeg whep_mediamtx \
  webrtc_client_mediamtx rtsp_server_ffmpeg

if [ "$mode" = local ]; then
  suite media-doctor-msv -p media-doctor "${common[@]}" --test mediastreamvalidator_oracle -- "${nocap[@]}"
  suite hls-runtime-msv -p hls-runtime "${common[@]}" --test it -- "${nocap[@]}" \
    frame_rate origin_hardening
  suite dvr-runtime-msv -p dvr-runtime "${common[@]}" --test it -- "${nocap[@]}" hls_oracle
fi

echo "run-oracles: logs in $log_dir"
if [ "$failed" -ne 0 ] || [ "$skipped" -ne 0 ]; then
  exit 1
fi
echo "run-oracles: every oracle suite ran and passed"
