#!/usr/bin/env bash
# Runs every external-oracle suite with each REQUIRE flag set and fails when a
# suite skipped for want of a tool. An oracle that skips proves nothing, so a
# `SKIP` line in the output is a failure here. The soak opt-ins are allowed in
# both modes; the macOS-only `mediastreamvalidator` skips are allowed in `ci`
# only, where no such tool can exist. Only cargo's own exit status marks a suite
# failed, so an expected-panic test that passed is never misread.
#
# Outside tools are picked by variable, never by PATH order (issue #4610). Every
# tool honours RUST_BROADCAST_<TOOL> (FFMPEG, FFPROBE, MEDIAMTX,
# SRT_LIVE_TRANSMIT, ...), and two capabilities have their own variable because
# one machine can hold two builds of a tool:
#   RUST_BROADCAST_FFPROBE_DASH  an ffprobe with the `dash` demuxer (libxml2)
#   RUST_BROADCAST_FFMPEG_WHIP   an OpenSSL-only ffmpeg 7.1+ with the `whip` muxer
#                                (a GnuTLS build publishes a P-224 DTLS certificate)
#   RUST_BROADCAST_FFMPEG_EFLV   an ffmpeg 7.1+ with its ffprobe beside it, which
#                                reads and writes Enhanced RTMP audio and
#                                multitrack FLV (Ubuntu 24.04 ships 6.1)
# The GStreamer suite runs the Python that RUST_BROADCAST_GST_PYTHON names (else
# python3), which needs GStreamer's bindings: on macOS a virtual environment with
# the wheels gstreamer_libs, gstreamer_plugins and gstreamer_python.
# This script keeps a value you set (and fails, naming it, when that build lacks
# the capability), else discovers one from PATH, the Homebrew prefixes and the
# generic RUST_BROADCAST_FFPROBE / RUST_BROADCAST_FFMPEG, exports it for the
# tests, and fails naming the variable when no tool qualifies.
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
export SRT_REQUIRE_LIBSRT=1 RIST_REQUIRE_LIBRIST=1 MULTIMUX_ALLOW_ORACLE_SKIP=
export REQUIRE_FFMPEG_WHIP=1 REQUIRE_FFPROBE_DASH=1 REQUIRE_FFMPEG_ORACLE=1 REQUIRE_TSHARK=1 REQUIRE_XMLLINT=1 REQUIRE_BUN=1 REQUIRE_GSTREAMER=1

tool_var() { printf 'RUST_BROADCAST_%s' "$(printf '%s' "$1" | tr 'a-z-' 'A-Z_')"; }

tool_program() {
  local var
  var="$(tool_var "$1")"
  if [ -n "${!var:-}" ]; then printf '%s' "${!var}"; else command -v "$1" 2>/dev/null || true; fi
}

whip_capable() {
  local ffmpeg="$1" muxers buildconf
  muxers="$("$ffmpeg" -hide_banner -muxers 2>/dev/null)" || return 1
  buildconf="$("$ffmpeg" -hide_banner -buildconf 2>/dev/null)" || return 1
  printf '%s\n' "$muxers" | grep -qE '^ *E[A-Za-z. ]* +whip +' || return 1
  printf '%s\n' "$buildconf" | grep -q -- '--enable-openssl' || return 1
  ! printf '%s\n' "$buildconf" | grep -q -- '--enable-gnutls'
}

# eflv_capable <ffmpeg>: version 7.1 or later (Enhanced RTMP audio, multitrack),
# with an ffprobe of the same build beside it.
eflv_capable() {
  local version major minor
  [ -x "$(dirname "$1")/ffprobe" ] || return 1
  version="$("$1" -hide_banner -version 2>/dev/null | head -n 1 | sed -E 's/^ffmpeg version n?([0-9]+)\.([0-9]+).*/\1 \2/')" || return 1
  read -r major minor <<<"$version"
  [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] || return 1
  [ "$major" -gt 7 ] || { [ "$major" -eq 7 ] && [ "$minor" -ge 1 ]; }
}

dash_capable() {
  "$1" -hide_banner -demuxers 2>/dev/null | grep -qE '^ *D[A-Za-z. ]* +dash +'
}

# resolve_capability <capability var> <generic tool> <check fn> <fallback paths...>
resolve_capability() {
  local var="$1" generic="$2" check="$3" candidate
  shift 3
  if [ -n "${!var:-}" ]; then
    "$check" "${!var}" && return 0
    echo "run-oracles: $var=${!var} does not have the required capability" >&2
    return 1
  fi
  for candidate in "$(tool_program "$generic")" "$@"; do
    if [ -n "$candidate" ] && "$check" "$candidate"; then
      export "$var=$candidate"
      echo "run-oracles: $var=$candidate"
      return 0
    fi
  done
  echo "run-oracles: no ${generic} qualifies: set $var to one that has the capability" >&2
  return 1
}

capability_failed=0
resolve_capability RUST_BROADCAST_FFMPEG_WHIP ffmpeg whip_capable \
  /opt/homebrew/bin/ffmpeg /usr/local/bin/ffmpeg || capability_failed=1
resolve_capability RUST_BROADCAST_FFMPEG_EFLV ffmpeg eflv_capable \
  "$(dirname "${RUST_BROADCAST_FFMPEG_WHIP:-.}")/ffmpeg" /opt/homebrew/bin/ffmpeg \
  /usr/local/bin/ffmpeg || capability_failed=1
resolve_capability RUST_BROADCAST_FFPROBE_DASH ffprobe dash_capable \
  /opt/homebrew/opt/ffmpeg-full/bin/ffprobe /opt/homebrew/bin/ffprobe /usr/local/bin/ffprobe || capability_failed=1
[ "$capability_failed" -eq 0 ] || exit 1

tools=(ffprobe ffmpeg MP4Box mp4dump mp4decrypt tsp tsanalyze srt-live-transmit ristsender ristreceiver xmllint mediamtx tshark text2pcap bun cmaf-ingest-receiver)
[ "$mode" = local ] && tools+=(mediastreamvalidator)
missing=()
for t in "${tools[@]}"; do
  [ -n "$(tool_program "$t")" ] || missing+=("$t ($(tool_var "$t"))")
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "run-oracles: missing oracle tools (on PATH, or named by the variable in brackets): ${missing[*]}" >&2
  exit 1
fi

allowed_skip='RUST_BROADCAST_SOAK'
[ "$mode" = ci ] && allowed_skip="$allowed_skip|mediastreamvalidator"
skip_pattern='(^|[[:space:]:])SKIP(PED)?([[:space:]:]|$)'

scratch_root="${RUST_BROADCAST_SCRATCH:-${TMPDIR:-/tmp}}"
mkdir -p "$scratch_root"
log_dir="$(mktemp -d "$scratch_root/run-oracles.XXXXXX")"
failed=0
skipped=0
suite_env=()

suite() {
  local name="$1"
  shift
  local log="$log_dir/$name.log"
  echo "::group::oracle suite $name"
  if env ${suite_env[@]+"${suite_env[@]}"} cargo test "$@" >"$log" 2>&1; then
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
  ffmpeg_oracle timeline_oracle cli_binary cli_discontinuity damage_matrix \
  display_demux display_mux paff_pairing progressive uuid_child_roundtrip \
  dash_mpd fmp4_frag_layouts hdr10plus
# Every suite that writes or reads Enhanced RTMP FLV (E-RTMP audio, multitrack,
# ModEx: ffmpeg 7.1 and later) runs on the RUST_BROADCAST_FFMPEG_EFLV build and
# its ffprobe, never on a distro 6.1 (CI: BtbN's pinned 8.1 build). The
# cli_matrix FLV cells are E-FLV outputs read back by ffprobe.
eflv_bin="$(dirname "$RUST_BROADCAST_FFMPEG_EFLV")"
suite_env=("RUST_BROADCAST_FFMPEG=$eflv_bin/ffmpeg" "RUST_BROADCAST_FFPROBE=$eflv_bin/ffprobe")
suite transmux-eflv -p transmux "${common[@]}" --test it -- "${nocap[@]}" eflv_oracle cli_matrix
suite rtmp-runtime-ertmp -p rtmp-runtime "${common[@]}" --test it -- "${nocap[@]}" ertmp_live
suite broadcast-client-ertmp -p broadcast-client "${common[@]}" --test it -- "${nocap[@]}" rtmp_mediamtx
suite multimux-ertmp -p multimux "${common[@]}" --test it -- "${nocap[@]}" push_rtmp_ertmp
suite_env=()
suite isobmff -p isobmff "${common[@]}" --test it -- "${nocap[@]}" \
  ffprobe_agreement quicktime_write writer_fragmented container_child_order \
  nal_video_evidence schm_tenc_and_senc_fields subtitle_evidence mpegh_evidence uncv_evidence identifier_evidence
suite broadcast-bitstream -p broadcast-bitstream "${common[@]}" --test config_builders_vs_tools -- "${nocap[@]}"
# The header oracles (AV1; H.264, H.265 and H.266) read FFmpeg's trace_headers
# log, whose format is the FFmpeg 8.1 one they were written against, and
# Ubuntu's FFmpeg does not read H.266: run them with the pinned 8.1 build the
# WHIP suites already resolve, ffprobe beside it.
RUST_BROADCAST_FFMPEG="${RUST_BROADCAST_FFMPEG_WHIP}" \
  RUST_BROADCAST_FFPROBE="$(dirname "${RUST_BROADCAST_FFMPEG_WHIP}")/ffprobe" \
  suite broadcast-bitstream-headers -p broadcast-bitstream "${common[@]}" --test av1_trace_oracle \
  --test trace_headers_oracle --test param_set_writer_tools -- "${nocap[@]}"
suite mpeg-ts -p mpeg-ts "${common[@]}" --tests -- "${nocap[@]}"
suite ts-fix -p ts-fix "${common[@]}" --tests -- "${nocap[@]}"
suite ts-remux -p ts-remux "${common[@]}" --tests -- "${nocap[@]}"
suite dvb-conformance -p dvb-conformance "${common[@]}" --tests -- "${nocap[@]}"
suite compliance-probe -p compliance-probe "${common[@]}" --tests -- "${nocap[@]}"
suite srt-runtime -p srt-runtime "${common[@]}" --tests -- "${nocap[@]}" libsrt
suite rist-runtime -p rist-runtime "${common[@]}" --test it -- "${nocap[@]}" librist_main_interop
suite broadcast-client -p broadcast-client "${common[@]}" --test it -- "${nocap[@]}" \
  srt_wire rtsp_avsync rtsp2_gstreamer rtsp2_mediamtx
suite rtsp-runtime -p rtsp-runtime "${common[@]}" --test it -- "${nocap[@]}" v2::gstreamer v2::version_peers
suite media-doctor-xsd -p media-doctor "${common[@]}" --test it -- "${nocap[@]}" \
  dvb_dash::xmllint_oracle
suite rtmp-runtime -p rtmp-runtime "${common[@]}" --test it -- "${nocap[@]}" ffmpeg_publish::
# The ST 2110 fixtures are ffmpeg 8.1 output and the suite regenerates their
# frames and samples; the pinned 8.1 build (the WHIP one) makes the same bytes,
# the distribution's 6.1 is not promised to.
RUST_BROADCAST_FFMPEG="$RUST_BROADCAST_FFMPEG_WHIP" \
  suite rtp-packet -p rtp-packet "${common[@]}" --test it -- "${nocap[@]}" st2110
suite dash-runtime -p dash-runtime "${common[@]}" --test it -- "${nocap[@]}" cmcd_oracle
# The ST 2022-7 fixture is ffmpeg 8.1 output and the test regenerates its
# samples: run it with the pinned 8.1 build, as the ST 2110 suite does.
RUST_BROADCAST_FFMPEG="$RUST_BROADCAST_FFMPEG_WHIP" \
  suite st2022 -p st2022 "${common[@]}" --test st2022_7_merge -- "${nocap[@]}" \
  merged_l24_samples_match_ffmpeg_pcm
suite caption-convert -p caption-convert "${common[@]}" --test it -- "${nocap[@]}" webvtt_cc_fixture
suite multimux -p multimux "${common[@]}" --test it -- "${nocap[@]}" \
  emsg_mp4box dovi_route hdr10_route hdr10plus_route smooth_oracle smooth_output \
  ts_hls_oracle cold_playlist_hold rtp_ffmpeg_route whip_ffmpeg whep_mediamtx \
  webrtc_client_mediamtx rtsp_server_ffmpeg
suite multimux-program -p multimux "${common[@]}" --test cli_webrtc -- "${nocap[@]}"
# The DASH-IF Interface-2 live oracles are lib tests (`seam_tests`): ffmpeg
# pushes DASH and HLS to the receiver route and ffprobe reads them back; the
# DASH read-back needs an ffprobe with the dash demuxer (RUST_BROADCAST_FFPROBE_DASH
# names one when the PATH ffprobe lacks it, as Homebrew's default build does).
suite multimux-interface2 -p multimux "${common[@]}" --lib -- "${nocap[@]}" \
  dashif_interface2_e2e
# SRT encryption of the `srt` input and `srt_push` against srt-live-transmit:
# both directions, a wrong passphrase, key refresh, reconnect and loss.
suite multimux-srt -p multimux "${common[@]}" --lib -- "${nocap[@]}" srt_encryption
# Every MPD the DASH-IF ingest sources push, through xmllint and the ed6 schema.
suite dash-runtime-xsd -p dash-runtime "${common[@]}" --test it -- "${nocap[@]}" pushed_mpd_xsd
# What the DASH-IF Interface-1 producer pushes, decoded by FFmpeg: a mid-GOP
# start, lost media filled or left as a gap, the last segment
# (REQUIRE_FFMPEG / REQUIRE_FFPROBE, set above, make a missing tool a failure).
# The CMAF decode oracle reads the packets back with the pinned ffmpeg 8.1
# (the WHIP build): the distribution's 6.1 prints a packet field this suite
# does not read as a number.
RUST_BROADCAST_FFMPEG="$RUST_BROADCAST_FFMPEG_WHIP" \
  RUST_BROADCAST_FFPROBE="${RUST_BROADCAST_FFMPEG_WHIP:+${RUST_BROADCAST_FFMPEG_WHIP%/*}/ffprobe}" \
  suite dash-runtime-cmaf-decode -p dash-runtime "${common[@]}" --test it -- "${nocap[@]}" cmaf_source
# livesim2's cmaf-ingest-receiver (go install
# github.com/Dash-Industry-Forum/livesim2/cmd/cmaf-ingest-receiver@v1.15.3, the
# version, module hash and Go toolchain the CI oracles job pins) is the DASH-IF
# Interface-1 reference receiver of the dashif_cmaf_push output: both namings
# are pushed to it, its log is read for errors and FFmpeg decodes what it
# stored; our own receiver takes the push too.
suite multimux-livesim2 -p multimux "${common[@]}" --lib -- "${nocap[@]}" dashif_cmaf_push_e2e

if [ "$mode" = local ]; then
  suite media-doctor-msv -p media-doctor "${common[@]}" --test mediastreamvalidator_oracle -- "${nocap[@]}"
  suite hls-runtime-msv -p hls-runtime "${common[@]}" --test it -- "${nocap[@]}" \
    frame_rate origin_hardening
  suite dvr-runtime-msv -p dvr-runtime "${common[@]}" --test it -- "${nocap[@]}" hls_oracle
fi

if [ "$failed" -ne 0 ] || [ "$skipped" -ne 0 ]; then
  echo "run-oracles: logs kept in $log_dir"
  exit 1
fi
rm -rf "$log_dir"
echo "run-oracles: every oracle suite ran and passed"
