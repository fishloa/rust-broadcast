#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use rtmp_runtime::flv::{
    AudioTagHeader, FlvHeader, FlvTag, OnMetadata, VideoTagHeader, publish_open,
    strip_set_data_frame, tags,
};

/// The bytes after `body` as a slice, ended at the first zero byte so one
/// input states both the body and the coded data that follows it.
fn payload_of(body: &[u8]) -> &[u8] {
    match body.iter().position(|byte| *byte == 0) {
        Some(end) => &body[..end],
        None => body,
    }
}

// The FLV header/tag codec (Adobe FLV v10.1 Annex E §E.2, §E.4.1) must never
// panic on arbitrary bytes: the header parse, the strict tag walk it admits,
// and a re-parse of every complete tag.
fuzz_target!(|data: &[u8]| {
    let Ok(header) = FlvHeader::parse(data) else {
        return;
    };
    let _ = header.try_to_bytes();
    // The tag-body syntax (issue #4237): every header parse/serialize pair and
    // the onMetaData body must survive arbitrary bytes.
    if let Ok(video) = VideoTagHeader::parse(payload_of(data)) {
        let _ = video.to_bytes();
    }
    if let Ok(audio) = AudioTagHeader::parse(payload_of(data)) {
        let _ = audio.to_bytes();
    }
    if let Some(metadata) = OnMetadata::parse(payload_of(data), test_harness::amf0_limits()) {
        let _ = metadata.try_to_bytes();
    }
    let _ = strip_set_data_frame(payload_of(data));
    let _ = publish_open(&[]);
    for tag in tags(data, &header) {
        if let Ok(tag) = tag {
            let len = tag.serialized_len().min(data.len());
            if let Some(again) = data.get(..len) {
                let _ = FlvTag::parse(again);
            }
        }
    }
});
