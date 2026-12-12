use super::*;

impl FrameReader<'_, '_> {
    fn flag(&mut self, what: &'static str) -> Result<bool> {
        read_flag(self.reader, what)
    }

    fn field(&mut self, width: u32, what: &'static str) -> Result<u32> {
        read_field(self.reader, width, what)
    }

    fn slot(&self, index: u8) -> Option<RefSlot> {
        self.state.slot(usize::from(index))
    }

    fn id_len(&self) -> u32 {
        self.seq.frame_id_bits
    }

    /// `get_relative_dist( a, b )` (§5.9.3).
    fn relative_dist(&self, a: u32, b: u32) -> i64 {
        let bits = self.seq.order_hint_bits;
        if bits == 0 {
            return 0;
        }
        let diff = i64::from(a) - i64::from(b);
        let m = 1i64 << (bits - 1);
        (diff & (m - 1)) - (diff & m)
    }

    fn previous_primary_state(
        &mut self,
        primary_ref_frame: u8,
        ref_frame_idx: [u8; REFS_PER_FRAME],
    ) -> (
        [Option<GmParams>; REFS_PER_FRAME],
        Option<SegmentationFeatures>,
    ) {
        if primary_ref_frame == PRIMARY_REF_NONE {
            self.saved.loop_filter = LoopFilterDeltas::defaults();
            return (
                [Some(default_gm_params()); REFS_PER_FRAME],
                Some(SegmentationFeatures::CLEARED),
            );
        }
        match ref_frame_idx
            .get(usize::from(primary_ref_frame))
            .and_then(|index| self.slot(*index))
        {
            Some(slot) => {
                self.saved.loop_filter = slot.loop_filter;
                (slot.gm_params, slot.segmentation)
            }
            None => ([None; REFS_PER_FRAME], None),
        }
    }

    fn intra_frame_size(
        &mut self,
        frame_size_override: bool,
        allow_screen_content_tools: bool,
    ) -> Step<(FrameSize, bool)> {
        let size = self.frame_size(frame_size_override)?;
        let size = self.render_size(size)?;
        let allow_intrabc = allow_screen_content_tools
            && size.upscaled_width == size.frame_width
            && self.flag("allow_intrabc")?;
        Ok((size, allow_intrabc))
    }

    fn inter_refs_and_size(
        &mut self,
        frame_size_override: bool,
        error_resilient: bool,
        force_integer_mv: bool,
        order_hint: u32,
    ) -> Step<(FrameSize, [u8; REFS_PER_FRAME])> {
        let seq = self.seq;
        let mut ref_frame_idx = [0u8; REFS_PER_FRAME];
        let short_signaling = seq.order_hint_bits > 0 && self.flag("frame_refs_short_signaling")?;
        if short_signaling {
            let last = self.field(REF_INDEX_BITS, "last_frame_idx")? as u8;
            let gold = self.field(REF_INDEX_BITS, "gold_frame_idx")? as u8;
            ref_frame_idx = self.set_frame_refs(last, gold, order_hint)?;
        }
        for entry in &mut ref_frame_idx {
            if !short_signaling {
                *entry = self.field(REF_INDEX_BITS, "ref_frame_idx")? as u8;
            }
            if seq.frame_id_numbers_present {
                let width = u32::from(seq.delta_frame_id_length_minus_2) + DELTA_FRAME_ID_EXTRA;
                self.field(width, "delta_frame_id_minus_1")?;
            }
        }
        self.header.coded.ref_frame_idx = Some(ref_frame_idx);
        let size = if frame_size_override && !error_resilient {
            self.frame_size_with_refs(ref_frame_idx)?
        } else {
            let size = self.frame_size(frame_size_override)?;
            self.render_size(size)?
        };
        let high_precision = !force_integer_mv && self.flag("allow_high_precision_mv")?;
        self.header.coded.allow_high_precision_mv = Some(high_precision);
        if !self.flag("is_filter_switchable")? {
            self.field(INTERPOLATION_FILTER_BITS, "interpolation_filter")?;
        }
        self.flag("is_motion_mode_switchable")?;
        let use_ref_frame_mvs =
            !error_resilient && seq.enable_ref_frame_mvs && self.flag("use_ref_frame_mvs")?;
        self.header.coded.use_ref_frame_mvs = Some(use_ref_frame_mvs);
        for (hint, index) in self.order_hints.iter_mut().zip(ref_frame_idx) {
            *hint = self
                .state
                .slot(usize::from(index))
                .map(|slot| slot.order_hint);
        }
        Ok((size, ref_frame_idx))
    }

    pub(super) fn uncompressed_header(&mut self) -> Step<()> {
        let seq = self.seq;
        let (frame_type, show_frame) = if seq.reduced_still_picture_header {
            self.header.showable_frame = Some(false);
            self.header.error_resilient_mode = Some(true);
            (FrameType::Key, true)
        } else {
            if self.flag("show_existing_frame")? {
                return self.show_existing_frame();
            }
            let frame_type = FrameType::from_wire(self.field(FRAME_TYPE_BITS, "frame_type")? as u8);
            let show_frame = self.flag("show_frame")?;
            if show_frame && seq.decoder_model_info_present && !seq.equal_picture_interval {
                self.temporal_point_info()?;
            }
            let showable = if show_frame {
                frame_type != FrameType::Key
            } else {
                self.flag("showable_frame")?
            };
            self.header.showable_frame = Some(showable);
            let error_resilient = frame_type == FrameType::Switch
                || (frame_type == FrameType::Key && show_frame)
                || self.flag("error_resilient_mode")?;
            self.header.error_resilient_mode = Some(error_resilient);
            (frame_type, show_frame)
        };
        self.header.frame_type = Some(frame_type);
        self.header.show_frame = show_frame;
        let intra = frame_type.is_intra();
        let error_resilient = self.header.error_resilient_mode == Some(true);
        if frame_type == FrameType::Key && show_frame {
            self.ref_valid = [Some(false); NUM_REF_FRAMES];
            self.order_hints = [Some(0); REFS_PER_FRAME];
        }
        self.header.coded.disable_cdf_update = Some(self.flag("disable_cdf_update")?);
        let allow_screen_content_tools = if seq.force_screen_content_tools == SELECT_TOOLS {
            self.flag("allow_screen_content_tools")?
        } else {
            seq.force_screen_content_tools != 0
        };
        self.header.coded.allow_screen_content_tools = Some(allow_screen_content_tools);
        let mut force_integer_mv = if allow_screen_content_tools {
            if seq.force_integer_mv == SELECT_TOOLS {
                self.flag("force_integer_mv")?
            } else {
                seq.force_integer_mv != 0
            }
        } else {
            false
        };
        if intra {
            force_integer_mv = true;
        }
        self.header.coded.force_integer_mv = Some(force_integer_mv);
        let current_frame_id = if seq.frame_id_numbers_present {
            let id = self.field(self.id_len(), "current_frame_id")?;
            self.mark_ref_frames(id);
            id
        } else {
            0
        };
        self.header.coded.current_frame_id = Some(current_frame_id);
        let frame_size_override = if frame_type == FrameType::Switch {
            true
        } else if seq.reduced_still_picture_header {
            false
        } else {
            self.flag("frame_size_override_flag")?
        };
        self.header.coded.frame_size_override_flag = Some(frame_size_override);
        let order_hint = self.field(seq.order_hint_bits, "order_hint")?;
        self.header.order_hint = Some(order_hint);
        let primary_ref_frame = if intra || error_resilient {
            PRIMARY_REF_NONE
        } else {
            self.field(REF_INDEX_BITS, "primary_ref_frame")? as u8
        };
        self.header.coded.primary_ref_frame = Some(primary_ref_frame);
        if seq.decoder_model_info_present {
            self.buffer_removal_times()?;
        }
        let refresh =
            if frame_type == FrameType::Switch || (frame_type == FrameType::Key && show_frame) {
                ALL_FRAMES
            } else {
                self.field(REFRESH_FLAGS_BITS, "refresh_frame_flags")? as u8
            };
        self.header.refresh_frame_flags = Some(refresh);
        if (!intra || refresh != ALL_FRAMES) && error_resilient && seq.order_hint_bits > 0 {
            for index in 0..NUM_REF_FRAMES {
                let hint = self.field(seq.order_hint_bits, "ref_order_hint")?;
                if let Some(slot) = self.state.slots[index]
                    && slot.order_hint != hint
                {
                    self.ref_valid[index] = Some(false);
                }
            }
        }
        let (size, allow_intrabc, ref_frame_idx) = if intra {
            let (size, allow_intrabc) =
                self.intra_frame_size(frame_size_override, allow_screen_content_tools)?;
            (size, allow_intrabc, [0u8; REFS_PER_FRAME])
        } else {
            let (size, ref_frame_idx) = self.inter_refs_and_size(
                frame_size_override,
                error_resilient,
                force_integer_mv,
                order_hint,
            )?;
            (size, false, ref_frame_idx)
        };
        self.order_hints_final = true;
        self.header.coded.allow_intrabc = Some(allow_intrabc);
        self.header.frame_size = Some(size);
        let disable_frame_end_update_cdf = seq.reduced_still_picture_header
            || self.header.coded.disable_cdf_update == Some(true)
            || self.flag("disable_frame_end_update_cdf")?;
        self.header.coded.disable_frame_end_update_cdf = Some(disable_frame_end_update_cdf);
        let (previous_gm, previous_segmentation) =
            self.previous_primary_state(primary_ref_frame, ref_frame_idx);
        let tile_info = parse_tile_info(self.reader, seq, &size, self.limits)?;
        self.header.coded.tile_info = Some(tile_info);
        let quantizer = self.quantization_params()?;
        self.segmentation_params(primary_ref_frame, previous_segmentation)?;
        self.delta_params(quantizer.base_q_idx, allow_intrabc)?;
        let coded_lossless = self.coded_lossless(&quantizer)?;
        self.header.coded.coded_lossless = Some(coded_lossless);
        let all_lossless = coded_lossless && size.frame_width == size.upscaled_width;
        self.loop_filter_params(coded_lossless || allow_intrabc)?;
        self.loop_filter_final = true;
        self.cdef_params(coded_lossless || allow_intrabc)?;
        self.lr_params(all_lossless || allow_intrabc)?;
        if !coded_lossless {
            self.flag("tx_mode_select")?;
        }
        let reference_select = !intra && self.flag("reference_select")?;
        self.header.coded.reference_select = Some(reference_select);
        self.skip_mode_params(intra, reference_select, ref_frame_idx, order_hint)?;
        let allow_warped_motion = !intra
            && !error_resilient
            && seq.enable_warped_motion
            && self.flag("allow_warped_motion")?;
        self.header.coded.allow_warped_motion = Some(allow_warped_motion);
        self.header.coded.reduced_tx_set = Some(self.flag("reduced_tx_set")?);
        self.global_motion_params(intra, previous_gm)?;
        self.film_grain_params(frame_type, show_frame)?;
        Ok(())
    }

    fn show_existing_frame(&mut self) -> Step<()> {
        let seq = self.seq;
        self.header.show_existing_frame = true;
        self.header.show_frame = true;
        let index = self.field(REF_INDEX_BITS, "frame_to_show_map_idx")? as u8;
        self.header.frame_to_show_map_idx = Some(index);
        if seq.decoder_model_info_present && !seq.equal_picture_interval {
            self.temporal_point_info()?;
        }
        if seq.frame_id_numbers_present {
            self.field(self.id_len(), "display_frame_id")?;
        }
        let shown = self.slot(index);
        self.header.frame_type = shown.map(|slot| slot.frame_type);
        self.header.order_hint = shown.map(|slot| slot.order_hint);
        self.header.frame_size = shown.and_then(|slot| slot.size);
        if let Some(slot) = shown {
            self.header.gm_params = slot.gm_params;
        }
        self.header.refresh_frame_flags = shown.map(|slot| {
            if slot.frame_type == FrameType::Key {
                ALL_FRAMES
            } else {
                0
            }
        });
        Ok(())
    }

    /// `temporal_point_info()` (§5.9.31).
    fn temporal_point_info(&mut self) -> Result<()> {
        let width = self.seq.decoder_model.map_or(0, |model| {
            u32::from(model.frame_presentation_time_length_minus_1) + 1
        });
        self.field(width, "frame_presentation_time").map(drop)
    }

    /// The `buffer_removal_time` loop of §5.9.2.
    fn buffer_removal_times(&mut self) -> Result<()> {
        if !self.flag("buffer_removal_time_present_flag")? {
            return Ok(());
        }
        let width = u32::from(self.seq.buffer_removal_time_length_minus_1) + 1;
        let temporal = u32::from(self.temporal_id);
        let spatial = u32::from(self.spatial_id) + OPERATING_POINT_SPATIAL_SHIFT;
        for point in &self.seq.operating_points {
            if !point.decoder_model_present {
                continue;
            }
            let idc = u32::from(point.idc);
            let in_temporal = (idc >> temporal) & 1 == 1;
            let in_spatial = (idc >> spatial) & 1 == 1;
            if idc == 0 || (in_temporal && in_spatial) {
                read_field(self.reader, width, "buffer_removal_time")?;
            }
        }
        Ok(())
    }

    /// `mark_ref_frames( idLen )` (§5.9.4).
    fn mark_ref_frames(&mut self, current: u32) {
        let id_len = self.id_len();
        let diff_len = u32::from(self.seq.delta_frame_id_length_minus_2) + DELTA_FRAME_ID_EXTRA;
        let window = 1u64 << diff_len;
        let current = u64::from(current);
        for (valid, slot) in self.ref_valid.iter_mut().zip(self.state.slots) {
            let Some(slot) = slot else {
                continue;
            };
            let id = u64::from(slot.frame_id);
            let stale = if current > window {
                id > current || id < current - window
            } else {
                id > current && id < (1u64 << id_len) + current - window
            };
            if stale {
                *valid = Some(false);
            }
        }
    }

    /// `set_frame_refs()` (§7.8).
    fn set_frame_refs(&self, last: u8, gold: u8, order_hint: u32) -> Step<[u8; REFS_PER_FRAME]> {
        const UNSET: i64 = -1;
        let mut shifted = [0i64; NUM_REF_FRAMES];
        let current = 1i64 << self.seq.order_hint_bits.saturating_sub(1);
        for (index, hint) in shifted.iter_mut().enumerate() {
            let slot = known(self.state.slots[index])?;
            *hint = current + self.relative_dist(slot.order_hint, order_hint);
        }
        let mut refs = [UNSET; REFS_PER_FRAME];
        let mut used = [false; NUM_REF_FRAMES];
        refs[LAST_FRAME_SLOT] = i64::from(last);
        refs[GOLDEN_FRAME_SLOT] = i64::from(gold);
        used[usize::from(last)] = true;
        used[usize::from(gold)] = true;
        let pick = |used: &[bool; NUM_REF_FRAMES], backward: bool, latest: bool| -> Option<usize> {
            let mut best: Option<(usize, i64)> = None;
            for (index, hint) in shifted.iter().enumerate() {
                if used[index] || (*hint >= current) != backward {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((_, best_hint)) => {
                        if latest {
                            *hint >= best_hint
                        } else {
                            *hint < best_hint
                        }
                    }
                };
                if better {
                    best = Some((index, *hint));
                }
            }
            best.map(|(index, _)| index)
        };
        for (slot, latest) in [
            (ALTREF_FRAME_SLOT, true),
            (BWDREF_FRAME_SLOT, false),
            (ALTREF2_FRAME_SLOT, false),
        ] {
            if let Some(found) = pick(&used, true, latest) {
                refs[slot] = found as i64;
                used[found] = true;
            }
        }
        for slot in FORWARD_REF_ORDER {
            if refs[slot] < 0
                && let Some(found) = pick(&used, false, true)
            {
                refs[slot] = found as i64;
                used[found] = true;
            }
        }
        let mut earliest: Option<(usize, i64)> = None;
        for (index, hint) in shifted.iter().enumerate() {
            if earliest.is_none_or(|(_, best)| *hint < best) {
                earliest = Some((index, *hint));
            }
        }
        let fallback = earliest.map_or(0, |(index, _)| index as i64);
        let mut out = [0u8; REFS_PER_FRAME];
        for (entry, value) in out.iter_mut().zip(refs) {
            let value = if value < 0 { fallback } else { value };
            *entry = u8::try_from(value).map_err(|_| Halt::Unknown)?;
        }
        Ok(out)
    }

    /// `frame_size()` and `superres_params()` (§5.9.5, §5.9.8).
    fn frame_size(&mut self, override_flag: bool) -> Result<FrameSize> {
        let (width, height) = if override_flag {
            (
                self.field(self.seq.frame_width_bits, "frame_width_minus_1")? + 1,
                self.field(self.seq.frame_height_bits, "frame_height_minus_1")? + 1,
            )
        } else {
            (self.seq.max_frame_width, self.seq.max_frame_height)
        };
        self.superres_params(width, height)
    }

    /// `superres_params()` (§5.9.8) over `UpscaledWidth` and `FrameHeight`.
    fn superres_params(&mut self, upscaled_width: u32, height: u32) -> Result<FrameSize> {
        let use_superres = self.seq.enable_superres && self.flag("use_superres")?;
        let denom = if use_superres {
            self.field(SUPERRES_DENOM_BITS, "coded_denom")? + SUPERRES_DENOM_MIN
        } else {
            SUPERRES_NUM
        };
        let scaled = (u64::from(upscaled_width) * u64::from(SUPERRES_NUM) + u64::from(denom >> 1))
            / u64::from(denom);
        Ok(FrameSize {
            frame_width: u32::try_from(scaled).unwrap_or(upscaled_width),
            frame_height: height,
            upscaled_width,
            render_width: upscaled_width,
            render_height: height,
        })
    }

    /// `render_size()` (§5.9.6).
    fn render_size(&mut self, size: FrameSize) -> Result<FrameSize> {
        if !self.flag("render_and_frame_size_different")? {
            return Ok(size);
        }
        let render_width = self.field(RENDER_SIZE_BITS, "render_width_minus_1")? + 1;
        let render_height = self.field(RENDER_SIZE_BITS, "render_height_minus_1")? + 1;
        Ok(FrameSize {
            render_width,
            render_height,
            ..size
        })
    }

    /// `frame_size_with_refs()` (§5.9.7).
    fn frame_size_with_refs(&mut self, ref_frame_idx: [u8; REFS_PER_FRAME]) -> Step<FrameSize> {
        for index in ref_frame_idx {
            if self.flag("found_ref")? {
                let reference = known(self.slot(index).and_then(|slot| slot.size))?;
                let size =
                    self.superres_params(reference.upscaled_width, reference.frame_height)?;
                return Ok(FrameSize {
                    render_width: reference.render_width,
                    render_height: reference.render_height,
                    ..size
                });
            }
        }
        let size = self.frame_size(true)?;
        Ok(self.render_size(size)?)
    }

    /// `quantization_params()` (§5.9.12).
    fn quantization_params(&mut self) -> Result<Quantizer> {
        let base_q_idx = self.field(BASE_Q_IDX_BITS, "base_q_idx")? as u8;
        self.header.coded.base_q_idx = Some(base_q_idx);
        let mut deltas_zero = self.read_delta_q()? == 0;
        if !self.seq.color_config.mono_chrome {
            let diff_uv_delta =
                self.seq.color_config.separate_uv_delta_q && self.flag("diff_uv_delta")?;
            deltas_zero &= self.read_delta_q()? == 0;
            deltas_zero &= self.read_delta_q()? == 0;
            if diff_uv_delta {
                deltas_zero &= self.read_delta_q()? == 0;
                deltas_zero &= self.read_delta_q()? == 0;
            }
        }
        if self.flag("using_qmatrix")? {
            self.field(QM_LEVEL_BITS, "qm_y")?;
            self.field(QM_LEVEL_BITS, "qm_u")?;
            if self.seq.color_config.separate_uv_delta_q {
                self.field(QM_LEVEL_BITS, "qm_v")?;
            }
        }
        Ok(Quantizer {
            base_q_idx,
            deltas_zero,
        })
    }

    /// `read_delta_q()` (§5.9.13).
    fn read_delta_q(&mut self) -> Result<i32> {
        if self.flag("delta_coded")? {
            read_su(self.reader, SIGNED_DELTA_BITS, "delta_q")
        } else {
            Ok(0)
        }
    }

    /// `segmentation_params()` (§5.9.14).
    fn segmentation_params(
        &mut self,
        primary_ref_frame: u8,
        previous: Option<SegmentationFeatures>,
    ) -> Result<()> {
        let enabled = self.flag("segmentation_enabled")?;
        self.header.coded.segmentation_enabled = Some(enabled);
        if !enabled {
            self.saved.segmentation = Some(SegmentationFeatures::CLEARED);
            return Ok(());
        }
        let update_data = if primary_ref_frame == PRIMARY_REF_NONE {
            true
        } else {
            if self.flag("segmentation_update_map")? {
                self.flag("segmentation_temporal_update")?;
            }
            self.flag("segmentation_update_data")?
        };
        if !update_data {
            self.saved.segmentation = previous;
            return Ok(());
        }
        let mut features = SegmentationFeatures::CLEARED;
        for segment in 0..MAX_SEGMENTS {
            for feature in 0..SEG_LVL_MAX {
                let feature_enabled = self.flag("feature_enabled")?;
                features.enabled[segment][feature] = feature_enabled;
                if !feature_enabled {
                    continue;
                }
                let bits = SEGMENTATION_FEATURE_BITS[feature];
                let limit = SEGMENTATION_FEATURE_MAX[feature];
                features.data[segment][feature] = if SEGMENTATION_FEATURE_SIGNED[feature] {
                    read_su(self.reader, bits + 1, "feature_value")?.clamp(-limit, limit)
                } else {
                    (self.field(bits, "feature_value")? as i32).clamp(0, limit)
                };
            }
        }
        self.saved.segmentation = Some(features);
        Ok(())
    }

    /// `delta_q_params()` and `delta_lf_params()` (§5.9.17, §5.9.18).
    fn delta_params(&mut self, base_q_idx: u8, allow_intrabc: bool) -> Result<()> {
        let delta_q_present = base_q_idx > 0 && self.flag("delta_q_present")?;
        self.header.coded.delta_q_present = Some(delta_q_present);
        if delta_q_present {
            self.field(DELTA_RES_BITS, "delta_q_res")?;
        }
        let delta_lf_present =
            delta_q_present && !allow_intrabc && self.flag("delta_lf_present")?;
        self.header.coded.delta_lf_present = Some(delta_lf_present);
        if delta_lf_present {
            self.field(DELTA_RES_BITS, "delta_lf_res")?;
            self.flag("delta_lf_multi")?;
        }
        Ok(())
    }

    /// `CodedLossless` (§5.9.2) over `get_qindex( 1, segmentId )` (§7.12.2).
    fn coded_lossless(&self, quantizer: &Quantizer) -> Step<bool> {
        if !quantizer.deltas_zero {
            return Ok(false);
        }
        let base = i32::from(quantizer.base_q_idx);
        if self.header.coded.segmentation_enabled != Some(true) {
            return Ok(base == 0);
        }
        let features = known(self.saved.segmentation)?;
        Ok((0..MAX_SEGMENTS).all(|segment| {
            let qindex = if features.enabled[segment][SEG_LVL_ALT_Q] {
                (base + features.data[segment][SEG_LVL_ALT_Q]).clamp(0, QINDEX_RANGE_TOP)
            } else {
                base
            };
            qindex == 0
        }))
    }

    /// `loop_filter_params()` (§5.9.11).
    fn loop_filter_params(&mut self, skipped: bool) -> Result<()> {
        if skipped {
            self.saved.loop_filter = LoopFilterDeltas::defaults();
            return Ok(());
        }
        let level_0 = self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[0]")?;
        let level_1 = self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[1]")?;
        if !self.seq.color_config.mono_chrome && (level_0 != 0 || level_1 != 0) {
            self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[2]")?;
            self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[3]")?;
        }
        self.field(LOOP_FILTER_SHARPNESS_BITS, "loop_filter_sharpness")?;
        if self.flag("loop_filter_delta_enabled")? && self.flag("loop_filter_delta_update")? {
            for index in 0..TOTAL_REFS_PER_FRAME {
                if self.flag("update_ref_delta")? {
                    let delta = read_su(self.reader, SIGNED_DELTA_BITS, "loop_filter_ref_deltas")?;
                    self.saved.loop_filter.ref_deltas[index] = i8::try_from(delta).ok();
                }
            }
            for index in 0..LOOP_FILTER_MODE_DELTAS {
                if self.flag("update_mode_delta")? {
                    let delta = read_su(self.reader, SIGNED_DELTA_BITS, "loop_filter_mode_deltas")?;
                    self.saved.loop_filter.mode_deltas[index] = i8::try_from(delta).ok();
                }
            }
        }
        Ok(())
    }

    /// `cdef_params()` (§5.9.19).
    fn cdef_params(&mut self, skipped: bool) -> Result<()> {
        if skipped || !self.seq.enable_cdef {
            return Ok(());
        }
        self.field(CDEF_PARAM_BITS, "cdef_damping_minus_3")?;
        let cdef_bits = self.field(CDEF_PARAM_BITS, "cdef_bits")?;
        for _ in 0..(1u32 << cdef_bits) {
            self.field(CDEF_PRI_STRENGTH_BITS, "cdef_y_pri_strength")?;
            self.field(CDEF_SEC_STRENGTH_BITS, "cdef_y_sec_strength")?;
            if !self.seq.color_config.mono_chrome {
                self.field(CDEF_PRI_STRENGTH_BITS, "cdef_uv_pri_strength")?;
                self.field(CDEF_SEC_STRENGTH_BITS, "cdef_uv_sec_strength")?;
            }
        }
        Ok(())
    }

    /// `lr_params()` (§5.9.20); `lr_type` 0 is `RESTORE_NONE` through
    /// `Remap_Lr_Type`.
    fn lr_params(&mut self, skipped: bool) -> Result<()> {
        if skipped || !self.seq.enable_restoration {
            self.header.coded.uses_lr = Some(false);
            return Ok(());
        }
        let planes = if self.seq.color_config.mono_chrome {
            1
        } else {
            COLOR_PLANES
        };
        let mut uses_lr = false;
        let mut uses_chroma_lr = false;
        for plane in 0..planes {
            if self.field(LR_TYPE_BITS, "lr_type")? != 0 {
                uses_lr = true;
                uses_chroma_lr |= plane > 0;
            }
        }
        self.header.coded.uses_lr = Some(uses_lr);
        if !uses_lr {
            return Ok(());
        }
        if self.seq.use_128x128_superblock {
            self.flag("lr_unit_shift")?;
        } else if self.flag("lr_unit_shift")? {
            self.flag("lr_unit_extra_shift")?;
        }
        let colour = &self.seq.color_config;
        if colour.subsampling_x == 1 && colour.subsampling_y == 1 && uses_chroma_lr {
            self.flag("lr_uv_shift")?;
        }
        Ok(())
    }

    /// `skip_mode_params()` (§5.9.22).
    fn skip_mode_params(
        &mut self,
        intra: bool,
        reference_select: bool,
        ref_frame_idx: [u8; REFS_PER_FRAME],
        order_hint: u32,
    ) -> Step<()> {
        if intra || !reference_select || self.seq.order_hint_bits == 0 {
            self.header.coded.skip_mode_present = Some(false);
            return Ok(());
        }
        let mut hints = [0u32; REFS_PER_FRAME];
        for (hint, index) in hints.iter_mut().zip(ref_frame_idx) {
            *hint = known(self.slot(index))?.order_hint;
        }
        let mut forward: Option<u32> = None;
        let mut backward: Option<u32> = None;
        for hint in hints {
            if self.relative_dist(hint, order_hint) < 0 {
                if forward.is_none_or(|best| self.relative_dist(hint, best) > 0) {
                    forward = Some(hint);
                }
            } else if self.relative_dist(hint, order_hint) > 0
                && backward.is_none_or(|best| self.relative_dist(hint, best) < 0)
            {
                backward = Some(hint);
            }
        }
        let allowed = match (forward, backward) {
            (None, _) => false,
            (Some(_), Some(_)) => true,
            (Some(forward), None) => hints
                .iter()
                .any(|hint| self.relative_dist(*hint, forward) < 0),
        };
        let present = allowed && self.flag("skip_mode_present")?;
        self.header.coded.skip_mode_present = Some(present);
        Ok(())
    }

    /// `global_motion_params()` (§5.9.24).
    fn global_motion_params(
        &mut self,
        intra: bool,
        previous: [Option<GmParams>; REFS_PER_FRAME],
    ) -> Result<()> {
        if intra {
            self.saved.gm_params = [Some(default_gm_params()); REFS_PER_FRAME];
            return Ok(());
        }
        let high_precision = self.header.coded.allow_high_precision_mv == Some(true);
        for (reference, prior) in previous.iter().enumerate() {
            let gm_type = if !self.flag("is_global")? {
                0
            } else if self.flag("is_rot_zoom")? {
                GM_ROTZOOM
            } else if self.flag("is_translation")? {
                GM_TRANSLATION
            } else {
                GM_AFFINE
            };
            let mut params: [Option<i32>; GM_PARAM_COUNT] = default_gm_params().map(Some);
            let read = |reader: &mut BitReader<'_>, idx: usize| -> Result<Option<i32>> {
                let before = prior.map(|values| values[idx]);
                read_global_param(reader, gm_type, idx, before, high_precision)
            };
            if gm_type >= GM_ROTZOOM {
                for idx in GM_ROTZOOM_ENTRIES {
                    params[idx] = read(self.reader, idx)?;
                }
                if gm_type == GM_AFFINE {
                    for idx in GM_AFFINE_ENTRIES {
                        params[idx] = read(self.reader, idx)?;
                    }
                } else {
                    let [alpha, beta] = GM_ROTZOOM_ENTRIES;
                    let [gamma, delta] = GM_AFFINE_ENTRIES;
                    params[gamma] = params[beta].and_then(i32::checked_neg);
                    params[delta] = params[alpha];
                }
            }
            if gm_type >= GM_TRANSLATION {
                for (idx, param) in params.iter_mut().enumerate().take(GM_TRANSLATION_ENTRIES) {
                    *param = read(self.reader, idx)?;
                }
            }
            let mut complete = [0i32; GM_PARAM_COUNT];
            let mut all_known = true;
            for (slot, value) in complete.iter_mut().zip(params) {
                match value {
                    Some(value) => *slot = value,
                    None => all_known = false,
                }
            }
            self.saved.gm_params[reference] = all_known.then_some(complete);
        }
        Ok(())
    }

    /// `film_grain_params()` (§5.9.30).
    fn film_grain_params(&mut self, frame_type: FrameType, show_frame: bool) -> Result<()> {
        let showable = self.header.showable_frame == Some(true);
        if !self.seq.film_grain_params_present || (!show_frame && !showable) {
            self.header.coded.apply_grain = Some(false);
            return Ok(());
        }
        let apply = self.flag("apply_grain")?;
        self.header.coded.apply_grain = Some(apply);
        if !apply {
            return Ok(());
        }
        self.field(GRAIN_SEED_BITS, "grain_seed")?;
        let update = frame_type != FrameType::Inter || self.flag("update_grain")?;
        if !update {
            self.field(REF_INDEX_BITS, "film_grain_params_ref_idx")?;
            return Ok(());
        }
        let colour = self.seq.color_config;
        let num_y_points = self.field(GRAIN_POINT_COUNT_BITS, "num_y_points")? as usize;
        skip_field(
            self.reader,
            num_y_points.saturating_mul(GRAIN_POINT_BITS),
            "point_y_value and point_y_scaling",
        )?;
        let chroma_from_luma = !colour.mono_chrome && self.flag("chroma_scaling_from_luma")?;
        let (num_cb_points, num_cr_points) = if colour.mono_chrome
            || chroma_from_luma
            || (colour.subsampling_x == 1 && colour.subsampling_y == 1 && num_y_points == 0)
        {
            (0, 0)
        } else {
            let cb = self.field(GRAIN_POINT_COUNT_BITS, "num_cb_points")? as usize;
            skip_field(
                self.reader,
                cb.saturating_mul(GRAIN_POINT_BITS),
                "point_cb_value and point_cb_scaling",
            )?;
            let cr = self.field(GRAIN_POINT_COUNT_BITS, "num_cr_points")? as usize;
            skip_field(
                self.reader,
                cr.saturating_mul(GRAIN_POINT_BITS),
                "point_cr_value and point_cr_scaling",
            )?;
            (cb, cr)
        };
        self.field(GRAIN_PARAM_BITS, "grain_scaling_minus_8")?;
        let lag = self.field(GRAIN_PARAM_BITS, "ar_coeff_lag")? as usize;
        let num_pos_luma = (lag * (lag + 1)) << 1;
        let num_pos_chroma = if num_y_points > 0 {
            skip_field(
                self.reader,
                num_pos_luma * GRAIN_COEFF_BITS,
                "ar_coeffs_y_plus_128",
            )?;
            num_pos_luma + 1
        } else {
            num_pos_luma
        };
        if chroma_from_luma || num_cb_points > 0 {
            skip_field(
                self.reader,
                num_pos_chroma * GRAIN_COEFF_BITS,
                "ar_coeffs_cb_plus_128",
            )?;
        }
        if chroma_from_luma || num_cr_points > 0 {
            skip_field(
                self.reader,
                num_pos_chroma * GRAIN_COEFF_BITS,
                "ar_coeffs_cr_plus_128",
            )?;
        }
        self.field(GRAIN_PARAM_BITS, "ar_coeff_shift_minus_6")?;
        self.field(GRAIN_PARAM_BITS, "grain_scale_shift")?;
        if num_cb_points > 0 {
            skip_field(
                self.reader,
                GRAIN_CHROMA_MULT_BITS,
                "cb_mult, cb_luma_mult, cb_offset",
            )?;
        }
        if num_cr_points > 0 {
            skip_field(
                self.reader,
                GRAIN_CHROMA_MULT_BITS,
                "cr_mult, cr_luma_mult, cr_offset",
            )?;
        }
        self.flag("overlap_flag")?;
        self.flag("clip_to_restricted_range")?;
        Ok(())
    }
}
