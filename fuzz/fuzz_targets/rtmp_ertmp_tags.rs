#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use rtmp_runtime::amf0::Amf0Value;
use rtmp_runtime::ertmp::{EnhancedCaps, ReconnectRequest};
use rtmp_runtime::flv::{AudioTag, ColorInfo, VideoTag};

// The E-RTMP v2 tag bodies ("Enhanced Video", "Enhanced Audio",
// "Multitrack") never panic on arbitrary bytes, and every body that parses
// serializes back to exactly the bytes it was read from. The connect
// capabilities and the reconnect request read any AMF0 values without
// panicking, and the capabilities they read write back to the same values.
fuzz_target!(|data: &[u8]| {
    if let Ok(video) = VideoTag::parse(data) {
        assert_eq!(video.try_to_bytes().expect("a parsed body serializes"), data);
        assert_eq!(video.serialized_len(), data.len());
        if let VideoTag::Enhanced(tag) = &video {
            for track in tag.tracks() {
                if let Ok(values) = track.metadata(test_harness::amf0_limits()) {
                    let _ = ColorInfo::from_values(&values);
                }
            }
        }
    }
    if let Ok(audio) = AudioTag::parse(data) {
        assert_eq!(audio.try_to_bytes().expect("a parsed body serializes"), data);
        assert_eq!(audio.serialized_len(), data.len());
    }
    if let Ok((values, _)) =
        rtmp_runtime::amf0::amf0_parse_values_with(data, test_harness::amf0_limits())
    {
        for value in &values {
            let _ = ReconnectRequest::from_info_object(value);
            if let Amf0Value::Object(pairs) | Amf0Value::EcmaArray(pairs) = value {
                let caps = EnhancedCaps::from_properties(pairs);
                assert_eq!(EnhancedCaps::from_properties(&caps.to_properties()), caps);
            }
        }
    }
});
