# Migrating from the 2026-11-23 releases (draft)

This is the draft migration guide for the next release of the workspace. It
describes what a caller of the crates as released on 2026-11-23 meets when it
moves to the current `main`, grouped by theme and then by crate. It claims no
version numbers: the numbers are chosen when the release is called. Each
crate's `CHANGELOG.md` under `[Unreleased]` is the complete list; this page
shows the shape of each change with a before and after.

Crates that have never been published (`broadcast-core`, `broadcast-codec`,
`broadcast-bitstream`, `broadcast-matroska`, `broadcast-net`, `isobmff`,
`isobmff-tokio`, `ts-remux`) have no earlier release to migrate from. What
moved into them from published crates is listed under "Types moved" below.

## 1. Every limit is supplied by the caller

No library type holds a limit, cap, window, queue depth or timeout of its own
any more. A `*Limits`, `*Bounds`, `*Timings` or `*Tuning` value is a
`#[non_exhaustive]` struct with no `Default`, built from the deployment
class's preset (`for_profile(broadcast_core::Profile::…)`) and its `with_*`
setters, and it is a required argument of the constructor or parse function
that uses it (see section 18 for why a struct literal no longer compiles). Where a bound has
no sensible "none", there is no `Option`/`None` meaning unlimited; a caller
that really wants an unreachable bound states one. The application crates
(`multimux`, `multimux-cli`, `transmux`'s CLI, `media-doctor`'s CLI,
`dvb-tools`, `ts-fix`) hold today's numbers as their own documented defaults,
so their configuration files behave as before.

`broadcast-hls`: the playlist parse takes the caller's `Limits`.

```rust
// before
let playlist = MediaPlaylist::parse(&text)?;
// after
use broadcast_hls::limits::Limits;
let limits = Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_playlist_bytes(1 << 20)
    .with_max_segments(10_000)
    .with_max_segment_bytes(1 << 20);
let playlist = MediaPlaylist::parse(&text, &limits)?;
```

`mpeg-pes`: the PES reassembly cap is the caller's.

```rust
// before
let mut asm = PesAssembler::new();          // 16 MiB cap, with_max_unit_size to change it
// after
let mut asm = PesAssembler::new(max_unit_size);
```

`mpeg-ps`: `PsLimits` is a literal; `PsLimits::new`, `Default` and
`with_max_pes_bytes` are gone. `MAX_PES_BYTES` (the protocol maximum a 16-bit
`PES_packet_length` can describe) is exported at the crate root.

```rust
// before
let limits = PsLimits::default().with_max_pes_bytes(1 << 20);
// after
let limits = PsLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES);
```

`mpeg-ts`: `reader::PacketReader::new(reader, chunk_len, resync)` takes the
read chunk length (`NonZeroUsize`) and a `ResyncConfig`; `READ_CHUNK_LEN` is
gone.

`broadcast-auth`: Digest verifiers state their nonce lifetime and replay
table; the verifier's clock is an argument.

```rust
// before
let v = Verifier::digest("admin", "pw", "cameras")?;   // 5-minute nonces, fixed table
// after
use broadcast_auth::DigestLimits;
let v = Verifier::digest(
    "admin", "pw", "cameras",
    DigestLimits::for_profile(broadcast_core::Profile::Server)
        .with_nonce_lifetime(Duration::from_secs(300))
        .with_nc_capacity(4096),
    jiff::Timestamp::now,
)?;
```

`AuthState::new` takes an `AuthLimits`; `parse_challenges` takes
`max_challenges`; `Verifier::signed_url(keys, clock)` takes the clock and
`Verifier::with_clock` is deleted.

`dvb-si`:

```rust
// before
let demux = SiDemux::new(SiDemuxConfig::default());          // gate capacity fixed
let reasm = ModuleReassembler::new();
// after
let config = SiDemuxConfig::for_profile(broadcast_core::Profile::Server).with_gate_capacity(NonZeroUsize::new(65_536).unwrap());
let reasm = ModuleReassembler::new(ReassemblerLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_module_size(max_module_size)
    .with_max_total_bytes(max_total_bytes)
    .with_max_slots(max_slots)
    .with_max_idle(max_idle));
```

`EitCollector::new(max_logical_keys)`, `SectionSetCollector::new(max_partial_keys)`,
`EpgStore::new(EpgLimits)` and `PresentEventTracker::new(.., queue_cap)` take
their caps likewise; the `with_max_*` setters and `DEFAULT_MAX_*` constants are
deleted.

`transmux`:

```rust
// before
let demux = StreamingTsDemux::new();
let mp4 = Mp4DemuxConfig::default();
let pkt = RtpPacketiserStage::with_mtu(1400);
let dash = DashPackager::default();                         // wrote minBufferTime 2 s
// after
let demux = StreamingTsDemux::new(TsDemuxLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_pes_unit_bytes(max_pes_unit_bytes)
    .with_max_probe_backlog_bytes(max_probe_backlog_bytes)
    .with_max_probe_backlog_total_bytes(max_probe_backlog_total_bytes)
    .with_max_unattributed_bytes(max_unattributed_bytes));
let mp4 = Mp4DemuxConfig::new(isobmff_limits);
let pkt = RtpPacketiserStage::new(mtu);
let dash = DashPackager::new(Duration::from_secs(2));       // MPD@minBufferTime
```

Also required now: `PendingLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_samples(max_samples)
    .with_max_bytes(max_bytes)` as the last
argument of every segmenter constructor, `MatroskaDemuxConfig::for_profile(profile)` (with `with_max_held_bytes`),
`StreamingPsDemux::new(PsDemuxLimits)` (whose `new` takes
`fallback_frame_duration`), `RtpStreamLimits::for_profile(..)` with `.with_max_track_wall_skew(..)`
and `.with_max_loss_events(..)`, and a capacity for `SegmentSummaryLog`.

`rtmp-runtime`: `ChunkAssembler::new(ChunkLimits)`, and
`RtmpServerConfig::for_profile(broadcast_core::Profile::Server).with_limits(ServerLimits).with_chunk_size(chunk_size).with_window_ack_size(window_ack_size).with_peer_bandwidth(peer_bandwidth)`
/ `RtmpClientConfig::for_profile(broadcast_core::Profile::Server).with_limits(ClientLimits).with_chunk_size(chunk_size).with_window_ack_size(window_ack_size).with_play_buffer(play_buffer)`
replace the `Default`s. Every `DEFAULT_*` and `MAX_*` constant of the crate is
gone.

`hls-runtime`, `dash-runtime`, `smooth-runtime`, `broadcast-client`,
`media-plane`, `dvr-runtime`, `srt-runtime`, `webrtc-runtime`: configuration
types lose `Default`, and the engine numbers they used to fix become named
fields. For example `HlsClientConfig::new(url, max_queued_output_bytes, limits,
bounds)` takes the parser `Limits` and a `ClientBounds`;
`DashClientConfig::new(mpd_url, dash, (limits).with_max_queued_output_bytes(max_queued_output_bytes))` takes a
`DashConfig` and `PullLimits` built as literals; `media-plane`'s
`TrunkConfig::new(TrunkLimits::for_profile(broadcast_core::Profile::Server))` takes six named ring capacities. Each
crate's changelog names the new fields and the number the old constant held,
which is what each crate's `for_profile(Profile::Server)` preset now carries.

### SRT and UDP socket options

`srt-runtime`'s tokio adapter creates its sockets from the `UdpOptions` in the
config, so a deployment can size the kernel receive buffer. The applier that
used to live in `dvb-stream` moved down to `broadcast-net` (feature `socket2`)
so `srt-runtime` can use it without a dependency on `dvb-stream`.

```rust
// before
let config = SrtSocketConfig::new(handshake, io);
let socket = dvb_stream::udp::bind_udp(addr, &options)?;
let granted = dvb_stream::udp::recv_buffer_size(&socket)?;
let caller = SrtCallerConfig::new(timings);

// after
let config = SrtSocketConfig::new(handshake, io, options.clone());
let socket = broadcast_net::udp_bind::bind_udp(addr, &options)?;
let granted = broadcast_net::udp_bind::recv_buffer_size(&socket)?;
let caller = SrtCallerConfig::new(timings, options);
let granted = listener.recv_buffer_size()?; // SrtSocket has it too
```

Pass `UdpOptions::new()` to keep the system's defaults. In `multimux`, an
`srt` input and an `srt_push` output take the keys
(`recv_buffer_bytes`, `reuse_address`, `reuse_port`) beside their other
fields; a config that omits them behaves as before. `media-doctor` no longer
depends on `dvb-stream`.

## 2. `ParseWith` for structures that need a bound

A structure whose work or nesting the caller must bound implements
`broadcast_core::ParseWith` (`parse_with(bytes, &limits)`) and not `Parse`.
The bytes come first.

```rust
// before
let mpd = Mpd::parse(bytes, &limits)?;
let section = AnyTableSection::parse_with(&registry, bytes)?;
let cmd = Command::parse(payload, limits)?;           // limits by value
// after
use broadcast_core::ParseWith;
let mpd = Mpd::parse_with(bytes, &limits)?;
let section = AnyTableSection::parse_with(bytes, &registry)?;
let cmd = Command::parse_with(payload, &limits)?;     // limits by reference
```

The same applies to `Amf0Value` (`rtmp-runtime`) and, in `broadcast-smooth`,
`SmoothManifest::parse(bytes, SmoothLimits::for_profile(broadcast_core::Profile::Server)
    .with_xml(xml)
    .with_max_chunk_run(max_chunk_run)
    .with_max_codec_private_data_hex_len(max_codec_private_data_hex_len))`. XML readers take the caller's `XmlLimits`
(a literal); `parse_with_limits`, `parse_str_with_limits` and `default_limits`
are deleted in `broadcast-smooth`, `dvb-mabr` and `ttml-subtitle`.

`StreamingFlvDemux::new(FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
    .with_amf0(amf0)
    .with_max_resync_bytes(max_resync_bytes))` and
`RtmpMuxStage::new(ChunkLimits)` carry their limits the same way;
`StreamingFlvDemux::with_max_resync_bytes(Option<..>)` is deleted, and
`FileStreamLimits::flv` and `RtmpPlayBounds::flv_max_resync_bytes` carry the
bound onward (#4648).

## 3. Time is `Instant` and `Duration`

`broadcast_core::stage::Instant` replaces `broadcast_common::stage::Timestamp`.
It counts nanoseconds; `from_nanos`, `from_micros` and `from_millis` build one
and `as_nanos`/`as_micros` read it. `Stage::on_deadline` returns a `Result`.
`Demand` is an enum.

```rust
// before
use broadcast_common::stage::Timestamp;
let now = Timestamp::from_micros(0);
// after
use broadcast_core::stage::Instant;
let now = Instant::from_micros(0);
```

Every runtime input takes the clock last, as `Stage::feed` does:

```rust
// before
client.on_mpd(bytes)?;      client.set_wall_clock(unix);
// after
client.on_mpd(bytes, now)?; client.set_wall_clock(unix, now);
```

Where a number of microseconds or milliseconds was passed as a bare integer,
the field or argument is a `Duration`: `RtpStreamLimits::for_profile(..).with_max_track_wall_skew(Duration)`, `TimelineJump` thresholds, `DashTimings::http_ntp_resolution`.
`timed_metadata::MediaTime` and `MediaDuration` keep their tick count private:
`MediaTime::from_90khz_ticks(ticks)` and `.ticks_90khz()` replace the tuple
constructor and `.0`. `buffering-runtime`'s `US_PER_S` is removed; use
`broadcast_common::units::MICROS_PER_SEC` (see "Types moved" for where `units`
now lives).

## 4. Sealed traits and non-exhaustive types

Dispatch plumbing traits are sealed, so an associated item can be added later
without breaking an implementor: `dvb_ci::traits::ApduDef`,
`dvb_subtitle::traits::SegmentDef`, `scte104::traits::OperationDef`,
`scte35_splice::traits::{CommandDef, SpliceDescriptorDef}` and
`dvb_si::descriptors::scoped::ScopedDescriptorLoop`. A downstream crate that
implemented one has nothing to migrate to: build the value through the
crate's own types. `DescriptorDef`, `TableDef` and `ExtensionBodyDef` stay
open on purpose (they bound the registries).

Struct-like variants of public error enums are `#[non_exhaustive]`, and the
shared error kinds are built with `Kind::new(..)`:

```rust
// before
Err(Error::BufferTooShort { need, have, what })
match e { Error::BufferTooShort { need, .. } => .. }
// after
Err(Error::BufferTooShort(BufferTooShort::new(need, have, what)))   // from another crate
match e { Error::BufferTooShort { need, .. } => .. }                // a pattern keeps `..`
```

Several fields became private with accessors (`broadcast_client::ConnId::new(n)`
and `get()`, `rtmp_runtime::handshake::Version::new(byte)` and `get()`).

## 5. Re-exports removed

A release of one crate is not a release of another, so re-exports of other
crates' types are deleted; import from the owner.

| Was | Now |
|---|---|
| `broadcast_hls::CencScheme` | `broadcast_core::cenc::CencScheme` |
| `caption_convert::MediaTime` | `timed_metadata::MediaTime` |
| `timed_metadata::DateRange` | `broadcast_hls::DateRange` |
| `timed_metadata::PTS_HZ` | `broadcast_common::clock33::PTS_HZ` |
| `multimux::config::ReconnectPolicy` | `broadcast_net::backoff::ReconnectPolicy` |
| `multimux::broadcast_auth` | depend on `broadcast-auth` directly |
| `mpeg_ps::PACKET_START_CODE_PREFIX` | `mpeg_pes::PACKET_START_CODE_PREFIX` |
| `container_probe::BRAND_LEN` | `isobmff::BRAND_LEN` |
| `transmux::ps_demux::{MAX_PES_BYTES, PsLimits}` | `mpeg_ps::{MAX_PES_BYTES, PsLimits}` |
| `rtsp_runtime` re-export of `Credentials` | `broadcast_auth::Credentials` |
| `broadcast-client` re-exports of `Credentials`, `Dash*` types | `broadcast_auth`, `dash_runtime` |

`rtsp-runtime`'s public API holds no `sdp-types` type: `sdp::session_description`
takes a `sdp::SessionOrigin`, the connection address and
`&[broadcast_common::sdp::SdpMedia]`.

## 6. Renamed engine verbs

The sans-IO engines share one vocabulary, taken from `Stage`.

| Was | Now |
|---|---|
| `DashClient::next_wake` | `DashClient::next_deadline` |
| `HlsClient::poll_timeout(now)` | `HlsClient::next_deadline(now)` |
| `HlsClient::on_error(id)` | `HlsClient::on_abandoned(id)` (ends a fetch's bookkeeping without counting a failure) |
| `HlsClient::on_key_error(id)` | `HlsClient::on_key_failure(id)` |
| `ClientSession::poll_timeout` | `ClientSession::next_deadline` |
| `ClientSession::handle_timeout` | `ClientSession::on_deadline` |
| `srt_runtime` `next_ack_us`/`next_timeout` | `next_deadline` returning an `Instant` |

## 7. Types moved to `broadcast-core` and `broadcast-net`

`broadcast-common` kept the codecs and arithmetic; the wire contract moved to
`broadcast-core` and the runtime and HTTP helpers to `broadcast-net`.
`broadcast-common` re-exports nothing from either.

```rust
// before
use broadcast_common::{Parse, Serialize};
use broadcast_common::error::BufferTooShort;
use broadcast_common::backoff::ReconnectPolicy;
use broadcast_common::stage::{Stage, Timestamp};
// after
use broadcast_core::{Parse, Serialize};
use broadcast_core::error::BufferTooShort;
use broadcast_net::backoff::ReconnectPolicy;
use broadcast_core::stage::{Stage, Instant};
```

To `broadcast_core`: `traits`, `len`, `bits`, `error`, `reserved`, `timescale`,
`cenc`, `wire` (the checked big-endian readers; the panicking `*_at` family is
deleted), `units`, `stage`, `damage` and `ids::TrackId`. To `broadcast_net`:
`abr`, `backoff`, `net`, `timeouts`, `range`, `range_request`, `content_range`,
`failures`, `weighted_queue`, `http_date` (feature `http-date`), `url_ref`
(feature `url`) and `mono_utc::MonoUtc`. In `broadcast-common` the `mux` module
(`Unpackage`, `Package`, `Encrypt`, `Decrypt`), `pusi` and `seq` are deleted:
sequence spaces are `broadcast_common::modular::Modulus`
(`Modulus::new::<16>()`, `signed(from, to)`), and PUSI accumulation is
`mpeg_pes::PesAssembler`'s.

Every protocol crate's changelog carries one line for this move. `TrackId` is
`broadcast_core::ids::TrackId`; `transmux::TrackId` and `ir::TrackId` are
deleted.

Inside the muxing hub:

- Whole-input types are gone. `Media`, `Track`, `Repackage` and the
  `Unpackage`/`Package` impls (`TsDemux`, `FlvDemux`, `RtmpDemux`, `WebmDemux`,
  `PsDemux`, `RtpDepacketiser`) are replaced by streaming demux stages
  (`StreamingTsDemux`, `Mp4Demux`, `StreamingPsDemux`, `MatroskaDemux`,
  `StreamingFlvDemux`) emitting `DemuxEvent`s, and by mux stages
  (`CmafMuxStage`, `TsMuxStage`, `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage`,
  `RtpPacketiserStage`) over `MuxInput`/`MuxOutput`.
- The bitstream parsers (`sps`, `slice_header`, `hdr`, `hdr10plus`, `nalu_ext`,
  `codec_config_ext`, `aac_asc`, `ac3_syncframe`, `dts_core`, `mhas`) are
  imported from `broadcast_bitstream`.
- The RTP payload formats are `rtp_packet::payload`; the SDP media model is
  `broadcast_common::sdp::SdpMedia`.
- The MISB ST 0601 decoder returns in `transmux`'s optional
  `motion-imagery-metadata` feature as `Sample::misb()`, a lazy typed view over
  a KLV sample; `media-doctor`'s `motion-imagery-metadata` feature re-enables
  `check --plugin motion-imagery-metadata` (#4266).
- Muxers that cannot carry protected media refuse a protected track or sample
  with `Error::ProtectionNotCarried`; decrypt first (`CencDecryptStage`).

`rist-runtime`'s `RistSenderCompound`/`RistReceiverCompound` are checked layouts
over `rtp_packet::rtcp` values: build one with `new(report, cname)` and
`with_nack`/`with_range_nack`/`with_rtt_echo`/`with_packet`, read it with
`report()`, `cname()`, `nacks()`, `packets()`, and convert with
`into_compound()`/`from_compound()`. `GenericNack`, `NackFci`, `PT_RTPFB` and
`FMT_GENERIC_NACK` are `rtp_packet::rtcp::{GenericNack, NackFci, PT_RTPFB,
FMT_GENERIC_NACK}`.

`dvr-runtime`: `DvrConfig::media_ext` is removed (read the extension from
`ArchiveContainer`); `Fmp4Scan::new(file_len, max_fragments)` replaces
`scan_fmp4_data`; `FsRecorder::with_cursor` and `succeed` are replaced by
`fs::RecorderSlot`.

`media-plane`: `FileReaderError::FileTooLarge` is deleted because no container
is read whole; a multimux config no longer has `max_file_bytes`.

`multimux`: `PushTransport::encode_media`/`send_media` are deleted (every
transport frames sample by sample through its `media_muxer`, and a transport
with none is `MuxError::NoMuxer`); the default public API carries no test seam
(`test-seams` feature).

## 8. One byte-range type

A resolved range of a resource is `broadcast_core::range::ByteRange` (offset
and length, private fields, `offset()`, `len()`, `end()`, `last()`,
`from_inclusive`). `broadcast_net::range::ByteSpan` is deleted. The two
manifest syntax types keep their fields and wire forms and lose the shared
name.
| Was | Now |
|---|---|
| `broadcast_net::range::ByteSpan` | `broadcast_core::range::ByteRange` |
| `ByteSpan::new(offset, NonZeroU64)` | `ByteRange::new(offset, len)` (may be empty) |
| `span.offset`, `span.len.get()` | `range.offset()`, `range.len()` |
| `span.range_header()` | `broadcast_net::range::range_header(range)?` (an empty range is `InclusiveRangeError`) |
| `ByteSpan::from_inclusive` | `ByteRange::from_inclusive` |
| `broadcast_hls::ByteRange` | `broadcast_hls::SubRange` |
| `broadcast_dash::ByteRange` | `broadcast_dash::ByteRangeSpec` |
| `broadcast_net::span_conv` (`From`/`TryFrom`) | `broadcast_net::range_conv::byte_range_from_spec` (DASH); `hls-runtime` resolves HLS sub-ranges |
Where the type used to guarantee a non-empty range, the empty case is a typed
error at the point that needs one: `range_header`, `dvr_runtime::read::checked_range`
(`ReadError::EmptyRange`), and `broadcast-client`'s response check. The
serialised form `{ "offset", "len" }` is unchanged.
`transmux`: `TsMuxStage::new(psi_interval, held_limit_bytes, max_pcr_fill)` and
`StreamingTsHlsSegmenter::new`/`with_start_sequence(.., pending_limits,
max_pcr_fill)` take the largest PCR gap filled with PCR-only packets (a
`Duration`; there is no default). `media-plane`'s `SegmenterLimits` gains the
same value as `ts_max_pcr_fill`.

## 9. Multi-key `senc` key index width, `saiz` widths, `ienc` flags (R2, #4682)

`isobmff`: `cenc::MultiKeySampleInfo` has two new public fields, `index_width:
KeyIndexWidth` and `width_guessed: bool` (struct literals add
`index_width: KeyIndexWidth::Wide, width_guessed: false`, or use
`..Default::default()`); `writer::SampleAux::multi_key` is
`Option<Arc<MultiKeySampleInfo>>`; `EditFinding` has the variant
`ShiftNotRepresentable`; `aux_info_type_of` no longer treats a version 1
`saiz`/`saio` as always carrying `aux_info_type`. `transmux`: `CencEncryptStage`
leaves AVC/HEVC non-VCL NAL units clear under `cenc`, `cens` and `cbcs`, so the
subsample map (and the `senc` it produces) differs from earlier output;
decryption is unaffected. `Error::CencKeyIndexWidthUnsettled` is new.

## 10. Slice headers left clear under `cenc`, `cens` and `cbcs` (#4688)

`transmux`: `CencEncryptStage` leaves the slice header of every AVC and HEVC VCL
NAL unit clear (with its length field and NAL header), so the `senc` subsample
maps differ again from the output of section 9; decryption by this crate, Bento4,
GPAC and FFmpeg is unaffected, and `cbc1` and VVC are unchanged. A caller that
packages a stream whose parameter sets arrive late may read
`CencEncryptStage::take_damage()` (new) for the slices whose header could not be
located; they keep the old map. `broadcast-bitstream`: `AvcSlicePps::new` is
removed (use `decode_avc_slice_pps`), `Error` has the variant `Unsupported`, and
`AvcSlicePps`/`AvcSliceSps` have new accessors; the new readers are
`slice_header::avc_slice_header_len` and `hevc_slice_header::hevc_slice_header_len`.

## 11. Slice-header readers take a scratch buffer; the CLI's Smooth output and `Emit` (#4696, #4697)

`broadcast-bitstream`: `avc_slice_header_len`, `hevc_slice_header_len` and the
two `ParamSets::slice_header_len` methods take a last argument, `scratch: &mut
Vec<u8>` (pass the same one for every NAL unit, or `&mut Vec::new()`); a
re-sent SPS or PPS that fails to decode now removes the cached entry it names.

```rust
// before
let len = sets.slice_header_len(nal, window)?;
// after
let mut scratch = Vec::new();
let len = sets.slice_header_len(nal, window, &mut scratch)?;
```

`transmux`: `cli::Emit` has a required method `rename_side(from, to)`; a sink
that collects files moves the entry, a file sink renames (creating parent
directories). The `transmux` binary writes Smooth fragments at
`QualityLevels(<bitrate>)/Fragments(<stream name>=<start time>)` under the
output directory, as the manifest's `Url` states. `broadcast-smooth` adds
`FragmentUrlPattern`, `stream_name`, `FIRST_STREAM_ORDINAL` and
`expand_fragment_url`.

`srt-runtime`: `handshake_sm::derive_cookie` and `derive_listener_ids` are in the
new `cookie` module (feature `link`) and take the peer's address and Socket ID
instead of a pre-mixed `u64`; `KmRefreshThresholds::new` refuses a refresh
period at or above 2^31 packets minus the pre-announcement; match `LinkEnd`
with the new `KeyExhausted` arm.

```rust
// before
let cookie = handshake_sm::derive_cookie(peer_key, bucket, secret);
// after
let cookie = cookie::derive_cookie(&peer_addr, caller_socket_id, bucket, secret);
```

## 12. Review R5 follow-ups (#4700)

`broadcast-smooth`: `StreamIndex::resolve_fragment_url`, `expand_fragment_url`
and `FragmentUrlPattern::expand` take the `&QualityLevel` (its bitrate and its
new `custom_attributes`) instead of a bitrate; `{CustomAttributes}` expands to
the level's `<name>=<value>` pairs.

```rust
// before
let url = stream.resolve_fragment_url(quality.bitrate, start);
// after
let url = stream.resolve_fragment_url(quality, start);
```

`transmux`: `SmoothPackager::stream_bitrates` is `stream_quality_levels`;
`Error::UnannouncedTrack { track }` replaces `RebaseUnannouncedTrack`,
`InterleaveUnannouncedTrack`, `CencUnannouncedTrack`, `FlvError::UnknownTrack`
and the untyped `InvalidInput` strings for an unannounced track;
`set_start_decode_time` is once per track and returns
`Error::TrackAlreadyStarted { track }` afterwards; `StreamingTsHlsSegmenter::new`
and `with_start_sequence` take `TsHlsTimings::for_profile(broadcast_core::Profile::Server)
    .with_max_pcr_fill(max_pcr_fill)
    .with_catch_up_hold(catch_up_hold)`
where they took the `max_pcr_fill` `Duration`.

```rust
// before
StreamingTsHlsSegmenter::new(tracks, secs, window, pending, max_pcr_fill)
// after
StreamingTsHlsSegmenter::new(
    tracks, secs, window, pending,
    TsHlsTimings::for_profile(broadcast_core::Profile::Server)
        .with_max_pcr_fill(max_pcr_fill)
        .with_catch_up_hold(catch_up_hold),
)
```

`transmux` also replaces free-text `InvalidInput` reasons with typed errors:
`Error::DuplicateTrack { track }` for a repeated track id in a segmenter, mux
or packetiser, `Error::NoTracks` for an empty track set, and
`Error::PidSpaceExhausted` when the TS muxer has no elementary PID left.
Match the variant instead of the string.

`transmux` more typed errors: an out-of-range setting returns
`Error::InvalidConfig { field, rule }`, feeding after `finish`/EOF returns
`Error::FedAfterFinish`, a wrong input mode returns `Error::InputModeMismatch`,
a changed fixed track set returns `Error::TrackSetFixed`, a removal an output
cannot carry returns `Error::TrackRemovalNotCarried`, caller caps return the
shared `Error::LimitExceeded`, and a track whose `default_KID` has no key
returns `Error::CencKeyNotFound { track, kid }`. Match those variants rather
than `InvalidInput` strings.

`rtsp-runtime`: `StatusCode::Extension` holds a private `ExtensionStatus`
built only by `StatusCode::from_code`, which refuses codes outside `100..=999`;
a malformed response status is reported as damage (R5-7, #4700).

`media-plane`: `SegmenterLimits` gains `ts_catch_up_hold`; `FileReaderError`
loses `Read`, `WriterUnavailable`, `NotARegularFile`, `FileChangedContainer`
and `Cancelled`, which are `multimux::MultimuxError::{FileRead,
FileWriterUnavailable, FileNotRegular, FileChangedContainer,
FileReaderCancelled}`. `FlvDemuxLimits`, `PsDemuxLimits`, `RtpStreamLimits`,
`TsDemuxLimits` (which also takes `max_programs`, `max_es_pids` and
`max_pes_total_bytes`: `TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_pes_unit_bytes(pes_unit)
    .with_max_probe_backlog_bytes(probe)
    .with_max_probe_backlog_total_bytes(probe_total)
    .with_max_unattributed_bytes(unattributed)
    .with_max_degraded_events(degraded)
    .with_max_programs(512)
    .with_max_es_pids(2048)
    .with_max_pes_total_bytes(64 << 20)
    .with_damaged_units(transmux::UnitLossPolicy::Drop)` keeps the application values;
a struct literal names the three fields), dvr-runtime's `RetentionLimits` and `CacheLimits` and
broadcast-matroska's `Limits` are no longer `#[non_exhaustive]`.

## 13. The decompressed-module bound, and what `max_element_bytes` bounds (#4708)

`dvb-si`: `decompress_zlib`, `MAX_DECOMPRESSED_MODULE_SIZE` and
`MAX_DECOMPRESSED_MODULE_LIMIT` are deleted. The caller names the bound.
```rust
// before
let module = decompress_zlib(&compressed)?;                  // 64 MiB, the library's number
// after
let module = decompress_zlib_bounded(&compressed, Limit::new("carousel module", original_size))?;
```
`broadcast-matroska`: `max_element_bytes` is the largest body of one element a
caller holds whole (a `SimpleBlock` or `Block`). The `Segment`, `Cluster` and
`BlockGroup` the reader walks, and elements it skips, are not judged by it, so
a file with a known-size `Segment` over the cap now reads instead of yielding
nothing. Callers need change nothing; a cap sized for the largest Block you
accept is now enough.
`transmux`: `PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_probe_bytes(max_probe_bytes)
    .with_max_held_samples(max_held_samples)
    .with_max_held_bytes(max_held_bytes)
    .with_max_total_held_bytes(max_total_held_bytes)
    .with_max_streams(max_streams)
    .with_max_unit_bytes(max_unit_bytes)
    .with_fallback_frame_duration(fallback_frame_duration)
    .with_scanner(scanner)` gains the two aggregate bounds; pass the sum you can afford across all streams and the number of distinct streams you will track.

## 13. Review R8 network-runtime follow-ups (#4707)
`broadcast-auth`: the `Credentials` variant is the caller's choice of scheme
and the server's challenge no longer overrides it. `Basic` answers only a
Basic challenge, `Digest` only a Digest one; a challenge offering nothing the
credentials allow is `Error::SchemeNotOffered`. `Credentials::new` builds the
new `Credentials::Password`, the opt-in to either scheme, so a caller that
passed `Credentials::new(user, pass)` is unchanged; a caller that built
`Credentials::Digest { .. }` and relied on a Basic fallback now builds
`Credentials::Password`.
// before: Digest credentials answered a Basic challenge in cleartext
let creds = Credentials::Digest { username, password };
// after: say so if either scheme is acceptable
let creds = Credentials::new(username, password);
`webrtc-runtime`: `MediaTransportBounds` gains the SRTP/SRTCP replay window
(at least `MIN_REPLAY_WINDOW`, 64) and the number of undecodable DTLS records
in a row tolerated.
MediaTransportBounds::for_profile(broadcast_core::Profile::Server)
    .with_epoch(epoch)
    .with_max_remote_candidates(max_remote_candidates)
    .with_timer_floor(timer_floor)
    .with_replay_window(1024)
    .with_max_consecutive_bad_dtls_records(16)
`rtmp-runtime`: `Timestamp::checked_add` is `wrapping_add` (a sum past 2^32 ms
wraps); `amf0_parse_values_with` returns `(values, diagnostics)`;
`RtmpError::Amf0DateTimeZone` is gone (`Amf0Value::ZonedDate` keeps the value).
`rtsp-runtime`: `ClientEvent::AuthRetry::request` is a `RequestBytes`; call
`into_bytes()` where a `Vec<u8>` is needed.

## 14. Configuration is refused, never repaired; values with one canonical form (#4702)
Breaking, by crate. `srt-runtime`: `IoConfig::new` returns `Result` and takes
one `io::ChannelCapacities { rx, unrouted, send, deliver, accept }` (all
`NonZeroUsize`) in place of the three capacity integers; `with_max_datagram` no
longer clamps (`IoConfig::validate` refuses an out-of-range size, zero listener
bounds and a zero ARQ bound). `broadcast-client`: `TsHttpConfig::new` returns
`Result<_, TsHttpConfigError>`, `TsHttpConfig::clamped` is deleted, and
`Config::validate` (run by `Session::open`) refuses a zero `min_span`, a timer
below it, zero `max_inflight_segments` and zero `max_key_failures`.
`caption-convert`: `parse_ttml`, `ttml_to_webvtt` and `ttml_to_srt` take
`TtmlLimits::for_profile(broadcast_core::Profile::Server)
    .with_xml(xml)
    .with_max_style_depth(max_style_depth)` where they took `XmlLimits`.
`scte35-splice`: `TrackerLimits::max_open_events` is a `NonZeroUsize`.
`rtsp-runtime`: `Method::from(&str)` is `Method::try_from`, `StatusCode::from`
and `from_code` are fallible, and `Method::Extension` / `StatusCode::Extension`
hold private newtypes. `broadcast-common`: `SdpMediaType::from(&str)` is
`SdpMediaType::parse`.
```rust
// before
let io = IoConfig::new(1500, timeouts, cadence, listener, arq, 4096, 1024, 1024, max_bw);
// after
let io = IoConfig::new(1500, timeouts, cadence, listener, arq, channels, max_bw)?;
```

## 15. One policy for a damaged TS unit (#4717)

A transport-stream unit that lost packets (a continuity gap inside it) or ends
short of its declared length is dropped and reported by default, whether its
packets arrived after the PMT or were held from before it. A caller that wants
the unit anyway states `UnitLossPolicy::DeliverFlagged`; the sample then
carries `SampleFlags::damaged` and a `DamageKind::MediaUnitDamaged` report
names the unit. A scrambled packet is dropped under both.

```rust
// before: TsDemuxLimits had no policy; a packet held from before the PMT was
// delivered even when damaged, a live one dropped
let limits = TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_pes_unit_bytes(max_pes)
    .with_max_probe_backlog_bytes(backlog)
    .with_max_probe_backlog_total_bytes(backlog_total)
    .with_max_unattributed_bytes(unattributed)
    .with_max_degraded_events(degraded)
    .with_max_programs(programs)
    .with_max_es_pids(es_pids)
    .with_max_pes_total_bytes(pes_total)
    .with_damaged_units(transmux::UnitLossPolicy::Drop);
// after: Drop is the default of `new`; ask for the damaged units explicitly
let limits = limits.with_damaged_units(UnitLossPolicy::DeliverFlagged);
```

A struct literal of `TsDemuxLimits` names the new `damaged_units` field. The
`transmux` CLI takes `--damaged-units <drop|deliver-flagged>`; `multimux` takes
`damaged_units` in its config (a config without it behaves as before); the
`media-doctor` CLI delivers flagged.

## 16. SCTE 35 inband `emsg` follows 214-1 2024

`timed-metadata` now builds SCTE 35 `emsg` boxes as version 1 and writes
`0xFFFFFFFF` when the duration is unknown (ANSI/SCTE 214-1:2024 §7.7.1(2),
§7.7.3(4); `private/specs-verified/scte/dash/scte-214-1-2024.md`). The rules
previously cited from 214-3 2015 moved into 214-1 2024; the old 214-3 `0xFFFF`
value is superseded.

```rust
// before
let cfg = EmsgConfig::new(ts, PresentationTime::Delta(0), 0, value, id);
// after: version 1, PeriodStart-relative presentation_time, typed unknown duration
let cfg = EmsgConfig::new(ts, PresentationTime::Absolute(ticks), None, value, id);
```

`scte35_event_duration` reads `0xFFFFFFFF` as `None` rather than a 13-hour span.
`emsg_to_v0` still converts other schemes but refuses SCTE 35 boxes with
`Error::Scte35EmsgVersionZeroConversion`; re-time a received v0 box with
`emsg_to_v1` before re-emitting it.

## 17. SRT close drains before SHUTDOWN (#4819)

`srt-runtime`: `io::IoConfig::new` takes a final `io::CloseTimings` argument
(`CloseTimings::for_profile(Profile)` is an equal-value preset on all four
profiles). Dropping an `SrtSocket` no longer aborts its driver or sends
SHUTDOWN ahead of a tail that has not been acknowledged: the sender waits until
every sent packet is ACKed or the bound expires, and reports the expiry as
`SrtEvent::Damage`. `SrtSocket::close().await` joins that drain and returns the
damage report.

```rust
// before
let io = IoConfig::new(1500, timeouts, cadence, listener, arq, channels, max_bw)?;
// after
let io = IoConfig::new(
    1500, timeouts, cadence, listener, arq, channels, max_bw,
    CloseTimings::for_profile(Profile::Server),
)?;
```

`multimux`: `PushTransport::close_gracefully().await` is the new drain path;
the synchronous `close()` stays as the immediate teardown.

## 18. Adding a field never breaks a caller

From this release on, a new field on a limits or configuration type takes
its value from the type's preset, so a caller that builds the type keeps
compiling.

- Every `*Limits`, `*Bounds`, `*Timings` and `*Tuning` struct is
  `#[non_exhaustive]`: build it with `for_profile(profile)` and `with_*`
  (`const fn` where the body allows, so a `const` item still works). A struct
  literal no longer compiles outside the defining crate.
- A public `new` takes only identity values (a URL, an address, a trunk, a
  key, a path) and whole value structs, never a bare number, `Duration` or
  `bool`. The positional constructors that did are gone or crate-private:
  `Timeouts`, `SiDemuxConfig`, `PcrLimits`, `CacheLimits`, `IngestConfig`,
  rtmp-runtime's `RtmpClientConfig`/`RtmpServerConfig`, `HandshakeConfig`,
  `IoConfig`, `CloseTimings`, `TimelineJumpConfig`, `dvb_conformance::Config`,
  `MatroskaDemuxConfig`, `MetricsServerConfig`, `ControllerConfig`,
  `ArchiveConfig`, `HlsOriginConfig`, `ResyncConfig` (now `standard()`), and
  `broadcast_matroska::Limits` (with `LimitValues` removed).
- The HLS, DASH and Smooth clients take their output bound from their bounds
  group (`ClientBounds`, `PullLimits`, `SmoothTuning`), not a constructor
  argument.
- `transmux::StreamingTsHlsSegmenter::new` and `with_start_sequence` take the
  segment target as a `Duration` (`target_duration`), like
  `segmenter::Segmenter::new`, instead of whole seconds; a zero target is
  refused.
- A type that applies another type's bounds holds it as one field:
  `broadcast_dash::limits::Limits::xml`, `TtmlLimits::flatten`,
  `RemuxLimits::si_mux`, `RtmpPlayBounds::flv`, `SegmenterLimits::ts`,
  `WatchLimits::si`/`conformance`.

```rust
// before
let limits = PsLimits { max_pes_bytes: mpeg_ps::MAX_PES_BYTES };
let resync = ResyncConfig::new(confirmations, &PacketStride::ALL, Unlocked::KeepWindow);
let timeouts = Timeouts::new(connect, handshake, read_idle, write);
// after
let limits = PsLimits::for_profile(Profile::Server).with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES);
let resync = ResyncConfig::standard().with_confirmations(confirmations);
let timeouts = Timeouts::for_profile(Profile::Server).with_connect(connect);
```

