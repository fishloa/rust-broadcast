#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use rtp_packet::payload::st2110_20::fmtp::VideoFmtp;
use rtp_packet::payload::st2110_20::{self, Depth, Sampling, Scan, VideoFormat, VideoPayload};
use rtp_packet::payload::st2110_30::{self, AudioFmtp, PcmEncoding, PcmFormat};

fuzz_target!(|data: &[u8]| {
    // SMPTE ST 2110-20 §6.1.4 payload header: byte-exact round trip.
    if let Ok(payload) = VideoPayload::parse(data) {
        assert_eq!(payload.try_to_bytes().unwrap(), data, "st2110-20 payload round trip");
    }

    // §7 fmtp and ST 2110-30 §6.2.2 channel-order: render then parse is identity.
    if let Ok(text) = core::str::from_utf8(data) {
        if let Ok(fmtp) = VideoFmtp::parse(text) {
            assert_eq!(VideoFmtp::parse(&fmtp.to_param_string()).unwrap(), fmtp);
            let _ = fmtp.format();
        }
        if let Ok(fmtp) = AudioFmtp::parse(text) {
            assert_eq!(AudioFmtp::parse(&fmtp.to_param_string()).unwrap(), fmtp);
        }
    }

    // L24 sample framing (RFC 3190 §4): decode then encode is identity.
    let pcm = PcmFormat::new(PcmEncoding::L24, st2110_30::BASE_SAMPLE_RATE, 2).unwrap();
    if let Ok(samples) = st2110_30::decode_samples(&pcm, data) {
        let mut out = Vec::new();
        st2110_30::encode_samples(&pcm, &samples, &mut out).unwrap();
        assert_eq!(out, data);
    }

    // Readers over arbitrary packets never panic.
    let packets: Vec<Vec<u8>> = data.chunks(64).map(<[u8]>::to_vec).collect();
    let video = VideoFormat::new(Sampling::YCbCr422, Depth::Bits10, 16, 4, Scan::Interlaced).unwrap();
    let _ = st2110_20::depacketise(&video, &packets);
    let _ = st2110_30::depacketise(&pcm, &packets);
});
