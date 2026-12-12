use super::*;

/// What a coded frame header read (§5.9.2), every field `None` once the read
/// stopped for want of reference state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CodedFields {
    pub(super) disable_cdf_update: Option<bool>,
    pub(super) allow_screen_content_tools: Option<bool>,
    pub(super) force_integer_mv: Option<bool>,
    pub(super) current_frame_id: Option<u32>,
    pub(super) frame_size_override_flag: Option<bool>,
    pub(super) primary_ref_frame: Option<u8>,
    pub(super) ref_frame_idx: Option<[u8; REFS_PER_FRAME]>,
    pub(super) allow_intrabc: Option<bool>,
    pub(super) allow_high_precision_mv: Option<bool>,
    pub(super) use_ref_frame_mvs: Option<bool>,
    pub(super) disable_frame_end_update_cdf: Option<bool>,
    pub(super) tile_info: Option<TileInfo>,
    pub(super) base_q_idx: Option<u8>,
    pub(super) segmentation_enabled: Option<bool>,
    pub(super) delta_q_present: Option<bool>,
    pub(super) delta_lf_present: Option<bool>,
    pub(super) coded_lossless: Option<bool>,
    pub(super) uses_lr: Option<bool>,
    pub(super) reference_select: Option<bool>,
    pub(super) skip_mode_present: Option<bool>,
    pub(super) allow_warped_motion: Option<bool>,
    pub(super) reduced_tx_set: Option<bool>,
    pub(super) apply_grain: Option<bool>,
}

/// The state a coded frame will save into the slots it refreshes (§7.20).
pub(super) struct Saved {
    pub(super) loop_filter: LoopFilterDeltas,
    pub(super) segmentation: Option<SegmentationFeatures>,
    pub(super) gm_params: [Option<GmParams>; REFS_PER_FRAME],
}

/// The uncompressed frame header facts (§5.9.2), read with the reference
/// state of a caller-threaded [`DecoderState`].
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// `show_existing_frame`, `f(1)`.
    pub(super) show_existing_frame: bool,
    /// `frame_to_show_map_idx`, `f(3)` on a `show_existing_frame`.
    pub(super) frame_to_show_map_idx: Option<u8>,
    /// `frame_type`; on `show_existing_frame` it is `RefFrameType` of the
    /// shown slot, `None` when that slot is unknown.
    pub(super) frame_type: Option<FrameType>,
    /// `show_frame`; 1 on `show_existing_frame`.
    pub(super) show_frame: bool,
    /// `showable_frame`; `None` on `show_existing_frame`.
    pub(super) showable_frame: Option<bool>,
    /// `error_resilient_mode`; `None` on `show_existing_frame`.
    pub(super) error_resilient_mode: Option<bool>,
    /// `refresh_frame_flags`, read or inferred (§5.9.2).
    pub(super) refresh_frame_flags: Option<u8>,
    /// `order_hint` (or `RefOrderHint` of the shown slot).
    pub(super) order_hint: Option<u32>,
    /// The frame size facts (or the shown slot's).
    pub(super) frame_size: Option<FrameSize>,
    /// The rest of a coded frame header.
    pub(super) coded: CodedFields,
    /// `gm_params[LAST_FRAME..]` (§5.9.24); an entry is `None` when its
    /// `PrevGmParams` came from a slot the state does not hold.
    pub(super) gm_params: [Option<GmParams>; REFS_PER_FRAME],
    /// Bits of the uncompressed header, before `byte_alignment()`; `None`
    /// when reference state the caller does not hold was needed to find it.
    header_bits: Option<usize>,
}

pub(super) struct FrameReader<'r, 'a> {
    pub(super) reader: &'r mut BitReader<'a>,
    pub(super) seq: &'r SequenceHeader,
    pub(super) limits: &'r Av1Limits,
    pub(super) state: &'r DecoderState,
    pub(super) temporal_id: u8,
    pub(super) spatial_id: u8,
    pub(super) header: FrameHeader,
    pub(super) saved: Saved,
    pub(super) order_hints: [Option<u32>; REFS_PER_FRAME],
    pub(super) ref_valid: [Option<bool>; NUM_REF_FRAMES],
    /// `OrderHints` hold this frame's values (§5.9.2).
    pub(super) order_hints_final: bool,
    /// The loop filter deltas hold this frame's values (§5.9.11).
    pub(super) loop_filter_final: bool,
}

impl FrameHeader {
    /// Read the `uncompressed_header()` (§5.9.2) of an `OBU_FRAME_HEADER` or
    /// `OBU_FRAME`, then apply the reference frame update process (§7.20, and
    /// §7.21 for a shown existing key frame) to `state`.
    ///
    /// Call it once per frame, never for an `OBU_REDUNDANT_FRAME_HEADER` or a
    /// repeated `OBU_FRAME_HEADER` of the same frame (§5.9.1
    /// `frame_header_copy`). A field whose value needs a reference slot the
    /// state does not hold is `None`, and so is every field after it. A
    /// malformed header is an error and leaves every slot unknown.
    pub fn parse(
        obu: &Obu<'_>,
        seq: &SequenceHeader,
        limits: &Av1Limits,
        state: &mut DecoderState,
    ) -> Result<Self> {
        let mut reader = BitReader::new(obu.payload);
        let (temporal_id, spatial_id) = obu.header.extension.map_or((0, 0), |extension| {
            (extension.temporal_id, extension.spatial_id)
        });
        let mut frame = FrameReader {
            reader: &mut reader,
            seq,
            limits,
            state,
            temporal_id,
            spatial_id,
            header: FrameHeader {
                show_existing_frame: false,
                frame_to_show_map_idx: None,
                frame_type: None,
                show_frame: false,
                showable_frame: None,
                error_resilient_mode: None,
                refresh_frame_flags: None,
                order_hint: None,
                frame_size: None,
                coded: CodedFields::default(),
                gm_params: [None; REFS_PER_FRAME],
                header_bits: None,
            },
            saved: Saved {
                loop_filter: LoopFilterDeltas::UNKNOWN,
                segmentation: None,
                gm_params: [None; REFS_PER_FRAME],
            },
            order_hints: state.order_hints,
            ref_valid: state.slots.map(|slot| slot.map(|slot| slot.valid)),
            order_hints_final: false,
            loop_filter_final: false,
        };
        let outcome = frame.uncompressed_header();
        let FrameReader {
            header,
            mut saved,
            mut order_hints,
            ref_valid,
            order_hints_final,
            loop_filter_final,
            ..
        } = frame;
        if !order_hints_final {
            order_hints = [None; REFS_PER_FRAME];
        }
        if !loop_filter_final {
            saved.loop_filter = LoopFilterDeltas::UNKNOWN;
        }
        match outcome {
            Err(Halt::Failed(error)) => {
                state.forget();
                Err(error)
            }
            outcome => {
                let mut header = header;
                if outcome.is_ok() {
                    header.header_bits = Some(reader.bits_read());
                    if !header.show_existing_frame {
                        header.gm_params = saved.gm_params;
                    }
                }
                header.update_references(state, saved, order_hints, ref_valid);
                Ok(header)
            }
        }
    }

    /// §7.20 (and §7.21 for a shown existing key frame).
    fn update_references(
        &self,
        state: &mut DecoderState,
        saved: Saved,
        order_hints: [Option<u32>; REFS_PER_FRAME],
        ref_valid: [Option<bool>; NUM_REF_FRAMES],
    ) {
        for (slot, valid) in state.slots.iter_mut().zip(ref_valid) {
            if let (Some(slot), Some(valid)) = (slot.as_mut(), valid) {
                slot.valid = valid;
            }
        }
        if self.show_existing_frame {
            let shown = self
                .frame_to_show_map_idx
                .and_then(|index| state.slot(usize::from(index)));
            match (shown, self.frame_type) {
                (Some(slot), Some(FrameType::Key)) => {
                    let slot = RefSlot {
                        valid: true,
                        ..slot
                    };
                    state.slots = [Some(slot); NUM_REF_FRAMES];
                    state.order_hints = slot.saved_order_hints;
                }
                (Some(_), Some(_)) => {}
                _ => state.forget(),
            }
            return;
        }
        let (Some(refresh), Some(frame_type), Some(order_hint)) =
            (self.refresh_frame_flags, self.frame_type, self.order_hint)
        else {
            state.forget();
            return;
        };
        state.order_hints = order_hints;
        let written = RefSlot {
            valid: true,
            frame_id: self.coded.current_frame_id.unwrap_or(0),
            frame_type,
            order_hint,
            size: self.frame_size,
            saved_order_hints: order_hints,
            gm_params: saved.gm_params,
            loop_filter: saved.loop_filter,
            segmentation: saved.segmentation,
        };
        for (index, slot) in state.slots.iter_mut().enumerate() {
            if (refresh >> index) & 1 == 1 {
                *slot = Some(written);
            }
        }
    }
}

/// `base_q_idx` and whether every `DeltaQ*` is zero (§5.9.12).
pub(super) struct Quantizer {
    pub(super) base_q_idx: u8,
    pub(super) deltas_zero: bool,
}

/// `delta_frame_id_minus_1` is `delta_frame_id_length_minus_2 + 2` bits (§5.9.2).
pub(super) const DELTA_FRAME_ID_EXTRA: u32 = 2;
/// Colour planes when not monochrome (`NumPlanes`, §5.5.2).
pub(super) const COLOR_PLANES: usize = 3;
/// `LAST_FRAME - LAST_FRAME` (§3 reference frame names, §7.8).
pub(super) const LAST_FRAME_SLOT: usize = 0;
/// `GOLDEN_FRAME - LAST_FRAME` (§7.8).
pub(super) const GOLDEN_FRAME_SLOT: usize = 3;
/// `BWDREF_FRAME - LAST_FRAME` (§7.8).
pub(super) const BWDREF_FRAME_SLOT: usize = 4;
/// `ALTREF2_FRAME - LAST_FRAME` (§7.8).
pub(super) const ALTREF2_FRAME_SLOT: usize = 5;
/// `ALTREF_FRAME - LAST_FRAME` (§7.8).
pub(super) const ALTREF_FRAME_SLOT: usize = 6;
/// `Ref_Frame_List` (§7.8), as `refFrame - LAST_FRAME`.
pub(super) const FORWARD_REF_ORDER: [usize; REFS_PER_FRAME - 2] = [1, 2, 4, 5, 6];

impl FrameHeader {
    /// `show_existing_frame`.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// `frame_to_show_map_idx`, on a `show_existing_frame`.
    #[must_use]
    pub const fn frame_to_show_map_idx(&self) -> Option<u8> {
        self.frame_to_show_map_idx
    }
    /// `frame_type`; on a `show_existing_frame` the shown slot's
    /// `RefFrameType`, `None` when that slot is unknown.
    #[must_use]
    pub const fn frame_type(&self) -> Option<FrameType> {
        self.frame_type
    }
    /// `show_frame`.
    #[must_use]
    pub const fn show_frame(&self) -> bool {
        self.show_frame
    }
    /// `showable_frame` of a coded frame.
    #[must_use]
    pub const fn showable_frame(&self) -> Option<bool> {
        self.showable_frame
    }
    /// `error_resilient_mode` of a coded frame.
    #[must_use]
    pub const fn error_resilient_mode(&self) -> Option<bool> {
        self.error_resilient_mode
    }
    /// `refresh_frame_flags`, read or inferred (`allFrames` for a shown key
    /// frame, a switch frame and a shown existing key frame).
    #[must_use]
    pub const fn refresh_frame_flags(&self) -> Option<u8> {
        self.refresh_frame_flags
    }
    /// `order_hint` (`RefOrderHint` of the shown slot on `show_existing_frame`).
    #[must_use]
    pub const fn order_hint(&self) -> Option<u32> {
        self.order_hint
    }
    /// The frame, upscaled and render sizes.
    #[must_use]
    pub const fn frame_size(&self) -> Option<FrameSize> {
        self.frame_size
    }
    /// `disable_cdf_update`.
    #[must_use]
    pub const fn disable_cdf_update(&self) -> Option<bool> {
        self.coded.disable_cdf_update
    }
    /// `allow_screen_content_tools`, read or inferred.
    #[must_use]
    pub const fn allow_screen_content_tools(&self) -> Option<bool> {
        self.coded.allow_screen_content_tools
    }
    /// `force_integer_mv`, read or inferred (1 on intra frames).
    #[must_use]
    pub const fn force_integer_mv(&self) -> Option<bool> {
        self.coded.force_integer_mv
    }
    /// `current_frame_id` (0 without frame id numbers).
    #[must_use]
    pub const fn current_frame_id(&self) -> Option<u32> {
        self.coded.current_frame_id
    }
    /// `frame_size_override_flag`.
    #[must_use]
    pub const fn frame_size_override_flag(&self) -> Option<bool> {
        self.coded.frame_size_override_flag
    }
    /// `primary_ref_frame` (`PRIMARY_REF_NONE` is 7).
    #[must_use]
    pub const fn primary_ref_frame(&self) -> Option<u8> {
        self.coded.primary_ref_frame
    }
    /// `ref_frame_idx[0..7]` of an inter frame, read or set by §7.8.
    #[must_use]
    pub const fn ref_frame_idx(&self) -> Option<[u8; REFS_PER_FRAME]> {
        self.coded.ref_frame_idx
    }
    /// `allow_intrabc`.
    #[must_use]
    pub const fn allow_intrabc(&self) -> Option<bool> {
        self.coded.allow_intrabc
    }
    /// `allow_high_precision_mv` of an inter frame.
    #[must_use]
    pub const fn allow_high_precision_mv(&self) -> Option<bool> {
        self.coded.allow_high_precision_mv
    }
    /// `use_ref_frame_mvs` of an inter frame.
    #[must_use]
    pub const fn use_ref_frame_mvs(&self) -> Option<bool> {
        self.coded.use_ref_frame_mvs
    }
    /// `disable_frame_end_update_cdf`.
    #[must_use]
    pub const fn disable_frame_end_update_cdf(&self) -> Option<bool> {
        self.coded.disable_frame_end_update_cdf
    }
    /// `tile_info()` (§5.9.15).
    #[must_use]
    pub const fn tile_info(&self) -> Option<TileInfo> {
        self.coded.tile_info
    }
    /// `base_q_idx`.
    #[must_use]
    pub const fn base_q_idx(&self) -> Option<u8> {
        self.coded.base_q_idx
    }
    /// `segmentation_enabled`.
    #[must_use]
    pub const fn segmentation_enabled(&self) -> Option<bool> {
        self.coded.segmentation_enabled
    }
    /// `delta_q_present`.
    #[must_use]
    pub const fn delta_q_present(&self) -> Option<bool> {
        self.coded.delta_q_present
    }
    /// `delta_lf_present`.
    #[must_use]
    pub const fn delta_lf_present(&self) -> Option<bool> {
        self.coded.delta_lf_present
    }
    /// `CodedLossless`.
    #[must_use]
    pub const fn coded_lossless(&self) -> Option<bool> {
        self.coded.coded_lossless
    }
    /// `UsesLr` (§5.9.20).
    #[must_use]
    pub const fn uses_lr(&self) -> Option<bool> {
        self.coded.uses_lr
    }
    /// `reference_select`.
    #[must_use]
    pub const fn reference_select(&self) -> Option<bool> {
        self.coded.reference_select
    }
    /// `skip_mode_present`.
    #[must_use]
    pub const fn skip_mode_present(&self) -> Option<bool> {
        self.coded.skip_mode_present
    }
    /// `allow_warped_motion`.
    #[must_use]
    pub const fn allow_warped_motion(&self) -> Option<bool> {
        self.coded.allow_warped_motion
    }
    /// `reduced_tx_set`.
    #[must_use]
    pub const fn reduced_tx_set(&self) -> Option<bool> {
        self.coded.reduced_tx_set
    }
    /// `apply_grain` (0 when no film grain is read).
    #[must_use]
    pub const fn apply_grain(&self) -> Option<bool> {
        self.coded.apply_grain
    }
    /// `gm_params[LAST_FRAME + j][0..6]` for `j = 0..REFS_PER_FRAME` (§5.9.24;
    /// the shown slot's saved values on `show_existing_frame`, §7.21), `None`
    /// where unknown.
    #[must_use]
    pub const fn gm_params(&self) -> [Option<[i32; GM_PARAM_COUNT]>; REFS_PER_FRAME] {
        self.gm_params
    }
    /// Bits of `uncompressed_header()`, before `byte_alignment()`.
    #[must_use]
    pub const fn header_bits(&self) -> Option<usize> {
        self.header_bits
    }
    /// Bytes of the frame header inside an `OBU_FRAME`, after
    /// `byte_alignment()` (§5.10): where its tile group starts.
    #[must_use]
    pub fn header_bytes(&self) -> Option<usize> {
        self.header_bits
            .map(|bits| bits.div_ceil(AV1_BITS_PER_BYTE))
    }
}
