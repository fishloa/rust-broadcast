//! Read an `rtmp://` or `rtmps://` publish URL into a typed [`RtmpTarget`]:
//! host, port (1935 or 443 when absent), TLS, application and stream key.
//!
//! ```text
//! cargo run -p rtmp-runtime --features target --example parse_target
//! ```

use rtmp_runtime::target::RtmpTarget;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for url in [
        "rtmp://ingest.example/live/camera-1",
        "rtmps://ingest.example:8443/app/key%2Fwith%2Fslashes",
    ] {
        let target = RtmpTarget::parse(url).map_err(|e| format!("{url}: {e:?}"))?;
        println!(
            "{url}: host {}, port {}, tls {}, app {:?}, stream key of {} bytes",
            target.host,
            target.port,
            target.tls,
            target.app,
            target.stream_key.len()
        );
    }
    Ok(())
}
