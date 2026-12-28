"""The reviewable mapping from fuzz target to the seeds it consumes.

Each target lists recipes `(extractor, argument, prefixes)`: the extractor (see
`seed_extract.EXTRACTORS`) cuts units out of every public and private fixture of
the kinds it accepts; `prefixes` are the control bytes some targets read before
the unit (a mode, a selector, a cap), each emitted as a separate seed. A target
with no recipe appears in `NO_SEEDS` with the reason, so a new target must be
decided here (`tools/tests/test_seed_corpus.py` fails otherwise).

Targets whose input is a script or compiled-in scenario (broadcast_client,
dash_client_*, dash_session, transmux_*segmenters, ts_fix modes) are also fed by
the scripted generators in `seed-corpus.py`; recipes here add real data only
where the target reads some.

Approximate rows are marked: the unit is a bounded slice at packet, box or sync
alignment rather than a parsed structure.
"""

from __future__ import annotations

MAX_SEEDS = 300
TOTAL_BYTES = 4 << 20
MAX_SEED_BYTES = 64 << 10
FILE_SEED_BYTES = 1 << 20

NONE = (b"",)
MODES_01 = (b"\x00", b"\x01")
TS_RECIPES = (("ts_run", "32"), ("ts_run", "512"))
MP4_FILE = (("mp4_file", ""), ("mp4_init", ""), ("mp4_frag", ""))
ES_VIDEO = (("es", "avc"), ("es", "hevc"))
ES_AUDIO = (("es", "adts"), ("es", "ac3"), ("es", "eac3"), ("es", "dts"), ("es", "mpega"))
ALL_BOXES = (("mp4_box", "*"),)
ARMS = (("mp4_arm", "@target"),)
DEFAULT_CAP = {"max_seed": MAX_SEED_BYTES}
SMALL_CAP = {"max_seed": 16 << 10}
FILE_CAP = {"max_seed": FILE_SEED_BYTES}

TARGETS: dict[str, dict] = {
    "bbframe": {"recipes": (("ts_payload", ""),)},
    "roundtrip": {"recipes": (("ts_payload", ""), ("ts_sec", "pat"))},
    "broadcast_bitstream_aac_asc": {"recipes": (("mp4_asc", ""),)},
    "broadcast_bitstream_ac3": {"recipes": (("es", "ac3"), ("es", "eac3"), ("frames", "ac3"))},
    "broadcast_bitstream_ac4_syncframe": {"recipes": (("es", "ac4"), ("frames", "ac4"))},
    "broadcast_bitstream_ac4_toc": {"recipes": (("es", "ac4"), ("frames", "ac4"))},
    "broadcast_bitstream_adts": {"recipes": (("frames", "adts"), ("es", "adts"))},
    "broadcast_bitstream_av1": {"recipes": (("file_head", ""),)},
    "broadcast_bitstream_vp9": {"recipes": (("file_head", ""),)},
    "broadcast_bitstream_avc_slice_header_len": {"recipes": (("es", "avc"),), **SMALL_CAP},
    "broadcast_bitstream_hevc_slice_header_len": {"recipes": (("es", "hevc"),), **SMALL_CAP},
    "broadcast_bitstream_dts_core": {"recipes": (("es", "dts"), ("frames", "dts"))},
    "broadcast_bitstream_dts_hd": {"recipes": (("es", "dts"), ("frames", "dts"))},
    "broadcast_bitstream_vvc_param_sets": {
        "recipes": (("nal", "vvc"), ("es", "vvc"), ("mp4_file", "")),
        **SMALL_CAP,
    },
    "broadcast_bitstream_eac3": {"recipes": (("es", "eac3"), ("frames", "eac3"))},
    "broadcast_bitstream_frame": {"recipes": ES_AUDIO},
    "broadcast_bitstream_hdr10plus": {"recipes": (("sei_t35", ""),)},
    "broadcast_bitstream_header_facts": {
        "recipes": (
            ("nal", "avc"),
            ("nal", "hevc"),
            ("es", "mpeg2v"),
            ("frames", "ac3"),
            ("frames", "eac3"),
            ("sei_t35", ""),
        ),
    },
    "broadcast_bitstream_mhas": {"recipes": (("es", "mhas"),)},
    "broadcast_bitstream_mpeg_audio": {"recipes": (("frames", "mpega"), ("es", "mpega"))},
    "broadcast_bitstream_mpeg2": {"recipes": (("es", "mpeg2v"),)},
    "broadcast_bitstream_nal": {"recipes": ES_VIDEO, **SMALL_CAP},
    "broadcast_bitstream_rap": {"recipes": (("nal", "avc"), ("nal", "hevc"))},
    "broadcast_bitstream_slice_header": {"recipes": (("es", "avc"),), **SMALL_CAP},
    "broadcast_bitstream_sps": {"recipes": (("nal", "avc"), ("nal", "hevc"))},
    "broadcast_bitstream_user_data": {"recipes": (("sei_t35", ""),)},
    "broadcast_dash_round_trip": {"recipes": (("text", "mpd"),), **FILE_CAP},
    "caption_convert_srt": {"recipes": (("text", "srt"),)},
    "caption_convert_ttml": {"recipes": (("text", "ttml"),)},
    "caption_convert_webvtt": {"recipes": (("text", "vtt"),)},
    "carousel": {"recipes": (("ts_sec", "dsmcc"), ("bin", "si/|carousel|dsmcc"))},
    "cc": {"recipes": (("cc_data", ""),)},
    "container_probe": {"recipes": (("file_head", ""),)},
    "dash_mpd_parse": {"recipes": (("text", "mpd"),), **FILE_CAP},
    "defacto_tags": {"recipes": (("mkv_elem", ""),)},
    "dvb_csa": {"recipes": (("ts_payload", "", (bytes(8),)), ("ts_pkt", "", (bytes(8),)))},
    "dvb_mabr": {"recipes": (("text", "mabr"),)},
    "ssai_runtime": {"recipes": ()},
    "playout_runtime": {"recipes": ()},
    "dvr_playlist": {"recipes": (("text", "m3u8", (b"\x08", b"\x09")),)},
    "emsg": {"recipes": (("mp4_box", "emsg"), ("bin", "emsg"))},
    "hls_client_feed": {"recipes": (("text", "m3u8"),)},
    "hls_playlist": {"recipes": (("text", "m3u8"),)},
    "isobmff_box_registry": {"recipes": (("mp4_box", "*", (b"\x40",)),)},
    "isobmff_cenc_boxes": {"recipes": (("mp4_cenc", ""),)},
    "isobmff_codec_config_bodies": {
        "recipes": (("mp4_body", "avcC,hvcC,vvcC,av1C,vpcC,dOps,dfLa,ddts,mhaC,tenc", (b"\x00", b"\x03")),)
    },
    "isobmff_codecs_4258": {"recipes": ARMS},
    "isobmff_damage": {"recipes": (("mp4_file", ""),), **FILE_CAP},
    "isobmff_item_boxes": {"recipes": ALL_BOXES},
    "isobmff_item_reader": {"recipes": (("mp4_file", ""),), **FILE_CAP},
    "isobmff_metadata": {"recipes": ALL_BOXES},
    "isobmff_protection_boxes": {"recipes": ARMS},
    "isobmff_reader": {"recipes": (("mp4_file", "", MODES_01), ("mp4_init", "", MODES_01)), **FILE_CAP},
    "isobmff_reader_fragmented": {"recipes": (("mp4_file", "", MODES_01), ("mp4_frag", "", MODES_01), ("mp4_init", "", MODES_01)), **FILE_CAP},
    "isobmff_registered_families": {"recipes": ARMS},
    "isobmff_sample_entries": {"recipes": ARMS},
    "isobmff_tier1_boxes": {"recipes": ARMS},
    "isobmff_tier34_boxes": {"recipes": ARMS},
    "isobmff_tier5_boxes": {"recipes": ARMS},
    "isobmff_whole_file": {"recipes": (("mp4_file", ""),), **FILE_CAP},
    "loudness": {"recipes": (("wav_pcm", ""),)},
    "matroska_element_walk": {"recipes": (("mkv_elem", ""), ("mkv_file", ""))},
    "matroska_reader": {"recipes": (("mkv_file", ""),)},
    "matroska_typed_parse": {"recipes": (("mkv_elem", ""), ("mkv_file", ""))},
    "md_dash_mpd": {"recipes": (("text", "mpd"),), **FILE_CAP},
    "md_hls_playlist": {"recipes": (("text", "m3u8"),)},
    "mpeg_ps": {"recipes": (("ps_pack", ""), ("ps_head", ""), ("ps_pes", ""))},
    "mpeg_ps_private_stream": {"recipes": (("ps_private1", ""),)},
    "mpeg_ps_scanner": {"recipes": (("ps_head", "", (b"\x00", b"\x3f")),)},
    "mpeg_ts_descriptor_loop": {"recipes": (("ts_desc", "loops", (bytes(8),)),)},
    "mpeg_ts_pcr_timeline": {"recipes": (("ts_run", "32", (b"\x01\x00", b"\x00\x00")),)},
    "pes": {"recipes": (("ts_pes", ""), ("ps_pes", ""))},
    "rist_runtime": {"recipes": (("udp", "rtcp"),)},
    "rist_tunnel": {"recipes": (("udp", "any"),)},
    "rmt_flute": {"recipes": (("bin", "flute"),)},
    "rtcp_packet": {"recipes": (("udp", "rtcp"),)},
    # Empty recipes: `seed-corpus.py` writes scripted session seeds from the
    # RTMP publish capture and the SRT datagram fixtures (#4944).
    "sec_rtmp_server_post_hs": {"recipes": ()},
    "sec_srt_link": {"recipes": ()},
    "rtmp_chunk_amf0": {"recipes": (("flv_tag", "script"),)},
    "rtmp_ertmp_tags": {"recipes": (("flv_head", ""),)},
    "rtmp_flv_tags": {"recipes": (("flv_head", ""),)},
    "rtp_packet": {"recipes": (("udp", "rtp"),)},
    "rtp_payload": {"recipes": (("udp", "rtp_framed"),)},
    "rtp_reorder": {"recipes": (("udp", "rtp_seqs"),)},
    "scte104": {"recipes": (("bin", "scte104"),)},
    "scte35": {"recipes": (("ts_sec", "scte35"), ("bin", "scte35/(?!.*emsg)"))},
    "si_demux": {"recipes": TS_RECIPES},
    "si_descriptor_loop": {"recipes": (("ts_desc", "loops"), ("ts_desc", "single"))},
    "si_scoped_descriptor_loop": {"recipes": (("ts_desc", "loops"),)},
    "si_table_section": {"recipes": (("ts_sec", "all"), ("bin", "si/"))},
    "si_text": {"recipes": (("dvb_text", ""),)},
    "simulcrypt_message": {"recipes": (("bin", "simulcrypt"),)},
    "smooth_manifest_parse": {"recipes": (("text", "smooth"),)},
    "srt_packet": {"recipes": (("bin", "srt/"),)},
    "st2022": {"recipes": (("udp", "rtp_payload"),)},
    "st377_1": {"recipes": (("mxf_klv", ""),)},
    "subtitle": {"recipes": (("ts_pes_private1", "20-20"),)},
    "subtitle_decoder": {"recipes": (("ts_pes_private1", "20-20"), ("ts_pes_private1", "10-1f"), ("ts_pes_private1", "99-9b"),), **SMALL_CAP},
    "subtitle_segment_round_trip": {"recipes": (("ts_pes_private1", "20-20"),), **SMALL_CAP},
    "t2mi_pump": {"recipes": TS_RECIPES},
    "timed_metadata_convert": {"recipes": (("bin", "emsg"), ("m3u8_lines", "#EXT-X-DATERANGE"))},
    "transmux_cpix": {"recipes": (("text", "cpix"),), **FILE_CAP},
    "transmux_flv_stream": {"recipes": (("flv_head", ""),)},
    "transmux_interlace_join": {"recipes": (("nal", "avc"), ("nal", "hevc"))},
    "transmux_matroska_demux": {"recipes": (("mkv_file", ""),)},
    "transmux_mp4_demux": {"recipes": (("mp4_file", "", (b"\x00\x7f", b"\x01\x10", b"\x04\x20")), ("mp4_frag", "", (b"\x00\x7f",))), **FILE_CAP},
    "transmux_ts_demux": {"recipes": tuple((extractor, arg, MODES_01) for extractor, arg in TS_RECIPES)},
    "transmux_ts_demux_packets": {"recipes": (("ts_pkt", "", MODES_01), ("ts_run", "32", MODES_01))},
    "ts_fix": {"recipes": (("ts_run", "64", (b"\x00", b"\x01", b"\x02", b"\x03")),)},
    "ts_mux": {"recipes": ES_VIDEO + ES_AUDIO[:3]},
    "ts_remux": {"recipes": (("ts_run", "32", (b"\x00",)),)},
    "ttml_subtitle": {"recipes": (("text", "ttml"),)},
    "ule": {"recipes": (("bin", "ule"),)},
    "vbi_data_field": {"recipes": (("ts_pes_private1", "10-1f"), ("bin", "vbi"))},
    "vbi_teletext_page": {"recipes": (("ts_pes_private1", "10-1f"),)},
    "webrtc_ice_fragment": {"recipes": (("text", "sdp"),)},
}

SCRIPTED = "scripted scenario seeds from seed-corpus.py; no capture feeds it"
STATE = "state-machine or parameter input derived from a header byte block; no capture of this kind"

NO_SEEDS: dict[str, str] = {
    "isobmff_cmaf_ari": "no ARI track (ISO/IEC 23009-1 Annex M) exists in any public or private fixture",
    "atsc3_route": "ATSC A/331 ROUTE is abandoned; no capture exists",
    "auth_challenge": "HTTP authentication header text; no capture of this kind",
    "auth_digest_header": "HTTP authentication header text; no capture of this kind",
    "auth_signed_url": "signed-URL query strings; no capture of this kind",
    "broadcast_client": SCRIPTED,
    "broadcast_net_text": "HTTP header text; no capture of this kind",
    "buffering_runtime": STATE,
    "buffering_runtime_pacer": {"recipes": TS_RECIPES, **SMALL_CAP},
    # The RTP pacer consumes synthetic frame counts, timestamps and clock
    # advances from the fuzz input itself; no fixture-derived seed applies.
    "buffering_runtime_rtp_pacer": {"recipes": ()},
    "cenc_decrypt_stage": "key and scheme header bytes then synthetic sample bytes",
    "cenc_encrypt_stage": "key and scheme header bytes then synthetic sample bytes",
    "ci_apdu": "no EN 50221 capture exists",
    "ci_runtime_transport": "no EN 50221 capture exists",
    "ci_slot_mux": "scripted operation alphabet (add/remove/write/read-back/loss/clock); a capture does not feed it, its committed corpus holds the historical regression scripts",
    "ci_tpdu": "no EN 50221 capture exists",
    "dash_address": "numeric parameters read from bytes; MPDs seed only its neighbourhood (legacy seeds)",
    "dash_base_url": "URL strings; no capture of this kind",
    "dash_interface2_receiver": "request scripts; the FFmpeg Interface-2 captures are replayed by dash-runtime's own test",
    "dash_client_live": SCRIPTED,
    "dash_client_static": SCRIPTED,
    "dash_sequence": SCRIPTED,
    "dash_session": SCRIPTED,
    "demux_damage": "seeds are compiled into the target",
    "isobmff_writer_roundtrip": "synthetic track parameters, not a capture",
    "media_plane_byte_merge": STATE,
    "st2022_seamless": STATE,
    "media_plane_byte_tap": STATE,
    "media_plane_ingest_driver": STATE,
    "rdd29": "no Dolby Atmos capture exists",
    "rtmp_client_session": "handshake and command scripts; no capture of this kind",
    "rtmp_server_session": "handshake and command scripts; no capture of this kind",
    "rtp_st2110": "ST 2110 payloads, fmtp text and L24 samples; the st2110 fixtures are length-prefixed datagram files no extractor reads",
    "rtsp2_client": SCRIPTED,
    "rtmp_engine_client": "scripted engine calls and random server bytes; no capture feeds it",
    "rtmp_engine_server": "scripted engine calls and random client bytes; no capture feeds it",
    "rtsp1_engine_client": "scripted engine calls and random server bytes; no capture feeds it",
    "rtsp1_engine_server": "scripted engine calls and random client bytes; no capture feeds it",
    "rtsp2_headers": SCRIPTED,
    "rtsp2_router": SCRIPTED,
    "rtsp2_server": SCRIPTED,
    "rtsp_headers": "RTSP header text; no capture of this kind",
    "rtsp_server_codec": "RTSP framing text; no capture of this kind",
    "smooth_client": "manifest and fragments are compiled into the target",
    "st12_1": "no LTC capture exists",
    "st291": "no ANC capture exists",
    "st337": "no SMPTE 337 capture exists",
    "transmux_interleave_stage": STATE,
    "transmux_ll_hls_segmenter": SCRIPTED,
    "transmux_segmenters": SCRIPTED,
    "webrtc_ice": "Link header text; no capture of this kind",
    "subtitle_pixel_string": "pixel run codes and lengths derived from the input bytes; no capture feeds it",
}
