//! The writer against the parser: values built by a generator that reaches
//! every branch of the syntax, and bit strings spelled out from the syntax
//! tables, which a mistake made alike in both halves cannot satisfy.

use super::bit::InlineBytes;
use super::syntax::LanguageTagForm;
use super::*;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn flag(&mut self) -> bool {
        self.below(2) == 1
    }
    fn u8(&mut self, bits: u32) -> u8 {
        self.below(1 << bits) as u8
    }
    fn opt<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        self.flag().then(|| f(self))
    }
    /// A value around the places where an extended code changes its length.
    fn index(&mut self) -> u32 {
        match self.below(4) {
            0 => self.below(3) as u32,
            1 => 3 + self.below(6) as u32,
            2 => 20 + self.below(8) as u32,
            _ => self.below(1 << 20) as u32,
        }
    }
    fn bytes(&mut self, max: u64) -> Vec<u8> {
        (0..self.below(max + 1)).map(|_| self.u8(8)).collect()
    }
    fn inline<const N: usize>(&mut self, len: u8) -> InlineBytes<N> {
        let bytes: Vec<u8> = (0..len).map(|_| self.u8(8)).collect();
        InlineBytes::read(&mut Cursor::new(&bytes), len, "test").expect("fits")
    }
}

/// The branches a run has reached.
type Seen = BTreeSet<String>;

struct Gen {
    rng: Rng,
    seen: Seen,
}

impl Gen {
    fn see(&mut self, what: &str) {
        if !self.seen.contains(what) {
            self.seen.insert(what.into());
        }
    }

    fn emdf(&mut self) -> Ac4EmdfInfo {
        let r = &mut self.rng;
        let (a, b) = (r.below(4) as usize, r.below(4) as usize);
        let lens = [0, 1, 4, 16];
        Ac4EmdfInfo {
            emdf_version: [0, 2, 3, 9, 255][r.below(5) as usize],
            key_id: [0, 6, 7, 15, 255][r.below(5) as usize],
            payloads_substream_index: r.opt(Rng::index),
            reserved_primary: r.inline(lens[a]),
            reserved_secondary: r.inline(lens[b]),
        }
    }

    fn add_emdf(&mut self, present: bool) -> Vec<Ac4EmdfInfo> {
        let n = if present { 1 + self.rng.below(9) } else { 0 };
        (0..n).map(|_| self.emdf()).collect()
    }

    fn content_type(&mut self) -> Option<Ac4ContentType> {
        self.rng.opt(|r| Ac4ContentType {
            content_classifier: r.u8(3),
            language_tag: r.opt(|r| Ac4LanguageTag {
                form: if r.flag() {
                    LanguageTagForm::Chunk {
                        b_start_tag: r.flag(),
                        chunk: r.below(1 << 16) as u16,
                    }
                } else {
                    let len = [0, 2, 5, 63][r.below(4) as usize];
                    LanguageTagForm::Whole(r.inline(len))
                },
            }),
        })
    }

    fn rate(&mut self, ctx: Context) -> (Option<u8>, Option<u8>, Option<u8>) {
        let r = &mut self.rng;
        let sf = (ctx.fs_index == 1 && r.flag()).then(|| r.u8(1));
        match r.below(3) {
            0 => (sf, None, None),
            1 => (sf, Some(r.u8(2) << 1), Some(3)),
            _ => {
                let first = (r.u8(2) << 1) | 1;
                (sf, Some((first << 2) | r.u8(2)), Some(5))
            }
        }
    }

    fn channel_mode_code(&mut self, height: bool) -> u32 {
        let r = &mut self.rng;
        let mut codes = vec![0, 0b10, 0b1100, 0b1101, 0b1110];
        codes.extend(0b1111000..=0b1111101);
        if height {
            codes.extend([
                0b11111100,
                0b11111101,
                0b111111100,
                0b111111101,
                0b111111110,
            ]);
            codes.extend([511, 512, 514, 515, 531, 70_000]);
        } else {
            codes.extend([126, 127, 128, 130, 131, 252, 509, 70_000]);
        }
        codes[r.below(codes.len() as u64) as usize]
    }

    fn chan(&mut self, ctx: Context, present: bool, factor: u8) -> Ac4SubstreamInfoChan {
        let code = self.channel_mode_code(true);
        self.see(&alloc::format!("channel_mode {code}"));
        let (sf_multiplier, bitrate_indicator, bitrate_indicator_bits) = self.rate(ctx);
        let r = &mut self.rng;
        let height = [252, 253, 508, 509].contains(&code);
        Ac4SubstreamInfoChan {
            sus_ver: (ctx.bitstream_version == 1).then(|| r.flag()),
            channel_mode: ChannelMode::from_raw(u64::from(code)),
            channel_mode_code: code,
            b_4_back_channels_present: height.then(|| r.flag()),
            b_centre_present: height.then(|| r.flag()),
            top_channels_present: height.then(|| r.u8(2)),
            sf_multiplier,
            bitrate_indicator,
            bitrate_indicator_bits,
            add_ch_base: (122..=125).contains(&code).then(|| r.flag()),
            b_audio_ndot: (0..factor).map(|_| r.flag()).collect(),
            substream_index: present.then(|| r.index()),
        }
    }

    fn bed_object(&mut self, n_signals: u16) -> Ac4BedObjectAssignment {
        let kind = self.rng.below(6);
        self.see(&alloc::format!("bed_dyn_obj {kind}"));
        let r = &mut self.rng;
        match kind {
            0 => Ac4BedObjectAssignment::DynamicOnly,
            1 => Ac4BedObjectAssignment::Isf(r.u8(3)),
            2 => Ac4BedObjectAssignment::ChannelAssignCode(r.u8(3)),
            3 => Ac4BedObjectAssignment::NonstdFlags(r.below(1 << 17) as u32),
            4 => Ac4BedObjectAssignment::StdFlags(r.below(1 << 10) as u16),
            _ => {
                let n = 1 + r.below(u64::from(n_signals));
                Ac4BedObjectAssignment::Channels((0..n).map(|_| r.u8(4)).collect())
            }
        }
    }

    fn top(&mut self) -> Option<Ac4TopDownmix> {
        self.rng.opt(|r| Ac4TopDownmix {
            to_front_side_back: r.opt(|r| {
                let gain = r.u8(3);
                [
                    Ac4DownmixGain::Front(gain),
                    Ac4DownmixGain::Side(gain),
                    Ac4DownmixGain::Back(gain),
                ][r.below(3) as usize]
            }),
            to_front_side: r.opt(|r| {
                let gain = r.u8(3);
                [Ac4DownmixGain::Front(gain), Ac4DownmixGain::Side(gain)][r.below(2) as usize]
            }),
        })
    }

    fn trim(&mut self) -> Ac4Trim {
        let r = &mut self.rng;
        let global_trim_mode = r.u8(2);
        let n = if global_trim_mode == 2 { 9 } else { 0 };
        let balance = |r: &mut Rng| Ac4TrimBalance {
            towards_back: r.flag(),
            amount: r.u8(4),
        };
        Ac4Trim {
            warp_mode: r.u8(2),
            reserved: r.u8(2),
            global_trim_mode,
            configs: (0..n)
                .map(|_| match r.below(4) {
                    0 => Ac4TrimConfig::Default,
                    1 => Ac4TrimConfig::Disabled,
                    _ => Ac4TrimConfig::Custom {
                        centre: r.opt(|r| r.u8(4)),
                        surround: r.opt(|r| r.u8(4)),
                        height: r.opt(|r| r.u8(4)),
                        top_bottom: r.opt(balance),
                        listener: r.opt(balance),
                    },
                })
                .collect(),
        }
    }

    fn bed_render(&mut self) -> Ac4BedRenderInfo {
        let (top_middle, top_back, top_front) = (self.top(), self.top(), self.top());
        self.rng.opt(|_| ()).map_or(
            Ac4BedRenderInfo {
                stereo_downmix: None,
                bed_downmix: None,
            },
            |()| {
                let r = &mut self.rng;
                let ltrt = r.opt(|r| (r.u8(3), r.u8(3)));
                Ac4BedRenderInfo {
                    stereo_downmix: r.opt(|r| Ac4StereoDownmix {
                        loro_centre_mixgain: r.u8(3),
                        loro_surround_mixgain: r.u8(3),
                        ltrt_centre_mixgain: ltrt.map(|g| g.0),
                        ltrt_surround_mixgain: ltrt.map(|g| g.1),
                        lfe_mixgain: r.opt(|r| r.u8(5)),
                        preferred_dmx_method: r.u8(2),
                    }),
                    bed_downmix: r.opt(|r| Ac4BedDownmix {
                        gain_w_to_f_code: r.opt(|r| r.u8(3)),
                        gain_b4_to_b2_code: r.opt(|r| r.u8(3)),
                        top_middle,
                        top_back,
                        top_front,
                        gain_tfb_to_tm_code: (top_back.is_some() || top_front.is_some())
                            .then(|| r.opt(|r| r.u8(3)))
                            .flatten(),
                    }),
                }
            },
        )
    }

    fn additional_data(&mut self) -> Ac4OamdAdditionalData {
        let trim = self.rng.opt(|_| ()).map(|()| self.trim());
        let bed_render_info = self.rng.opt(|_| ()).map(|()| self.bed_render());
        let r = &mut self.rng;
        let hp_operation_mode = r.u8(3);
        let headphone = r.opt(|r| Ac4HeadphoneInfo {
            hp_operation_mode,
            b_head_track_disable_all: [1, 2].contains(&hp_operation_mode).then(|| r.flag()),
        });
        let add_data = r.bytes(3);
        let mut data = Ac4OamdAdditionalData {
            add_data_bytes: 1,
            trim,
            bed_render_info,
            headphone,
            add_data_leading: 0,
            add_data,
        };
        // The length that holds the content: the first the writer accepts.
        while data.clone().encoded().is_err() {
            data.add_data_bytes += 1;
            assert!(data.add_data_bytes < 100, "no length fits {data:?}");
        }
        data.add_data_leading = 1;
        if data.clone().encoded().is_err() {
            data.add_data_leading = 0;
            self.see("add_data starts on a byte");
        }
        if data.add_data_bytes == 1 {
            self.see("add_data of one byte");
        }
        data
    }

    fn ajoc(&mut self, ctx: Context, present: bool, factor: u8) -> Ac4SubstreamInfoAjoc {
        let b_static_dmx = self.rng.flag();
        let n_dmx = if b_static_dmx { 5 } else { 1 + self.rng.u8(4) };
        let n_upmix = [1, 2, 3, 15, 16, 17, 23, 24, 25, 100][self.rng.below(10) as usize];
        let dmx_assignment = (!b_static_dmx).then(|| self.bed_object(u16::from(n_dmx)));
        let upmix_assignment = self.bed_object(n_upmix);
        let additional_data = self.rng.opt(|_| ()).map(|()| self.additional_data());
        let (sf_multiplier, bitrate_indicator, bitrate_indicator_bits) = self.rate(ctx);
        let r = &mut self.rng;
        Ac4SubstreamInfoAjoc {
            b_lfe: r.flag(),
            b_static_dmx,
            n_fullband_dmx_signals: n_dmx,
            dmx_assignment,
            oamd_common_data: r.opt(|r| Ac4OamdCommonData {
                master_screen_size_ratio_code: r.opt(|r| r.u8(5)),
                b_bed_object_chan_distribute: r.flag(),
                additional_data,
            }),
            n_fullband_upmix_signals: n_upmix,
            upmix_assignment,
            sf_multiplier,
            bitrate_indicator,
            bitrate_indicator_bits,
            b_audio_ndot: (0..factor).map(|_| r.flag()).collect(),
            substream_index: present.then(|| r.index()),
        }
    }

    fn object(&mut self, ctx: Context, present: bool, factor: u8) -> Ac4SubstreamInfoObj {
        let (sf_multiplier, bitrate_indicator, bitrate_indicator_bits) = self.rate(ctx);
        let kind = self.rng.below(8);
        self.see(&alloc::format!("object {kind}"));
        let r = &mut self.rng;
        let assignment = match kind {
            0 => Ac4ObjectAssignment::Dynamic { b_lfe: r.flag() },
            1 => Ac4ObjectAssignment::Bed(None),
            2 => Ac4ObjectAssignment::Bed(Some(Ac4BedAssignment::ChannelAssignCode(r.u8(3)))),
            3 => Ac4ObjectAssignment::Bed(Some(Ac4BedAssignment::NonstdFlags(
                r.below(1 << 17) as u32
            ))),
            4 => {
                Ac4ObjectAssignment::Bed(Some(Ac4BedAssignment::StdFlags(r.below(1 << 10) as u16)))
            }
            5 => Ac4ObjectAssignment::Isf(None),
            6 => Ac4ObjectAssignment::Isf(Some(r.u8(3))),
            _ => Ac4ObjectAssignment::Reserved(r.bytes(15)),
        };
        Ac4SubstreamInfoObj {
            n_objects_code: r.u8(3),
            assignment,
            sf_multiplier,
            bitrate_indicator,
            bitrate_indicator_bits,
            b_audio_ndot: (0..factor).map(|_| r.flag()).collect(),
            substream_index: present.then(|| r.index()),
        }
    }

    fn group(&mut self, ctx: Context, factor: u8) -> Ac4SubstreamGroupInfo {
        let present = self.rng.flag();
        let b_hsf_ext = self.rng.flag();
        let n = [1, 2, 4, 5, 6, 9][self.rng.below(6) as usize];
        self.see(&alloc::format!("n_lf_substreams {n}"));
        let channel_coded = self.rng.flag();
        let substreams: Vec<_> = (0..n)
            .map(|_| {
                if channel_coded {
                    Ac4SubstreamKind::Channel(self.chan(ctx, present, factor))
                } else if self.rng.flag() {
                    Ac4SubstreamKind::Ajoc(self.ajoc(ctx, present, factor))
                } else {
                    Ac4SubstreamKind::Object(self.object(ctx, present, factor))
                }
            })
            .collect();
        let content_type = self.content_type();
        let r = &mut self.rng;
        Ac4SubstreamGroupInfo {
            b_substreams_present: present,
            b_hsf_ext,
            n_lf_substreams: n,
            oamd_substream: (!channel_coded && r.flag()).then(|| Ac4OamdSubstreamInfo {
                b_oamd_ndot: r.flag(),
                substream_index: present.then(|| r.index()),
            }),
            substreams,
            hsf_ext_substream_indices: if present && b_hsf_ext {
                (0..n).map(|_| r.index()).collect()
            } else {
                Vec::new()
            },
            content_type,
        }
    }

    fn multiply(&mut self, ctx: Context) -> Ac4FrameRateMultiply {
        let b_multiplier =
            [0, 1, 2, 3, 4, 7, 8, 9].contains(&ctx.frame_rate_index) && self.rng.flag();
        Ac4FrameRateMultiply {
            b_multiplier,
            multiplier_bit: b_multiplier
                && (2..=4).contains(&ctx.frame_rate_index)
                && self.rng.flag(),
        }
    }

    fn presentation_v1(&mut self, ctx: Context) -> Ac4PresentationV1Info {
        let inline = ctx.bitstream_version == 1;
        let config = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(5),
        ]
        .into_iter()
        .chain([Some(6), Some(7), Some(8), Some(11)])
        .nth(self.rng.below(12) as usize)
        .expect("in range");
        self.see(&alloc::format!("v1 config {config:?} inline {inline}"));
        let frame_rate_multiply = self.multiply(ctx);
        let frame_rate_factor = [1, 2, 0, 4][usize::from(frame_rate_multiply.b_multiplier)
            + 2 * usize::from(frame_rate_multiply.multiplier_bit)];
        self.see(&alloc::format!("frame_rate_factor {frame_rate_factor}"));
        let (groups, counted) = match config {
            None => (1, 1),
            Some(0 | 2) => (2, 2),
            Some(1) => (2, 1),
            Some(3) => (3, 3),
            Some(4) => (3, 2),
            Some(5) => {
                let n = [2, 4, 5, 8, 9][self.rng.below(5) as usize];
                (n, n)
            }
            _ => (0, 0),
        };
        let index = ctx.frame_rate_index;
        let quarter = (10..=12).contains(&index);
        let half = quarter || ((5..=9).contains(&index) && frame_rate_factor == 1);
        let bare = config == Some(6);
        let b_frame_rate_fraction = !bare && half && self.rng.flag();
        let b_add_emdf_substreams = bare || self.rng.flag();
        let add_emdf_info = self.add_emdf(b_add_emdf_substreams);
        let emdf = (!bare).then(|| self.emdf());
        let substream_groups = if inline {
            (0..groups)
                .map(|_| self.group(ctx, frame_rate_factor))
                .collect()
        } else {
            Vec::new()
        };
        let r = &mut self.rng;
        let b_presentation_filter = !bare && r.flag();
        let presentation_id = (!bare).then(|| r.opt(Rng::index)).flatten();
        let mut p = Ac4PresentationV1Info {
            b_single_substream_group: config.is_none(),
            presentation_config: config,
            presentation_version: if inline { 0 } else { r.below(4) as u8 },
            md_compat: (!inline && !bare).then(|| r.u8(3)),
            b_presentation_id: presentation_id.is_some(),
            presentation_id,
            frame_rate_multiply,
            frame_rate_fraction: Ac4FrameRateFraction {
                b_frame_rate_fraction,
                b_frame_rate_fraction_is_4: b_frame_rate_fraction && quarter && r.flag(),
            },
            frame_rate_factor,
            emdf,
            b_presentation_filter,
            b_enable_presentation: b_presentation_filter.then(|| r.flag()),
            sgi_group_indices: if inline {
                Vec::new()
            } else {
                (0..groups).map(|_| r.below(12)).collect()
            },
            b_multi_pid: config.is_some() && !bare && r.flag(),
            n_substream_groups: counted,
            substream_groups,
            config_ext_info: (config >= Some(7)).then(|| ext_info(r)),
            b_pre_virtualized: !bare && r.flag(),
            b_add_emdf_substreams,
            add_emdf_info,
            b_alternative: !bare && r.flag(),
            b_pres_ndot: !bare && r.flag(),
            presentation_substream_index: (!bare).then(|| r.index()),
        };
        if bare {
            p.frame_rate_multiply = Ac4FrameRateMultiply::NONE;
            p.frame_rate_factor = 1;
        }
        p
    }

    fn presentation_info(&mut self, ctx: Context) -> Ac4PresentationInfo {
        let config = [None]
            .into_iter()
            .chain((0..9).map(Some))
            .nth(self.rng.below(10) as usize)
            .expect("in range");
        self.see(&alloc::format!(
            "v0 config {config:?} version {}",
            ctx.bitstream_version
        ));
        let bare = config == Some(6);
        let frame_rate_multiply = if bare {
            Ac4FrameRateMultiply::NONE
        } else {
            self.multiply(ctx)
        };
        let factor = frame_rate_multiply.frame_rate_factor();
        let n = match config {
            Some(0..=2) => 2,
            Some(3 | 4) => 3,
            None | Some(5) => 1,
            _ => 0,
        };
        let substreams = (0..n)
            .map(|_| {
                let code = self.channel_mode_code(false);
                let (sf_multiplier, bitrate_indicator, bitrate_indicator_bits) = self.rate(ctx);
                let content_type = self.content_type();
                let r = &mut self.rng;
                Ac4SubstreamInfo {
                    channel_mode: if code < 126 {
                        ChannelMode::from_raw(u64::from(code))
                    } else {
                        ChannelMode::reserved(code)
                    },
                    channel_mode_code: code,
                    sf_multiplier,
                    bitrate_indicator,
                    bitrate_indicator_bits,
                    add_ch_base: (122..=125).contains(&code).then(|| r.flag()),
                    content_type,
                    b_iframe: (0..factor).map(|_| r.flag()).collect(),
                    substream_index: r.index(),
                }
            })
            .collect();
        let b_add_emdf_substreams = bare || self.rng.flag();
        let add_emdf_info = self.add_emdf(b_add_emdf_substreams);
        let emdf = (!bare).then(|| self.emdf());
        let config_ext_info = if ctx.bitstream_version == 1 && config == Some(7) {
            Some(self.nesting_ext_info(ctx))
        } else {
            (config >= Some(7)).then(|| ext_info(&mut self.rng))
        };
        let r = &mut self.rng;
        let b_hsf_ext = config.is_some() && !bare && r.flag();
        Ac4PresentationInfo {
            presentation_config: config,
            presentation_version: r.below(3) as u8,
            md_compat: (!bare).then(|| r.u8(3)),
            presentation_id: (!bare).then(|| r.opt(Rng::index)).flatten(),
            frame_rate_multiply,
            emdf,
            b_hsf_ext,
            hsf_ext_substream_index: (b_hsf_ext && n > 0).then(|| r.index()),
            substreams,
            config_ext_info,
            b_pre_virtualized: !bare && r.flag(),
            b_add_emdf_substreams,
            add_emdf_info,
        }
    }

    fn nesting_ext_info(&mut self, ctx: Context) -> Ac4PresentationConfigExtInfo {
        let presentation = self.presentation_v1(ctx);
        let mut ext = Ac4PresentationConfigExtInfo {
            b_more_skip_bytes: false,
            presentation: Some(Box::new(presentation)),
            padding: 0,
            reserved: self.rng.bytes(4),
        };
        let long = ext.write(&mut Sink::default(), ctx, true).is_err();
        ext.b_more_skip_bytes = long || self.rng.flag();
        ext.padding = 1;
        if ext.write(&mut Sink::default(), ctx, true).is_err() {
            ext.padding = 0;
        }
        ext
    }

    fn toc(&mut self) -> Ac4Toc {
        let bitstream_version = [0, 1, 2, 3, 4, 200][self.rng.below(6) as usize];
        let wait_frames = self.rng.opt(|r| r.u8(3));
        let r = &mut self.rng;
        let n_presentations = [0, 1, 1, 2, 5, 6][r.below(6) as usize];
        let header = Ac4TocHeader {
            bitstream_version,
            sequence_counter: r.below(1 << 10) as u16,
            wait_frames,
            br_code: wait_frames.filter(|n| *n > 0).map(|_| r.u8(2)),
            fs_index: r.u8(1),
            frame_rate_index: r.u8(4),
            b_iframe_global: r.flag(),
            b_single_presentation: n_presentations == 1,
            n_presentations,
            payload_base: [0, 1, 31, 32, 39, 40, 41, 5000][r.below(8) as usize],
        };
        let ctx = header.context();
        let old = bitstream_version <= 1;
        let mut presentation_infos = Vec::new();
        let mut presentations = Vec::new();
        for _ in 0..n_presentations {
            if old {
                presentation_infos.push(self.presentation_info(ctx));
            } else {
                presentations.push(self.presentation_v1(ctx));
            }
        }
        let factors = GroupFactors::new(&presentations);
        let substream_groups = (0..total_n_substream_groups(&presentations))
            .map(|index| self.group(ctx, factors.of(index)))
            .collect();
        let r = &mut self.rng;
        let n_substreams = [1, 1, 2, 3, 4, 7, 8][r.below(7) as usize];
        let n_sizes = if n_substreams == 1 && r.flag() {
            0
        } else {
            n_substreams
        };
        let mut toc = Ac4Toc {
            header,
            program_id: (!old)
                .then(|| {
                    r.opt(|r| Ac4ProgramId {
                        short_program_id: r.below(1 << 16) as u16,
                        program_uuid: r.opt(|r| core::array::from_fn(|_| r.u8(8))),
                    })
                })
                .flatten(),
            presentation_infos,
            presentations,
            substream_groups,
            n_substreams,
            substream_sizes: Vec::new(),
            substream_size_extended: Vec::new(),
            padding: 0,
            toc_bits: 0,
        };
        for _ in 0..n_sizes {
            let extended = r.flag();
            let size = if extended {
                [0, 1023, 1024, 5000, 1 << 25][r.below(5) as usize]
            } else {
                r.below(1024)
            };
            toc.substream_sizes.push(size);
            toc.substream_size_extended.push(extended);
        }
        toc.padding = 1;
        if toc.encode().is_err() {
            toc.padding = 0;
        }
        toc.toc_bits = toc.encode().expect("a generated TOC is writable").len() * 8;
        toc
    }
}

impl Ac4OamdAdditionalData {
    fn encoded(self) -> Result<Vec<u8>> {
        let mut w = Sink::default();
        Ac4OamdCommonData {
            master_screen_size_ratio_code: None,
            b_bed_object_chan_distribute: false,
            additional_data: Some(self),
        }
        .write(&mut w)?;
        Ok(w.into_vec())
    }
}

fn ext_info(r: &mut Rng) -> Ac4PresentationConfigExtInfo {
    let reserved: Vec<u8> = r.bytes(70);
    Ac4PresentationConfigExtInfo {
        b_more_skip_bytes: reserved.len() > 31 || r.flag(),
        presentation: None,
        padding: 0,
        reserved,
    }
}

const RUNS: usize = 1200;

#[test]
fn generated_tocs_come_back_equal_and_byte_identical() {
    let mut g = Gen {
        rng: Rng(0x9E37_79B9_7F4A_7C15),
        seen: Seen::new(),
    };
    for run in 0..RUNS {
        let toc = g.toc();
        let bytes = toc.try_to_bytes().expect("writable");
        assert_eq!(toc.serialized_len(), bytes.len());
        let mut frame = bytes.clone();
        frame.extend([0xA5; 5]);
        let again = Ac4Toc::parse(&frame).unwrap_or_else(|e| panic!("run {run}: {e}\n{toc:#?}"));
        assert_eq!(again, toc, "run {run}");
        assert_eq!(again.toc_bits(), bytes.len() * 8);
        assert_eq!(again.try_to_bytes().expect("writable"), bytes, "run {run}");
    }
    let mut expected: Vec<String> = Vec::new();
    for config in [None]
        .into_iter()
        .chain([0, 1, 2, 3, 4, 5, 6, 7, 8, 11].map(Some))
    {
        for inline in [false, true] {
            expected.push(alloc::format!("v1 config {config:?} inline {inline}"));
        }
    }
    for config in [None].into_iter().chain((0..9).map(Some)) {
        for version in [0, 1] {
            expected.push(alloc::format!("v0 config {config:?} version {version}"));
        }
    }
    expected.extend((0..6).map(|n| alloc::format!("bed_dyn_obj {n}")));
    expected.extend((0..8).map(|n| alloc::format!("object {n}")));
    expected.extend([1, 2, 4, 5, 6, 9].map(|n| alloc::format!("n_lf_substreams {n}")));
    expected.extend([1, 2, 4].map(|n| alloc::format!("frame_rate_factor {n}")));
    expected.extend(
        [
            0, 2, 12, 13, 14, 120, 121, 122, 123, 124, 125, 252, 253, 508, 509, 510, 511, 514, 515,
        ]
        .map(|n| alloc::format!("channel_mode {n}")),
    );
    expected.push("add_data of one byte".into());
    expected.push("add_data starts on a byte".into());
    let missing: Vec<_> = expected.iter().filter(|b| !g.seen.contains(*b)).collect();
    assert!(missing.is_empty(), "branches never generated: {missing:?}");
}

#[test]
fn a_flipped_bit_is_refused_or_written_back_as_it_was_read() {
    let mut g = Gen {
        rng: Rng(0x0123_4567_89AB_CDEF),
        seen: Seen::new(),
    };
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..40 {
        let toc = g.toc();
        let bytes = toc.try_to_bytes().expect("writable");
        if bytes.len() > 120 {
            continue;
        }
        for bit in 0..bytes.len() * 8 {
            let mut flipped = bytes.clone();
            flipped[bit / 8] ^= 0x80 >> (bit % 8);
            flipped.extend([0; 64]);
            match Ac4Toc::parse(&flipped) {
                Ok(other) => {
                    let end = other.toc_bits() / 8;
                    assert_eq!(
                        other.try_to_bytes().expect("a parsed TOC is writable"),
                        flipped[..end],
                        "bit {bit}"
                    );
                    assert_ne!(other, toc, "bit {bit} is not in the model");
                    accepted += 1;
                }
                Err(_) => refused += 1,
            }
        }
    }
    assert!(accepted > 1000 && refused > 10, "{accepted} {refused}");
}

/// Bits spelled as text: `0`/`1`, spaces free.
fn bits(text: &str) -> Vec<u8> {
    let mut sink = Sink::default();
    for bit in text.chars().filter(|c| !c.is_whitespace()) {
        sink.flag(bit == '1', "bit").expect("a bit");
    }
    sink.into_vec()
}

fn parse_both_ways(text: &str) -> Ac4Toc {
    let bytes = bits(text);
    let toc = Ac4Toc::parse(&bytes).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(toc.toc_bits(), bytes.len() * 8, "the whole TOC is read");
    assert_eq!(toc.try_to_bytes().expect("writable"), bytes);
    toc
}

/// `bitstream_version` 2, 44.1 kHz, `frame_rate_index` 13, one presentation,
/// no payload base, no program id.
const V2: &str = "10 0000000000 0 0 1101 1 1 0 0";
/// The same header for `bitstream_version` 0 and 1, which have no program id.
const V0: &str = "00 0000000000 0 0 1101 1 1 0";
const V1: &str = "01 0000000000 0 0 1101 1 1 0";
/// `emdf_info()` with version 0, key 0 and nothing else.
const EMDF: &str = "00 000 0 00 00";
/// A single stereo substream group without substreams.
const STEREO_GROUP: &str = "0 0 1 1  10 0 0  0";
/// `substream_index_table()`: one substream, no size.
const TABLE: &str = "01 0";

fn text(parts: &[&str]) -> String {
    parts.concat()
}

#[test]
fn dialogue_enhancement_configurations_have_one_specifier_more_than_they_count() {
    for (config, indices, counted, groups) in [
        ("001", "000 001", 1, 2),
        ("100", "000 001 010", 2, 3),
        ("000", "000 001", 2, 2),
    ] {
        let group_list = STEREO_GROUP.repeat(groups);
        let toc = parse_both_ways(&text(&[
            V2,
            "0",
            config,
            "10 000 0",
            EMDF,
            "0 0",
            indices,
            "0 0  0 0 00",
            &group_list,
            TABLE,
        ]));
        let p = &toc.presentations()[0];
        assert_eq!(p.sgi_group_indices().len(), groups, "config {config}");
        assert_eq!(p.n_substream_groups(), counted, "config {config}");
        assert_eq!(toc.substream_groups().len(), groups, "config {config}");
    }
}

#[test]
fn the_group_count_is_one_above_the_largest_index_not_the_sum_of_the_uses() {
    let single = |index: &str| text(&["1 10 000 0", EMDF, "0", index, "0 0 0 0 00"]);
    // Two presentations of the same group: one group follows.
    let header = "10 0000000000 0 0 1101 1 0 1 00 0 0 0";
    let shared = text(&[header, &single("000"), &single("000"), STEREO_GROUP, TABLE]);
    assert_eq!(parse_both_ways(&shared).substream_groups().len(), 1);
    // A presentation of group 2 alone: three groups follow.
    let gap = text(&[V2, &single("010"), &STEREO_GROUP.repeat(3), TABLE]);
    assert_eq!(parse_both_ways(&gap).substream_groups().len(), 3);
}

#[test]
fn channel_mode_code_words_have_up_to_nine_bits() {
    for (word, extra, mode) in [
        ("0", "", ChannelMode::Mono),
        ("1110", "", ChannelMode::FiveOne),
        ("1111101", "1", ChannelMode::SevenOneTop),
        ("11111100", "", ChannelMode::SevenZeroFour),
        ("11111101", "", ChannelMode::SevenOneFour),
        ("111111100", "", ChannelMode::NineZeroFour),
        ("111111101", "", ChannelMode::NineOneFour),
        ("111111110", "", ChannelMode::TwentyTwoTwo),
        ("111111111 00 0", "", ChannelMode::Reserved(511)),
        ("111111111 00 1 01 0", "", ChannelMode::Reserved(516)),
    ] {
        let height = matches!(
            mode,
            ChannelMode::SevenZeroFour
                | ChannelMode::SevenOneFour
                | ChannelMode::NineZeroFour
                | ChannelMode::NineOneFour
        );
        let layout = if height { "1 0 11" } else { "" };
        let toc = parse_both_ways(&text(&[
            V2,
            "1 10 000 0",
            EMDF,
            "0 000 0 0 0 0 00",
            "0 0 1 1",
            word,
            layout,
            "0",
            extra,
            "0",
            "0",
            TABLE,
        ]));
        let Ac4SubstreamKind::Channel(chan) = &toc.substream_groups()[0].substreams()[0] else {
            panic!("a channel-coded group");
        };
        assert_eq!(chan.channel_mode(), mode, "{word}");
        assert_eq!(chan.top_channels_present(), height.then_some(3), "{word}");
        assert_eq!(chan.b_centre_present(), height.then_some(false), "{word}");
    }
}

#[test]
fn a_version_0_toc_holds_its_presentations_and_substreams() {
    let hsf = "01";
    let toc = parse_both_ways(&text(&[
        V0,
        // Main and associated audio, presentation_version 0, md_compat 1,
        // presentation_id 6.
        "0 010 0 001 1 00 1 10 0",
        EMDF,
        "1",
        // 5.1, 32 kbit/s in the five-bit form, English, I-frame, index 0.
        "1110 1 00100 1 000 1 0 000010 01100101 01101110 1 00",
        hsf,
        // Stereo, 24 kbit/s in the three-bit form, no content type, index 3 + 1.
        "10 1 100 0 0 11 01 0",
        "1 0",
        // Two substreams, the second size extended by zero.
        "10 0 0000000101 1 0000000110 00 0",
    ]));
    assert!(toc.presentations().is_empty());
    let p = &toc.presentation_infos()[0];
    assert_eq!(p.presentation_config(), Some(2));
    assert_eq!(p.presentation_id(), Some(6));
    assert_eq!(p.hsf_ext_substream_index(), Some(1));
    assert!(p.b_pre_virtualized());
    let [main, associated] = p.substreams() else {
        panic!("two substreams");
    };
    assert_eq!(main.channel_mode(), ChannelMode::FiveOne);
    assert_eq!(main.bitrate_indicator(), Some(0b100));
    assert_eq!(main.bitrate_indicator_bits(), Some(5));
    let tag = main.content_type().and_then(Ac4ContentType::language_tag);
    assert_eq!(tag.expect("a language").bytes(), Some(&b"en"[..]));
    assert_eq!(associated.bitrate_indicator(), Some(0b100));
    assert_eq!(associated.bitrate_indicator_bits(), Some(3));
    assert_eq!(associated.substream_index(), 4);
    assert_eq!(toc.substream_sizes(), [5, 6]);
    assert_eq!(toc.substream_size_extended(), [false, true]);
}

#[test]
fn a_version_1_toc_nests_a_presentation_with_its_groups_in_place() {
    // ac4_presentation_v1_info() of 32 bits: single group, no version and no
    // md_compat, group with sus_ver 1.
    let nested = text(&["1 0", EMDF, "0", "0 0 1 1 1 10 0 0 0", "0 0 0 0 00"]);
    let nested_bits = nested.chars().filter(|c| !c.is_whitespace()).count();
    let padding = "1".repeat(nested_bits.next_multiple_of(8) - nested_bits);
    let bytes = nested_bits.div_ceil(8) + 1;
    let toc = parse_both_ways(&text(&[
        V1,
        "0 111 00 0 10 000 0",
        EMDF,
        "0",
        &alloc::format!("{bytes:05b} 0"),
        &nested,
        &padding,
        "11000011",
        "0 0",
        TABLE,
    ]));
    let ext = toc.presentation_infos()[0].config_ext_info().expect("ext");
    let p = ext.presentation().expect("the nested presentation");
    assert_eq!(p.md_compat(), None);
    assert_eq!(p.substream_groups().len(), 1);
    let Ac4SubstreamKind::Channel(chan) = &p.substream_groups()[0].substreams()[0] else {
        panic!("a channel-coded group");
    };
    assert_eq!(chan.sus_ver(), Some(true));
    assert_eq!(chan.channel_mode(), ChannelMode::Stereo);
    assert_eq!(ext.reserved(), [0b1100_0011]);
    assert_eq!(ext.padding().count_ones() as usize, padding.len());

    // The same bytes in a version 0 TOC are reserved.
    let old = parse_both_ways(&text(&[
        V0,
        "0 111 00 0 10 000 0",
        EMDF,
        "0 00001 0 11000011 0 0",
        TABLE,
    ]));
    let ext = old.presentation_infos()[0].config_ext_info().expect("ext");
    assert!(ext.presentation().is_none());
    assert_eq!(ext.reserved(), [0b1100_0011]);
}

#[test]
fn a_nested_presentation_that_does_not_parse_stays_reserved_bytes() {
    let toc = parse_both_ways(&text(&[
        V1,
        "0 111 00 0 10 000 0",
        EMDF,
        "0 00001 0 10000000 0 0",
        TABLE,
    ]));
    let ext = toc.presentation_infos()[0].config_ext_info().expect("ext");
    assert!(ext.presentation().is_none());
    assert_eq!(ext.reserved(), [0x80]);
}

#[test]
fn ajoc_substream_with_oamd_common_data() {
    let oamd = text(&[
        // Screen ratio 9, no distribution, 2 + 3 bytes of additional data.
        "0 01001 0 1 1 11 0",
        // Trim: warp 1, reserved 3, mode 0. Bed render info: LoRo 1 and 2, LFE
        // 17, method 1; no channel downmix. Headphone near, tracking off.
        "1 01 11 00  1 1 001 010 0 1 10001 01 0  1 001 1",
        // add_data: 2 bits, 1 byte.
        "10 11110000",
    ]);
    let toc = parse_both_ways(&text(&[
        V2,
        "1 10 000 0",
        EMDF,
        "0 000 0 0 0 0 00",
        // Group: no substreams, one, objects, no OAMD substream, A-JOC.
        "0 0 1 0 0 1",
        // LFE; 5 + 1 downmix signals, channels L, R listed in 3 bits.
        "1 0 0101 0 0 0 0 001 0000 0001 1",
        &oamd,
        // 16 + 2 upmix signals, 5.0 by code.
        "1111 010 0 0 0 1 010",
        "0 0 0",
        TABLE,
    ]));
    let Ac4SubstreamKind::Ajoc(ajoc) = &toc.substream_groups()[0].substreams()[0] else {
        panic!("an A-JOC substream");
    };
    assert_eq!(ajoc.n_fullband_dmx_signals(), 6);
    assert_eq!(
        ajoc.dmx_assignment(),
        Some(&Ac4BedObjectAssignment::Channels(vec![0, 1]))
    );
    assert_eq!(ajoc.n_fullband_upmix_signals(), 18);
    assert_eq!(
        ajoc.upmix_assignment(),
        &Ac4BedObjectAssignment::ChannelAssignCode(2)
    );
    let oamd = ajoc.oamd_common_data().expect("OAMD common data");
    assert_eq!(oamd.master_screen_size_ratio_code(), Some(9));
    let data = oamd.additional_data().expect("additional data");
    assert_eq!(data.add_data_bytes(), 5);
    assert_eq!(data.trim().expect("trim").reserved(), 3);
    let stereo = data
        .bed_render_info()
        .and_then(Ac4BedRenderInfo::stereo_downmix)
        .expect("stereo coefficients");
    assert_eq!(stereo.lfe_mixgain(), Some(17));
    let headphone = data.headphone().expect("headphone");
    assert_eq!(headphone.b_head_track_disable_all(), Some(true));
    assert_eq!(data.add_data(), [0b1111_0000]);
}

#[test]
fn trim_presence_flags_are_sent_from_the_lowest_index() {
    // 2 + 3 bytes: trim mode 2, configuration 0 with
    // trim_centre (index 4) 5 alone, configuration 1 with the listener balance
    // (index 0) alone, six defaults, one disabled; no bed, no headphone.
    let data = text(&[
        "1 0 1 1 11 0",
        "1 00 00 10",
        "0 0 00001 0101",
        "0 0 10000 1 0011",
        "1 1 1 1 1 1",
        "0 1",
        "0 0",
    ]);
    let bytes = bits(&data);
    let mut c = Cursor::new(&bytes);
    let oamd = Ac4OamdCommonData::parse(&mut c).expect("OAMD common data");
    let configs = oamd
        .additional_data()
        .and_then(Ac4OamdAdditionalData::trim)
        .expect("a trim")
        .configs();
    let custom = |centre, listener| Ac4TrimConfig::Custom {
        centre,
        surround: None,
        height: None,
        top_bottom: None,
        listener,
    };
    let balance = Ac4TrimBalance {
        towards_back: true,
        amount: 3,
    };
    assert_eq!(configs[0], custom(Some(5), None));
    assert_eq!(configs[1], custom(None, Some(balance)));
    assert_eq!(configs[7], Ac4TrimConfig::Default);
    assert_eq!(configs[8], Ac4TrimConfig::Disabled);
    let mut w = Sink::default();
    oamd.write(&mut w).expect("writable");
    assert_eq!(w.into_vec(), bytes);
}

#[test]
fn additional_data_shorter_than_its_elements_is_refused() {
    // One byte whose trim() says it has nine configurations.
    let toc = text(&[
        V2,
        "1 10 000 0",
        EMDF,
        "0 000 0 0 0 0 00",
        "0 0 1 0 0 1",
        "1 1 1",
        "1 0 1 0 1000010 0",
        "0000 1 0 0 0",
        TABLE,
        "0000000000000000",
    ]);
    assert!(Ac4Toc::parse(&bits(&toc)).is_err());
}

#[test]
fn padding_bits_keep_their_value() {
    let one = text(&[
        V2,
        "1 10 000 0",
        EMDF,
        "0 000 0 0 0 0 00",
        STEREO_GROUP,
        TABLE,
    ]);
    let used = one.chars().filter(|c| !c.is_whitespace()).count();
    let pad = used.next_multiple_of(8) - used;
    assert!(pad > 1, "the example needs padding");
    let toc = parse_both_ways(&(one + &"1".repeat(pad)));
    assert_eq!(u32::from(toc.padding()), (1 << pad) - 1);
}

/// One change to a TOC.
type Change = (&'static str, fn(&mut Ac4Toc));

macro_rules! changes {
    ($($path:ident $(. $rest:tt)* = $value:expr;)*) => {
        [$((
            stringify!($path $(. $rest)*),
            (|t: &mut Ac4Toc| t.$path $(. $rest)* = $value) as fn(&mut Ac4Toc),
        )),*]
    };
}

/// Every change of one field either gives other bytes that read back as the
/// changed value, or is refused because it contradicts the fields around it.
fn check_changes(toc: &Ac4Toc, changes: &[Change]) {
    let bytes = toc.try_to_bytes().expect("writable");
    for (what, change) in changes {
        let mut changed = toc.clone();
        change(&mut changed);
        assert_ne!(&changed, toc, "{what}: the change is one");
        if let Ok(other) = changed.try_to_bytes() {
            assert_ne!(other, bytes, "{what} does not reach the wire");
            changed.toc_bits = other.len() * 8;
            changed.padding = Ac4Toc::parse(&other).expect("reads back").padding;
            assert_eq!(
                Ac4Toc::parse(&other).expect("reads back"),
                changed,
                "{what}"
            );
        }
    }
}

#[test]
fn changing_a_field_changes_the_bytes_or_is_refused() {
    let v2 = parse_both_ways(&text(&[
        V2,
        "1 10 000 0",
        EMDF,
        "0 000 0 0 0 0 00",
        "1 0 1 1 1110 0 0 00 0",
        TABLE,
    ]));
    check_changes(
        &v2,
        &changes! {
            header.bitstream_version = 1;
            header.bitstream_version = 3;
            header.sequence_counter = 1;
            header.sequence_counter = 1024;
            header.wait_frames = Some(0);
            header.wait_frames = Some(1);
            header.br_code = Some(1);
            header.fs_index = 1;
            header.frame_rate_index = 12;
            header.frame_rate_index = 14;
            header.b_iframe_global = false;
            header.b_single_presentation = false;
            header.n_presentations = 2;
            header.payload_base = 1;
            header.payload_base = u64::MAX;
            program_id = Some(Ac4ProgramId { short_program_id: 0, program_uuid: None });
            presentations = Vec::new();
            substream_groups = Vec::new();
            n_substreams = 0;
            n_substreams = 2;
            substream_sizes = vec![0];
            substream_size_extended = vec![true];
            padding = 1;
            padding = 255;
        },
    );
    macro_rules! p {
        ($t:ident) => {
            $t.presentations[0]
        };
    }
    let presentation: &[Change] = &[
        ("single", |t| p!(t).b_single_substream_group = false),
        ("config", |t| p!(t).presentation_config = Some(0)),
        ("version", |t| p!(t).presentation_version = 0),
        ("md_compat", |t| p!(t).md_compat = Some(7)),
        ("md_compat none", |t| p!(t).md_compat = None),
        ("b_presentation_id", |t| p!(t).b_presentation_id = true),
        ("presentation_id", |t| p!(t).presentation_id = Some(0)),
        ("multiplier", |t| {
            p!(t).frame_rate_multiply.b_multiplier = true
        }),
        ("fraction", |t| {
            p!(t).frame_rate_fraction.b_frame_rate_fraction = true;
        }),
        ("factor", |t| p!(t).frame_rate_factor = 2),
        ("emdf none", |t| p!(t).emdf = None),
        ("emdf version", |t| {
            p!(t).emdf.as_mut().unwrap().emdf_version = 1
        }),
        ("key_id", |t| p!(t).emdf.as_mut().unwrap().key_id = 7),
        ("payloads", |t| {
            p!(t).emdf.as_mut().unwrap().payloads_substream_index = Some(0);
        }),
        ("reserved primary", |t| {
            p!(t).emdf.as_mut().unwrap().reserved_primary = Rng(1).inline(1);
        }),
        ("reserved secondary", |t| {
            p!(t).emdf.as_mut().unwrap().reserved_secondary = Rng(1).inline(4);
        }),
        ("reserved of two bytes", |t| {
            p!(t).emdf.as_mut().unwrap().reserved_secondary = Rng(1).inline(2);
        }),
        ("filter", |t| p!(t).b_presentation_filter = true),
        ("enable", |t| p!(t).b_enable_presentation = Some(true)),
        ("group index", |t| p!(t).sgi_group_indices = vec![1]),
        ("multi_pid", |t| p!(t).b_multi_pid = true),
        ("groups", |t| p!(t).n_substream_groups = 2),
        ("inline group", |t| {
            p!(t).substream_groups = t.substream_groups.clone();
        }),
        ("ext", |t| {
            p!(t).config_ext_info = Some(ext_info(&mut Rng(1)))
        }),
        ("virtualized", |t| p!(t).b_pre_virtualized = true),
        ("add emdf flag", |t| p!(t).b_add_emdf_substreams = true),
        ("add emdf", |t| {
            p!(t).add_emdf_info = vec![p!(t).emdf.unwrap()]
        }),
        ("alternative", |t| p!(t).b_alternative = true),
        ("pres_ndot", |t| p!(t).b_pres_ndot = true),
        ("pres index", |t| {
            p!(t).presentation_substream_index = Some(3)
        }),
        ("pres index none", |t| {
            p!(t).presentation_substream_index = None
        }),
    ];
    check_changes(&v2, presentation);
    macro_rules! g {
        ($t:ident) => {
            $t.substream_groups[0]
        };
    }
    macro_rules! chan {
        ($t:ident) => {
            match &mut g!($t).substreams[0] {
                Ac4SubstreamKind::Channel(chan) => chan,
                _ => unreachable!("the group is channel-coded"),
            }
        };
    }
    let group: &[Change] = &[
        ("present", |t| g!(t).b_substreams_present = false),
        ("hsf", |t| g!(t).b_hsf_ext = true),
        ("hsf index", |t| g!(t).hsf_ext_substream_indices = vec![0]),
        ("n_lf", |t| g!(t).n_lf_substreams = 2),
        ("no substreams", |t| g!(t).substreams = Vec::new()),
        ("oamd", |t| {
            g!(t).oamd_substream = Some(Ac4OamdSubstreamInfo {
                b_oamd_ndot: false,
                substream_index: Some(0),
            });
        }),
        ("content type", |t| {
            g!(t).content_type = Some(Ac4ContentType {
                content_classifier: 0,
                language_tag: None,
            });
        }),
        ("sus_ver", |t| chan!(t).sus_ver = Some(true)),
        ("channel_mode", |t| {
            chan!(t).channel_mode = ChannelMode::Stereo
        }),
        ("code", |t| chan!(t).channel_mode_code = 0b10),
        ("back", |t| chan!(t).b_4_back_channels_present = Some(true)),
        ("centre", |t| chan!(t).b_centre_present = Some(true)),
        ("top", |t| chan!(t).top_channels_present = Some(1)),
        ("sf", |t| chan!(t).sf_multiplier = Some(1)),
        ("rate", |t| chan!(t).bitrate_indicator = Some(4)),
        ("rate bits", |t| chan!(t).bitrate_indicator_bits = Some(5)),
        ("add_ch_base", |t| chan!(t).add_ch_base = Some(true)),
        ("ndot", |t| chan!(t).b_audio_ndot = vec![true]),
        ("ndot count", |t| chan!(t).b_audio_ndot = vec![false, false]),
        ("index", |t| chan!(t).substream_index = Some(3)),
        ("no index", |t| chan!(t).substream_index = None),
    ];
    check_changes(&v2, group);

    let v0 = parse_both_ways(&text(&[
        V0,
        "0 101 0 001 0",
        EMDF,
        "0 10 0 0 0 00 0 0",
        TABLE,
    ]));
    macro_rules! i {
        ($t:ident) => {
            $t.presentation_infos[0]
        };
    }
    let info: &[Change] = &[
        ("config", |t| i!(t).presentation_config = None),
        ("config 0", |t| i!(t).presentation_config = Some(0)),
        ("config 6", |t| i!(t).presentation_config = Some(6)),
        ("version", |t| i!(t).presentation_version = 1),
        ("md_compat", |t| i!(t).md_compat = Some(2)),
        ("id", |t| i!(t).presentation_id = Some(4)),
        ("multiply", |t| {
            i!(t).frame_rate_multiply.b_multiplier = true
        }),
        ("emdf", |t| i!(t).emdf = None),
        ("hsf", |t| i!(t).b_hsf_ext = true),
        ("hsf index", |t| i!(t).hsf_ext_substream_index = Some(0)),
        ("substreams", |t| i!(t).substreams = Vec::new()),
        ("ext", |t| {
            i!(t).config_ext_info = Some(ext_info(&mut Rng(1)))
        }),
        ("virtualized", |t| i!(t).b_pre_virtualized = true),
        ("add emdf", |t| i!(t).b_add_emdf_substreams = true),
        ("mode", |t| i!(t).substreams[0].channel_mode_code = 126),
        ("sf", |t| i!(t).substreams[0].sf_multiplier = Some(0)),
        ("rate", |t| i!(t).substreams[0].bitrate_indicator = Some(0)),
        ("base", |t| i!(t).substreams[0].add_ch_base = Some(false)),
        ("iframe", |t| i!(t).substreams[0].b_iframe = vec![true]),
        ("index", |t| i!(t).substreams[0].substream_index = 9),
    ];
    check_changes(&v0, info);
}

#[test]
fn serialize_into_a_short_buffer_is_an_error() {
    let toc = parse_both_ways(&text(&[
        V2,
        "1 10 000 0",
        EMDF,
        "0 000 0 0 0 0 00",
        STEREO_GROUP,
        TABLE,
    ]));
    let len = toc.serialized_len();
    let mut buf = vec![0; len - 1];
    assert!(matches!(
        toc.serialize_into(&mut buf),
        Err(Error::OutputBufferTooSmall(_))
    ));
    let mut buf = vec![0xFF; len + 1];
    assert_eq!(toc.serialize_into(&mut buf).expect("fits"), len);
    assert_eq!(buf[len], 0xFF, "nothing past the TOC is written");
}
