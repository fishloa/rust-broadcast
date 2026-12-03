//! CEA-608/CEA-708 -> WebVTT/SRT, feature `cc-data`.
//!
//! Thin wrappers over this crate's [`Cea608CueExtractor`] /
//! [`Cea708CueExtractor`] (issue #568): those own the correct
//! roll-up/pop-on/paint-on cue-boundary detection (a diff-on-displayed-text
//! state machine -- see [`crate::cue`] module docs for the full design and
//! the documented losses). What this module adds is a raw `cc_data()`
//! byte-string entry point (parsed via `cc_data::CcData::parse`) and direct
//! `into_webvtt`/`into_srt` string output, so a caller feeding carriage bytes
//! never has to depend on `cc_data` types itself.

use crate::cue::{Cea608CueExtractor, Cea708CueExtractor};
use crate::error::Error;
use cc_data::decode::Cea608Channel;

/// Converts a single CEA-608 data channel's `cc_data()` byte stream to
/// WebVTT/SRT.
pub struct Cea608ToWebVtt {
    extractor: Cea608CueExtractor,
}

impl Cea608ToWebVtt {
    /// A new converter tracking the given CEA-608 data channel (e.g. `Cc1`).
    #[must_use]
    pub fn new(channel: Cea608Channel) -> Self {
        Cea608ToWebVtt {
            extractor: Cea608CueExtractor::new(channel),
        }
    }

    /// Feed one access unit's raw `cc_data()` bytes (ETSI TS 101 154 Table
    /// B.9 wire framing), tagged with that access unit's raw 33-bit PTS.
    ///
    /// Feed in **presentation (PTS) order**. `cc_data()` is carried with its
    /// picture in *decode* order, so a stream with B-frames hands the frames
    /// over with non-monotonic PTS; sort them by PTS first (a stable sort keeps
    /// same-PTS frames in carriage order), otherwise cues overlap or run
    /// backwards (observed on shaka-player's `captions-test.ts`).
    ///
    /// # Errors
    ///
    /// [`Error::CcData`] if `cc_data_bytes` is not a valid `cc_data()`
    /// structure.
    pub fn push_cc_data(&mut self, pts_90k: u64, cc_data_bytes: &[u8]) -> Result<(), Error> {
        use broadcast_core::Parse;
        let cc = cc_data::CcData::parse(cc_data_bytes)?;
        self.extractor.push_frame(pts_90k, cc.processed_triplets());
        Ok(())
    }

    converter_tail!();
}

/// Converts a single CEA-708 (DTVCC) service's `cc_data()` byte stream to
/// WebVTT/SRT.
pub struct Cea708ToWebVtt {
    extractor: Cea708CueExtractor,
}

impl Cea708ToWebVtt {
    /// A new converter tracking the given CEA-708 service number (`1`-`6`;
    /// service 1 is the primary caption service).
    #[must_use]
    pub fn new(service_number: usize) -> Self {
        Cea708ToWebVtt {
            extractor: Cea708CueExtractor::new(service_number),
        }
    }

    /// Feed one access unit's raw `cc_data()` bytes, tagged with that access
    /// unit's raw 33-bit PTS.
    ///
    /// # Errors
    ///
    /// [`Error::CcData`] if `cc_data_bytes` is not a valid `cc_data()`
    /// structure.
    pub fn push_cc_data(&mut self, pts_90k: u64, cc_data_bytes: &[u8]) -> Result<(), Error> {
        use broadcast_core::Parse;
        let cc = cc_data::CcData::parse(cc_data_bytes)?;
        self.extractor.push_frame(pts_90k, cc.processed_triplets());
        Ok(())
    }

    converter_tail!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Serialize;
    use cc_data::{CcData, CcTriplet, CcType};

    fn cc_data_bytes(triplets: &[CcTriplet]) -> alloc::vec::Vec<u8> {
        let cc = CcData {
            process_em_data_flag: true,
            process_cc_data_flag: true,
            additional_data_flag: false,
            reserved_byte1: 0xFF,
            triplets: triplets.to_vec(),
        };
        let mut buf = alloc::vec![0u8; cc.serialized_len()];
        cc.serialize_into(&mut buf).unwrap();
        buf
    }

    fn t608(b1: u8, b2: u8) -> CcTriplet {
        CcTriplet {
            cc_valid: true,
            cc_type: CcType::Ntsc608Field1,
            cc_data_1: b1,
            cc_data_2: b2,
        }
    }

    #[test]
    fn pop_on_via_raw_cc_data_bytes() {
        let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
        conv.push_cc_data(0, &cc_data_bytes(&[t608(0x14, 0x20)]))
            .unwrap(); // RCL
        conv.push_cc_data(1, &cc_data_bytes(&[t608(0x14, 0x70)]))
            .unwrap(); // PAC row 15
        conv.push_cc_data(2, &cc_data_bytes(&[t608(b'H', b'I')]))
            .unwrap();
        conv.push_cc_data(3, &cc_data_bytes(&[t608(0x14, 0x2F)]))
            .unwrap(); // EOC
        conv.push_cc_data(4, &cc_data_bytes(&[t608(0x14, 0x2C)]))
            .unwrap(); // EDM
        let out = conv.into_webvtt();
        assert!(out.text.starts_with("WEBVTT\n\n"));
        assert!(out.text.contains("HI"));
        assert_eq!(
            out.report
                .get(crate::Feature::Placement)
                .map(|i| i.occurrences),
            Some(1),
            "the row and column the cue sat at are not written"
        );
        assert_eq!(out.report.items.len(), 1, "{:?}", out.report);
    }

    #[test]
    fn into_srt_matches_webvtt_text() {
        let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
        conv.push_cc_data(0, &cc_data_bytes(&[t608(0x14, 0x20)]))
            .unwrap();
        conv.push_cc_data(1, &cc_data_bytes(&[t608(0x14, 0x70)]))
            .unwrap();
        conv.push_cc_data(2, &cc_data_bytes(&[t608(b'O', b'K')]))
            .unwrap();
        conv.push_cc_data(3, &cc_data_bytes(&[t608(0x14, 0x2F)]))
            .unwrap();
        conv.finalize(10);
        let srt = conv.into_srt().text;
        assert!(srt.starts_with("1\n"));
        assert!(srt.contains("OK"));
        assert!(
            srt.contains(","),
            "SRT timestamps must use a comma separator"
        );
    }

    #[test]
    fn invalid_cc_data_bytes_error() {
        let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
        // cc_count with more bytes claimed than provided.
        let err = conv.push_cc_data(0, &[0xFF]);
        assert!(matches!(&err, Err(crate::error::Error::CcData(_))));
    }

    #[test]
    fn cea708_service_selection() {
        let mut conv = Cea708ToWebVtt::new(1);
        assert_eq!(conv.cues().len(), 0);
        conv.finalize(0);
        assert_eq!(conv.into_cues().len(), 0);
    }

    fn t708(packet: &[u8]) -> alloc::vec::Vec<CcTriplet> {
        packet
            .chunks_exact(2)
            .enumerate()
            .map(|(i, pair)| CcTriplet {
                cc_valid: true,
                cc_type: if i == 0 {
                    CcType::Dtvcc708Start
                } else {
                    CcType::Dtvcc708Data
                },
                cc_data_1: pair[0],
                cc_data_2: pair[1],
            })
            .collect()
    }

    #[test]
    fn cea708_paints_the_window_and_closes_the_cue() {
        let mut conv = Cea708ToWebVtt::new(1);
        // One service-1 CCP: DefineWindow 0 visible (3 rows x 16), write "HI",
        // then a zero pad byte so the packet is a whole number of triplets.
        let paint: [u8; 12] = [
            0x06, 0x29, 0x98, 0x20, 0x00, 0x00, 0x02, 0x0F, 0x00, b'H', b'I', 0x00,
        ];
        conv.push_cc_data(0, &cc_data_bytes(&t708(&paint))).unwrap();
        // One service-1 CCP: ClearWindows on window 0.
        let clear: [u8; 6] = [0x03, 0x22, 0x88, 0x01, 0x00, 0x00];
        conv.push_cc_data(90_000, &cc_data_bytes(&t708(&clear)))
            .unwrap();
        let vtt = conv.into_webvtt().text;
        assert!(vtt.contains("HI"), "{vtt}");
        assert!(vtt.contains("00:00:00.000 --> 00:00:01.000"), "{vtt}");
    }

    #[test]
    fn cea708_push_cc_data_propagates_parse_errors() {
        let mut conv = Cea708ToWebVtt::new(1);
        assert!(matches!(
            conv.push_cc_data(0, &[0xFF]),
            Err(crate::error::Error::CcData(_))
        ));
    }

    #[test]
    fn cc_data_with_process_cc_data_flag_clear_is_discarded() {
        let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
        let frames: [(u8, u8); 4] = [(0x14, 0x20), (0x14, 0x70), (b'H', b'I'), (0x14, 0x2F)];
        for (i, (a, b)) in frames.into_iter().enumerate() {
            let cc = CcData {
                process_em_data_flag: true,
                process_cc_data_flag: false,
                additional_data_flag: false,
                reserved_byte1: 0xFF,
                triplets: alloc::vec![t608(a, b)],
            };
            conv.push_cc_data(i as u64, &cc.try_to_bytes().unwrap())
                .unwrap();
        }
        conv.finalize(10);
        assert!(conv.cues().is_empty(), "{:?}", conv.cues());
    }
}
