//! Per-crate data for the `serialize_mask` guard. Every workspace member is
//! scanned except those in `EXEMPT` (each with its reason), so a crate that
//! gains a serializer is covered without anyone remembering to list it; a
//! member in neither list fails `table_covers_every_workspace_member`. Every
//! `allow` entry is pinned to the exact source text and carries its reason.

use crate::serialize_mask::Crate;

pub const TABLE: &[Crate] = &[
    Crate {
        name: "atsc3-route",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-auth",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-bitstream",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-client",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-codec",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-common",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-core",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-dash",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-hls",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-loudness",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-matroska",
        min_files: 1,
        allow: &[(
            "matroska/block.rs",
            "match self.flags & FLAG_LACING_MASK {",
            "read-side accessor: extracts bits from a stored value, nothing is written",
        )],
    },
    Crate {
        name: "broadcast-net",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "broadcast-smooth",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "buffering-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "caption-convert",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "cc-data",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "compliance-probe",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "container-probe",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dash-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-bbframe",
        min_files: 1,
        allow: &[(
            "header.rs",
            "RollOff::from_bits(self.ext & Self::MASK_EXT)",
            "read-side accessor: extracts bits from a stored value, nothing is written",
        )],
    },
    Crate {
        name: "dvb-ci",
        min_files: 1,
        allow: &[
            (
                "ci_ext/broadcast_service_gateway.rs",
                "| (self.response_code.to_u8() << RESPONSE_CODE_SHIFT)",
                "response_code is a closed 2-bit enum",
            ),
            (
                "ci_ext/mod.rs",
                "match ResourceId(id.0 & MODULE_ID_MASK) {",
                "read-side accessor: extracts bits from a stored value, nothing is written",
            ),
            (
                "ci_ext/power_manager.rs",
                "| (self.activation_state.to_u8() & ACTIVATION_STATE_MASK);",
                "to_u8 already yields a 4-bit value",
            ),
            (
                "ci_ext/service_gateway.rs",
                "buf[pos + DESC_ACK_STATUS_OFFSET] = (self.running_status << RUNNING_STATUS_SHIFT)",
                "running_status is range-checked immediately above (comment at the site)",
            ),
            (
                "ci_ext/status_query.rs",
                "b |= self.activation_state.to_u8() & Self::ACTIVATION_STATE_MASK;",
                "to_u8 already yields a 3-bit value",
            ),
            (
                "ci_plus/ca_support.rs",
                "| (self.version_number << VERSION_NUMBER_SHIFT)",
                "version_number is range-checked (fit_bits) earlier in serialize_into, both sites",
            ),
            (
                "objects/ca_pmt.rs",
                "| (self.version_number << VERSION_NUMBER_SHIFT)",
                "version_number is range-checked earlier in serialize_into",
            ),
            (
                "objects/ca_pmt_reply.rs",
                "| (self.version_number << VERSION_NUMBER_SHIFT)",
                "version_number is range-checked earlier in serialize_into",
            ),
            (
                "ci_plus/low_speed_comms_v4.rs",
                "(self.connection_state.to_u8() << CONNECTION_STATE_SHIFT) | self.reserved.get() as u8;",
                "to_u8 already yields a 2-bit value",
            ),
            (
                "objects/ca_pmt_reply.rs",
                "Some(e) => CA_ENABLE_FLAG_MASK | (e.to_u8() & CA_ENABLE_MASK),",
                "to_u8 already yields a 7-bit value",
            ),
            (
                "objects/mmi_display.rs",
                "((g.composition_buffer_bytes & NIBBLE_MASK) << NIBBLE_SHIFT)",
                "low nibble of a whole u8 split across two bytes; nothing is dropped",
            ),
            (
                "objects/mmi_display.rs",
                "((g.object_cache_bytes & NIBBLE_MASK) << NIBBLE_SHIFT) | n;",
                "low nibble of a whole u8 split across two bytes; nothing is dropped",
            ),
            (
                "resource.rs",
                "(self.0 & 0x3F) as u8",
                "read-side accessor: extracts bits from a stored value, nothing is written",
            ),
        ],
    },
    Crate {
        name: "dvb-ci-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-mabr",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-si",
        min_files: 100,
        allow: &[],
    },
    Crate {
        name: "dvb-simulcrypt",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-stream",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-subtitle",
        min_files: 5,
        allow: &[
            (
                "segments/clut_definition.rs",
                "(self.y_value << REDUCED_Y_SHIFT) | (self.cr_value >> REDUCED_CR_SHIFT);",
                "reduced-range entry: Y<=63, Cr<=15, Cb<=15, T<=3 are rejected with InvalidValue immediately above (REDUCED_*_MAX); this only packs the already-checked values",
            ),
            (
                "segments/clut_definition.rs",
                "buf[ENTRY_CR_OFFSET] = (self.cr_value << REDUCED_CR_PACK_SHIFT)",
                "same reduced-range check as the previous line",
            ),
            (
                "segments/clut_definition.rs",
                "| (self.cb_value << REDUCED_CB_SHIFT)",
                "same reduced-range check as the previous line",
            ),
        ],
    },
    Crate {
        name: "dvb-t2mi",
        min_files: 1,
        allow: &[
            (
                "packet.rs",
                "(self.superframe_idx << SUPERFRAME_IDX_SHIFT) | self.t2mi_stream_id;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/arbitrary_cells.rs",
                "(self.start_cell_address & BYTE_MASK_U32) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/p2_bias.rs",
                "(self.num_active_bias_cells_per_p2 & BYTE_MASK_U16) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/fef_subpart.rs",
                "(self.subpart_length & BYTE_MASK_U32) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/timestamp.rs",
                "(self.seconds_since_2000 & SECONDS_BYTE_MASK) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/timestamp.rs",
                "(self.utco & UTCO_BYTE_MASK) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "(body.tr_clipping_threshold & BYTE_MASK_U16) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "((body.rfu2 & TR_PAPR_RFU2_MASK) as u8) << TR_PAPR_RFU2_LOW_SHIFT",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "(body.number_of_iterations & BYTE_MASK_U16) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "(body.rfu3 & BYTE_MASK_U32) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "& BYTE_MASK_U16 >> TX_SIG_AUX_TX_ID_SHIFT) as u8)",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "(body.rfu & BYTE_MASK_U32) as u8;",
                "checked at the top of serialize_into (FieldOverflow / check_bits) before this byte split",
            ),
            (
                "payload/individual_addressing.rs",
                "(tx.transmitter_id & BYTE_MASK_U16) as u8;",
                "low byte of a whole u16 split across two bytes; nothing is dropped",
            ),
            (
                "payload/aux_iq.rs",
                "(self.aux_id & NIBBLE_MASK) << AUX_ID_SHIFT;",
                "aux_id is rejected outside 1..=15 earlier in serialize_into",
            ),
            (
                "payload/fef_composite.rs",
                "((u8::from(self.s1_field) << S1_SHIFT) & S1_POSITION_MASK) | (self.s2_field & S2_MASK);",
                "s2_field is rejected above S2_MASK earlier in serialize_into and s1_field is a closed 0..=7 enum",
            ),
            (
                "payload/fef_iq.rs",
                "((u8::from(self.s1_field) & S1_MASK) << S1_SHIFT) | (self.s2_field & S2_MASK);",
                "s2_field is rejected above S2_MASK earlier in serialize_into and s1_field is a closed 0..=7 enum",
            ),
            (
                "payload/fef_null.rs",
                "((u8::from(self.s1_field) & S1_MASK) << S1_SHIFT) | (self.s2_field & S2_MASK);",
                "s2_field is rejected above S2_MASK earlier in serialize_into and s1_field is a closed 0..=7 enum",
            ),
            (
                "payload/timestamp.rs",
                "u8::from(self.bw) & BW_MASK;",
                "bw is a closed enum with values 0..=5",
            ),
            (
                "payload/individual_addressing.rs",
                "reserved function tag",
                "text inside a string literal (`Tables 5 & 6`), not an operator",
            ),
            (
                "payload/l1_current.rs",
                "(pre.s2 & FEF_PRESENT_MASK) == FEF_PRESENT_MASK;",
                "read-side accessor: extracts bits from a stored value, nothing is written",
            ),
        ],
    },
    Crate {
        name: "dvb-tools",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "dvb-vbi",
        min_files: 1,
        allow: &[(
            "payload.rs",
            "(((self.wss_data_block as u8) & WSS_LOW_BYTE_DATA_MASK)",
            "wss_data_block is fit_bits-checked to its width just above; this splits its low byte",
        )],
    },
    Crate {
        name: "dvr-runtime",
        min_files: 7,
        allow: &[],
    },
    Crate {
        name: "examples/isobmff-private-format",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "hls-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "isobmff-tokio",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "media-doctor",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "media-plane",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "mpeg-pes",
        min_files: 1,
        allow: &[(
            "packet.rs",
            "&& b[FLAGS1_OFFSET] & F1_MARKER_MASK == F1_MARKER_VALUE",
            "probe of received bytes: nothing is written",
        )],
    },
    Crate {
        name: "mpeg-ps",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "mpeg-ts",
        min_files: 1,
        allow: &[(
            "owned.rs",
            "let reserved = (packet[offset.start + PCR_RESERVED_BYTE_OFFSET] & PCR_RESERVED_BITS)",
            "extracts the reserved bits the packet already carries; the value then goes through to_field_bytes_with_reserved, which range-checks it",
        )],
    },
    Crate {
        name: "multimux",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "multimux-cli",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "playout-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "rdd29",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "rist-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "rmt-flute",
        min_files: 1,
        allow: &[
            (
                "lct.rs",
                "w |= (self.version as u16 & VERSION_MASK) << VERSION_SHIFT;",
                "version, psi and reserved are fit_bits-checked at the top of serialize_into",
            ),
            (
                "lct.rs",
                "w |= (self.psi as u16 & PSI_MASK) << PSI_SHIFT;",
                "version, psi and reserved are fit_bits-checked at the top of serialize_into",
            ),
            (
                "lct.rs",
                "w |= (self.reserved as u16 & RES_MASK) << RES_SHIFT;",
                "version, psi and reserved are fit_bits-checked at the top of serialize_into",
            ),
            (
                "norm.rs",
                "(self.version << VERSION_SHIFT) | (ty & NIBBLE_MASK);",
                "version and type are fit_bits-checked on the lines above",
            ),
            (
                "norm.rs",
                "(self.backoff << BACKOFF_SHIFT) | (self.gsize & NIBBLE_MASK);",
                "backoff and gsize are fit_bits-checked on the lines above",
            ),
        ],
    },
    Crate {
        name: "rtmp-runtime",
        min_files: 1,
        allow: &[
            (
                "client.rs",
                "SequenceNumber::new((self.bytes_received & SEQUENCE_NUMBER_MASK) as u32)",
                "the acknowledgement sequence number is the byte count modulo 2^32 by definition",
            ),
            (
                "flv.rs",
                "self.timestamp & TIMESTAMP_LOW24_MASK",
                "the low 24 bits of a u32 timestamp; its high byte is written as TimestampExtended, so no bit is dropped",
            ),
        ],
    },
    Crate {
        name: "rtp-packet",
        min_files: 1,
        allow: &[
            (
                "header.rs",
                "byte0 |= (self.csrc.len() as u8) & CC_MASK;",
                "csrc.len() is rejected above MAX_CSRC_COUNT earlier in serialize_into",
            ),
            (
                "header.rs",
                "let mut byte1 = self.payload_type & PAYLOAD_TYPE_MASK;",
                "payload_type is rejected above MAX_PAYLOAD_TYPE earlier in serialize_into",
            ),
            (
                "rtcp/packet.rs",
                "Ok((self.cumulative_lost as u32) & LOST_FIELD_MASK)",
                "cumulative_lost is range-checked to the signed 24-bit range just above; the mask drops only the sign extension",
            ),
        ],
    },
    Crate {
        name: "rtsp-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "scte104",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "scte35-splice",
        min_files: 5,
        allow: &[(
            "dvb_ta/das_descriptor.rs",
            "let (t, r) = (equivalent_segmentation_type & 0x0F, reserved & 0x0F);",
            "DasNibbleOrder::join masks by design; both callers (das_descriptor serialize_into, compact serialize_into_with_order) reject an over-range nibble with fit_mask before calling it",
        )],
    },
    Crate {
        name: "smooth-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "srt-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "ssai-runtime",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "st12-1",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "st2022",
        min_files: 1,
        allow: &[
            (
                "header.rs",
                "(self.ext() << EXT_SHIFT) | f_bit | (self.vsid.to_bits() & VSID_MASK);",
                "validate() runs first and rejects a reserved vsid above VSID_MASK",
            ),
            (
                "header.rs",
                "| (u16::from(self.reserve) & RESERVE_MASK);",
                "validate() runs first and rejects reserve above MAX_RESERVE",
            ),
        ],
    },
    Crate {
        name: "st291",
        min_files: 1,
        allow: &[
            (
                "anc_content.rs",
                "usize::from(self.data_count & PAYLOAD_MASK)",
                "read-side accessor: extracts bits from a stored value, nothing is written (the documented low 8 bits)",
            ),
            (
                "anc_content.rs",
                "(value.count_ones() & 1) as u8",
                "parity bit of a popcount: 0 or 1 by construction",
            ),
        ],
    },
    Crate {
        name: "st337",
        min_files: 1,
        allow: &[
            (
                "burst.rs",
                "(u16::from(self.data_type) & PC_DATA_TYPE_MASK)",
                "Burst::serialize_into calls preamble.validate() before pack_pc; it rejects an over-range data_type, data_type_dependent and data_stream_number, and data_mode is a closed enum",
            ),
            (
                "burst.rs",
                "((self.data_mode.to_bits() & PC_DATA_MODE_MASK) << PC_DATA_MODE_SHIFT)",
                "Burst::serialize_into calls preamble.validate() before pack_pc; it rejects an over-range data_type, data_type_dependent and data_stream_number, and data_mode is a closed enum",
            ),
            (
                "burst.rs",
                "((u16::from(self.data_type_dependent) & PC_DATA_TYPE_DEPENDENT_MASK)",
                "Burst::serialize_into calls preamble.validate() before pack_pc; it rejects an over-range data_type, data_type_dependent and data_stream_number, and data_mode is a closed enum",
            ),
            (
                "burst.rs",
                "((u16::from(self.data_stream_number) & PC_DATA_STREAM_NUMBER_MASK)",
                "Burst::serialize_into calls preamble.validate() before pack_pc; it rejects an over-range data_type, data_type_dependent and data_stream_number, and data_mode is a closed enum",
            ),
        ],
    },
    Crate {
        name: "st377-1",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "timed-metadata",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "transmux",
        min_files: 1,
        allow: &[
            (
                "ts_mux.rs",
                "self.pcr_cc = cc.wrapping_sub(1) & CC_MASK;",
                "4-bit continuity-counter modular decrement",
            ),
            (
                "ts_mux.rs",
                "tp.packet[CC_OFFSET] & CC_MASK",
                "extracts the continuity counter of a built packet: nothing is written",
            ),
        ],
    },
    Crate {
        name: "ts-fix",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "ts-remux",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "ttml-subtitle",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "ule",
        min_files: 1,
        allow: &[],
    },
    Crate {
        name: "webrtc-runtime",
        min_files: 1,
        allow: &[],
    },
];

/// Members the guard does not scan, with the reason.
pub const EXEMPT: &[(&str, &str)] = &[
    (
        "test-alloc",
        "test-only counting allocator; no wire serializer",
    ),
    (
        "test-fixtures",
        "test-only fixture loader; no wire serializer",
    ),
    ("test-harness", "test-only harness; no wire serializer"),
    (
        "dvb-csa",
        "block and stream cipher: every `& MASK` and shift acts on cipher state, and the crate serializes no wire structure",
    ),
    (
        "dvb-conformance",
        "TR 101 290 monitor with no serializer: its only hit is the 4-bit continuity-counter modular increment",
    ),
    (
        "isobmff",
        "codec-configuration serializers are being converted to fit_* by another lane (#4615); remove this entry when it lands and list the crate in TABLE",
    ),
];
