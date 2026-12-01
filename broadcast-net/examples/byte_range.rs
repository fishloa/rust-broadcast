//! Answering a `Range` request and reading a `Content-Range` reply.

use broadcast_net::content_range::ContentRange;
use broadcast_net::range_request::select;

fn main() {
    let representation: Vec<u8> = (0..=255u8).collect();
    let length = u64::try_from(representation.len()).expect("a length fits u64");

    for range in [
        Some("bytes=0-15"),
        Some("bytes=-16"),
        Some("bytes=250-"),
        Some("bytes=1000-"),
        Some("bytes=0-1,4-5"),
        None,
    ] {
        let selection = select(range, None, length);
        let served = selection.bytes(&representation).map_or(0, <[u8]>::len);
        println!("{range:?}: status {:?}, {served} bytes", selection.status());
    }

    for reply in [
        "bytes 0-15/256",
        "bytes 16-31/*",
        "bytes 5-2/256",
        "items 0-1/2",
    ] {
        println!("{reply:?}: {:?}", ContentRange::parse(reply));
    }
}
