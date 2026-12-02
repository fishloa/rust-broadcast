//! 3GPP timed text (`tx3g` and its modifier boxes), DIMS (`dims`/`dimC`/
//! `diST`) and the 3GPP2 speech entries on real files: ffmpeg `mov_text`,
//! GPAC TTXT and DIMS NHML imports, and GPAC EVRC, SMV and QCP imports. Each
//! decoded value is the one the quoted independent dump reports, and every
//! entry and sample writes back byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::dims::{ContainsRedundant, DimsStreamType, SceneConfigForm};
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::reader::{Mode, Reader, ReaderConfig, Source, Step};
use isobmff::threegpp2::{DecSpecificInfo, SpeechCodec, SpeechSampleEntry};
use isobmff::timed_text::{
    Justification, ScrollDirection, TextModifier, TextSample, TextSampleEntry, WrapFlag,
};
use test_fixtures as fixtures;

use crate::mp4ra_fixtures::one;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

/// Every sample's bytes, in decode order, through the streaming reader.
fn samples(path: &str) -> Vec<Vec<u8>> {
    let bytes = fixtures::read(path);
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_source(Source::Seekable)
        .with_mode(Mode::Strict);
    let mut reader = Reader::new(config);
    let mut out = Vec::new();
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &bytes[start..start + len])
                    .expect("supply");
            }
            Step::Sample(sample) => {
                let start = usize::try_from(sample.offset).expect("offset");
                let len = usize::try_from(sample.size).expect("size");
                out.push(bytes[start..start + len].to_vec());
            }
            Step::Done => break,
            _ => {}
        }
    }
    out
}

fn text_entry(path: &str) -> Box<TextSampleEntry> {
    let raw = one(path, b"tx3g");
    let SampleEntryVariant::TimedText(entry) = sample_entry_variant(&raw).expect("tx3g") else {
        panic!("tx3g parsed as another entry");
    };
    assert_eq!(bytes_of(entry.as_ref()), raw);
    entry
}

fn text_samples(path: &str) -> Vec<TextSample> {
    samples(path)
        .into_iter()
        .map(|bytes| {
            let sample = TextSample::parse(&bytes).expect("text sample");
            assert_eq!(bytes_of(&sample), bytes);
            sample
        })
        .collect()
}

#[test]
fn ffmpeg_mov_text_entry_and_styl_samples() {
    // MP4Box -diso fixtures/mp4/timed-text/ffmpeg-tx3g-styl.mp4:
    //   <Tx3gSampleEntryBox Size="84" ... displayFlags="0"
    //    horizontal-justification="1" vertical-justification="-1" backgroundColor="0 0 0 ff">
    //   <BoxRecord top="0" left="0" bottom="0" right="0"/>
    //   <FontRecord ID="1" name="Arial"/>
    //   <BitRateBox Size="20" ... BufferSizeDB="0" avgBitRate="300" maxBitRate="300">
    //   <StyleRecord startChar="0" endChar="0" fontID="1" styles="Normal" fontSize="16" textColor="ff ff ff ff"/>
    let path = "mp4/timed-text/ffmpeg-tx3g-styl.mp4";
    let entry = text_entry(path);
    assert_eq!(entry.display_flags(), 0);
    assert_eq!(entry.horizontal_justification(), Justification::Centre);
    assert_eq!(entry.vertical_justification(), Justification::End);
    assert_eq!(entry.background_color_rgba(), [0, 0, 0, 0xFF]);
    assert_eq!(entry.default_text_box().bottom(), 0);
    let style = entry.default_style();
    assert_eq!(
        (style.font_id(), style.font_size(), style.text_color_rgba()),
        (1, 16, [0xFF; 4])
    );
    let fonts = entry.font_table().expect("ftab").entries();
    assert_eq!(fonts.len(), 1);
    assert_eq!((fonts[0].font_id(), fonts[0].font()), (1, &b"Arial"[..]));
    assert!(entry.children().iter().any(
        |c| matches!(c, isobmff::timed_text::TextEntryChild::BitRate(b) if b.avg_bitrate() == 300)
    ));

    // MP4Box -ttxt 1 (TTXT export) of the same file:
    //   <TextSample sampleTime="00:00:00.000" ...>Plain bold and italic
    //     <Style fromChar="6" toChar="10" styles="Bold " fontID="1" fontSize="16" .../>
    //     <Style fromChar="15" toChar="21" styles="Italic " .../>
    //   <TextSample sampleTime="00:00:01.500" ...>Red under
    //     <Style fromChar="4" toChar="9" styles="Underlined " .../>
    let samples = text_samples(path);
    assert_eq!(samples.len(), 4);
    assert_eq!(samples[0].text(), b"Plain bold and italic");
    let TextModifier::Style(styl) = &samples[0].modifiers()[0] else {
        panic!("styl expected");
    };
    let runs: Vec<_> = styl
        .styles()
        .iter()
        .map(|s| (s.start_char(), s.end_char(), s.is_bold(), s.is_italic()))
        .collect();
    assert_eq!(runs, vec![(6, 10, true, false), (15, 21, false, true)]);
    assert!(samples[1].text().is_empty() && samples[1].modifiers().is_empty());
    let TextModifier::Style(styl) = &samples[2].modifiers()[0] else {
        panic!("styl expected");
    };
    let run = styl.styles()[0];
    assert_eq!((run.start_char(), run.end_char()), (4, 9));
    assert!(run.is_underlined() && !run.is_bold());
}

#[test]
fn gpac_ttxt_import_carries_every_modifier_it_writes() {
    // MP4Box -diso fixtures/mp4/timed-text/gpac-tx3g-modifiers.mp4:
    //   <Tx3gSampleEntryBox Size="83" ... displayFlags="40860" horizontal-justification="1"
    //    vertical-justification="-1" backgroundColor="0 0 0 80">
    //   <BoxRecord top="0" left="0" bottom="60" right="320"/>
    //   <FontRecord ID="1" name="Serif"/> <FontRecord ID="2" name="Sans-serif,Arial"/>
    //   <StyleRecord startChar="0" endChar="0" fontID="1" styles="Normal" fontSize="18" .../>
    let path = "mp4/timed-text/gpac-tx3g-modifiers.mp4";
    let entry = text_entry(path);
    assert_eq!(entry.display_flags(), 0x0004_0860);
    assert!(entry.scroll_in() && entry.scroll_out());
    assert_eq!(entry.scroll_direction(), ScrollDirection::Up);
    assert!(entry.continuous_karaoke() && entry.fill_text_region());
    assert!(!entry.write_vertically());
    assert_eq!(entry.background_color_rgba(), [0, 0, 0, 0x80]);
    let text_box = entry.default_text_box();
    assert_eq!(
        (
            text_box.top(),
            text_box.left(),
            text_box.bottom(),
            text_box.right()
        ),
        (0, 0, 60, 320)
    );
    let fonts: Vec<_> = entry
        .font_table()
        .expect("ftab")
        .entries()
        .iter()
        .map(|f| (f.font_id(), f.font().to_vec()))
        .collect();
    assert_eq!(
        fonts,
        vec![(1, b"Serif".to_vec()), (2, b"Sans-serif,Arial".to_vec())]
    );
    assert_eq!(entry.default_style().font_size(), 18);

    // MP4Box -ttxt 1 of the same file:
    //   <TextSample ... scrollDelay="0" wrap="Automatic">Hello karaoke world
    //     <TextBox top="2" left="4" bottom="58" right="316"/>
    //     <Style fromChar="0" toChar="5" styles="Bold Italic " fontID="2" fontSize="20" color="ff 0 0 ff"/>
    //     <Highlight fromChar="6" toChar="13" />
    //     <Blinking fromChar="14" toChar="19" />
    //     <HyperLink fromChar="14" toChar="19" URL="http://example.com/" URLToolTip="example"/>
    //   <TextSample sampleTime="00:00:01.000" ...>Sing along<Karaoke startTime="0.1">
    //     <KaraokeRange fromChar="0" toChar="4" endTime="0.4"/>
    //     <KaraokeRange fromChar="5" toChar="10" endTime="0.9"/>
    //   (timescale 1000, so 100, 400 and 900)
    // stsz: sample_count = 2 (mp4dump); the closing empty sample is a
    // duration, not a sample.
    let samples = text_samples(path);
    assert_eq!(samples.len(), 2);
    let first = &samples[0];
    assert_eq!(first.text(), b"Hello karaoke world");
    let names: Vec<_> = first.modifiers().iter().map(TextModifier::name).collect();
    assert_eq!(
        names,
        vec!["styl", "dlay", "tbox", "twrp", "hlit", "blnk", "href"]
    );
    for modifier in first.modifiers() {
        match modifier {
            TextModifier::Style(b) => {
                let s = b.styles()[0];
                assert_eq!((s.start_char(), s.end_char(), s.font_id()), (0, 5, 2));
                assert!(s.is_bold() && s.is_italic());
                assert_eq!(
                    (s.font_size(), s.text_color_rgba()),
                    (20, [0xFF, 0, 0, 0xFF])
                );
            }
            TextModifier::ScrollDelay(b) => assert_eq!(b.scroll_delay(), 0),
            TextModifier::TextBox(b) => {
                let r = b.text_box();
                assert_eq!((r.top(), r.left(), r.bottom(), r.right()), (2, 4, 58, 316));
            }
            TextModifier::Wrap(b) => assert_eq!(b.wrap_flag(), WrapFlag::Automatic),
            TextModifier::Highlight(b) => {
                assert_eq!((b.start_char_offset(), b.end_char_offset()), (6, 13));
            }
            TextModifier::Blink(b) => {
                assert_eq!((b.start_char_offset(), b.end_char_offset()), (14, 19));
            }
            TextModifier::HyperText(b) => {
                assert_eq!((b.start_char_offset(), b.end_char_offset()), (14, 19));
                assert_eq!(b.url(), b"http://example.com/");
                assert_eq!(b.alt_string(), b"example");
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let TextModifier::Karaoke(krok) = &samples[1].modifiers()[0] else {
        panic!("krok expected");
    };
    assert_eq!(krok.highlight_start_time(), 100);
    let events: Vec<_> = krok
        .entries()
        .iter()
        .map(|e| {
            (
                e.highlight_end_time(),
                e.start_char_offset(),
                e.end_char_offset(),
            )
        })
        .collect();
    assert_eq!(events, vec![(400, 0, 4), (900, 5, 10)]);
}

#[test]
fn the_older_mov_text_fixture_still_writes_back() {
    let path = "mp4/mpeg4/sub-movtext.mp4";
    let entry = text_entry(path);
    assert!(entry.font_table().is_some());
    assert!(!text_samples(path).is_empty());
}

#[test]
fn gpac_dims_entry_without_dimc_version_and_flags() {
    // MP4Box -diso fixtures/mp4/dims/gpac-dims.mp4:
    //   <DIMSSampleEntryBox Size="85" Type="dims" ... dataReferenceIndex="1">
    //   <DIMSSceneConfigBox Size="18" Type="dimC" ... profile="10" level="20" pathComponents="3"
    //    useFullRequestHosts="1" streamType="1" containsRedundant="1" textEncoding="UTF-8" contentEncoding="" >
    //   <DIMSScriptTypesBox Size="31" Type="diST" ... types="application/ecmascript">
    //   <BitRateBox Size="20" ... BufferSizeDB="13" avgBitRate="208" maxBitRate="208">
    let raw = one("mp4/dims/gpac-dims.mp4", b"dims");
    let SampleEntryVariant::Dims(entry) = sample_entry_variant(&raw).expect("dims") else {
        panic!("dims parsed as another entry");
    };
    assert_eq!(bytes_of(entry.as_ref()), raw);
    assert_eq!(entry.data_reference_index(), 1);
    let config = entry.config().expect("dimC");
    assert_eq!(config.form(), SceneConfigForm::NoVersionFlags);
    assert_eq!((config.profile(), config.level()), (10, 20));
    assert_eq!(config.path_components(), 3);
    assert!(config.use_full_request_host());
    assert_eq!(config.stream_type(), DimsStreamType::Primary);
    assert_eq!(config.contains_redundant(), ContainsRedundant::Main);
    assert_eq!(config.text_encoding(), b"UTF-8");
    assert!(config.content_coding().is_empty());
    assert_eq!(
        entry.scripts().expect("diST").content_script_types(),
        b"application/ecmascript"
    );
    let btrt = entry.bit_rate().expect("btrt");
    assert_eq!(
        (
            btrt.buffer_size_db(),
            btrt.max_bitrate(),
            btrt.avg_bitrate()
        ),
        (13, 208, 208)
    );
}

fn speech(path: &str, code: &[u8; 4]) -> Box<SpeechSampleEntry> {
    let raw = one(path, code);
    let SampleEntryVariant::ThreeGpp2Speech(entry) = sample_entry_variant(&raw).expect("entry")
    else {
        panic!("{code:?} parsed as another entry");
    };
    assert_eq!(bytes_of(entry.as_ref()), raw);
    entry
}

#[test]
fn gpac_3gpp2_speech_entries() {
    // MP4Box -diso fixtures/mp4/3gpp2/gpac-{evrc,smv,qcelp}.mp4:
    //   <EVRCSampleDescriptionBox Size="50" Type="sevc" ... DataReferenceIndex="1"
    //    SampleRate="8000" Channels="1" BitsPerSample="16">
    //   <EVRCConfigurationBox Size="14" Type="devc" ... Vendor="GPAC" Version="0" FramesPerSample="1" >
    //   (the same for SMVSampleDescriptionBox ssmv / dsmv and QCELPSampleDescriptionBox sqcp / dqcp)
    for (path, code, codec) in [
        ("mp4/3gpp2/gpac-evrc.mp4", b"sevc", SpeechCodec::Evrc),
        ("mp4/3gpp2/gpac-smv.mp4", b"ssmv", SpeechCodec::Smv),
        ("mp4/3gpp2/gpac-qcelp.mp4", b"sqcp", SpeechCodec::Qcelp13k),
    ] {
        let entry = speech(path, code);
        assert_eq!(entry.codec(), codec);
        assert_eq!(entry.data_reference_index(), 1);
        assert_eq!(entry.time_scale(), 8000);
        assert_eq!(
            entry.channelcount(),
            1,
            "GPAC writes 1 where the table prints 2"
        );
        assert_eq!(entry.samplesize(), 16);
        assert_eq!(entry.reserved_after_time_scale(), 0);
        let specific = entry.specific_box().expect("decoder box");
        assert_eq!(specific.codec(), codec);
        let DecSpecificInfo::Speech(info) = *specific.info() else {
            panic!("common structure expected");
        };
        assert_eq!(info.vendor(), *b"GPAC");
        assert_eq!((info.decoder_version(), info.frames_per_sample()), (0, 1));
        let raw = one(path, code);
        let decoder = &raw[raw.len() - 14..];
        assert_eq!(&decoder[4..8], &codec.decoder_fourcc());
        assert_eq!(
            bytes_of(&isobmff::threegpp2::SpeechSpecificBox::parse(decoder).expect("box")),
            decoder
        );
    }
}

/// One box of a family, as its 32-bit form: `size`, four-CC, payload.
fn compact_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(payload.len() + 8)
        .expect("small box")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

/// The same box in the `size = 1` + `largesize` form.
fn largesize_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = 1u32.to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(
        &u64::try_from(payload.len() + 16)
            .expect("small")
            .to_be_bytes(),
    );
    out.extend_from_slice(payload);
    out
}

/// The same box in the `size = 0` (to the end) form.
fn to_end_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = 0u32.to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

/// Every typed box, read with any of the three header forms, is written back
/// with the header it was read with, byte for byte: the form is carried once,
/// by `Framed`, not by each box type.
#[test]
fn every_header_form_round_trips_for_typed_boxes_of_six_families() {
    use isobmff::framed::{Framed, HeaderForm};

    fn check<T>(fourcc: &[u8; 4], payload: &[u8])
    where
        T: for<'a> Parse<'a, Error = isobmff::error::Error>
            + Serialize<Error = isobmff::error::Error>
            + core::fmt::Debug,
    {
        for (form, bytes) in [
            (HeaderForm::Compact, compact_box(fourcc, payload)),
            (HeaderForm::Largesize, largesize_box(fourcc, payload)),
            (HeaderForm::ToEnd, to_end_box(fourcc, payload)),
        ] {
            let name = String::from_utf8_lossy(fourcc).into_owned();
            let parsed = Framed::<T>::parse(&bytes)
                .unwrap_or_else(|err| panic!("{name} {form}: parse: {err}"));
            assert_eq!(parsed.form(), form, "{name}: the form read");
            assert_eq!(bytes_of(&parsed), bytes, "{name} {form}: written bytes");
        }
    }

    check::<isobmff::timed_text::TextStyleBox>(b"styl", &[0, 0]);
    check::<isobmff::timed_text::FontTableBox>(b"ftab", &[0, 0]);
    check::<isobmff::timed_text::TextHilightColorBox>(b"hclr", &[1, 2, 3, 4]);
    check::<isobmff::timed_text::TextboxBox>(b"tbox", &[0; 8]);
    check::<isobmff::dims::DimsScriptTypesBox>(b"diST", b"text/plain\0");
    check::<isobmff::ffv1::Ffv1ConfigurationBox>(b"glbl", &[0; 12]);
    check::<isobmff::sample_entries::BitRateBox>(b"btrt", &[0; 12]);
    check::<isobmff::timing::SegmentIndexBox>(
        b"sidx",
        &[
            0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
    check::<isobmff::timing::TimeToSampleBox>(b"stts", &[0; 8]);
    check::<isobmff::timing::CompositionOffsetBox>(b"ctts", &[0; 8]);
    check::<isobmff::init_segment::SyncSampleBox>(b"stss", &[0; 8]);
    check::<isobmff::init_segment::ChunkOffsetBox>(b"stco", &[0; 8]);
}
