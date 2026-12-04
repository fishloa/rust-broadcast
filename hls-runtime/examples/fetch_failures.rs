//! Report failed fetches to the sans-IO [`HlsClient`] and act on its verdict.
//!
//! The first answer for `index2.m4s` is a `503`: the caller reports it with
//! [`HlsClient::on_failure`], gets [`FailureVerdict::Retry`], and asks for the
//! segment again with [`HlsClient::retry_resource`] (the delay before the retry
//! is the caller's). `index1.m4s` is gone (`404`): the caller gives up on it
//! with [`HlsClient::skip_resource_due_to`], and the skip comes out in order
//! with the samples as an [`Output::Damage`] report. The VOD playlist then ends
//! with [`Output::EndOfStream`]: the skipped segment counts as delivered for
//! that decision, and the other two segments' samples are played.

mod support;

use broadcast_net::failures::Failure;
use hls_runtime::client::{Action, FailedFetch, FailureVerdict, Output, SkipReason};
use url::Url;

const PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n\
#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXTINF:1.000000,\nindex0.m4s\n#EXTINF:1.000000,\nindex1.m4s\n\
#EXTINF:1.000000,\nindex2.m4s\n#EXT-X-ENDLIST\n";

const SERVICE_UNAVAILABLE: u16 = 503;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = support::client(Url::parse("http://origin.example/vod/index.m3u8")?);

    let mut refused_once = false;
    let (mut retries, mut damage, mut samples, mut ended) = (0, 0, 0, false);
    loop {
        let mut progressed = false;
        while let Some(action) = client.poll() {
            progressed = true;
            match action {
                Action::FetchPlaylist(_) => client.on_playlist(PLAYLIST.as_bytes())?,
                Action::FetchResource { id, url, .. } => match support::file_name(&url) {
                    "index2.m4s" if !refused_once => {
                        refused_once = true;
                        let failure = Failure::Status(SERVICE_UNAVAILABLE);
                        let verdict = client.on_failure(FailedFetch::Resource(id), failure)?;
                        println!("{url}: 503, verdict {verdict:?}");
                        if let FailureVerdict::Retry { .. } = verdict {
                            retries += 1;
                            client.retry_resource(id);
                        }
                    }
                    "index1.m4s" => {
                        println!("{url}: 404, skipped");
                        client.skip_resource_due_to(id, SkipReason::NotFound)?;
                    }
                    name => {
                        let bytes = test_fixtures::read(&format!("hls/cmaf-fmp4/{name}"));
                        client.on_resource(id, &bytes)?;
                    }
                },
                _ => {}
            }
        }
        while let Some(output) = client.next_output() {
            progressed = true;
            match output {
                Output::Samples { samples: batch, .. } => samples += batch.len(),
                Output::Damage(report) => {
                    damage += 1;
                    println!("damage: {report}");
                }
                Output::EndOfStream => ended = true,
                _ => {}
            }
        }
        if !progressed {
            break;
        }
    }
    println!("{retries} retry, {damage} damage report(s), {samples} samples, ended: {ended}");
    if retries != 1 || damage == 0 || samples == 0 || !ended {
        return Err(
            "expected one retry, one skip report, the other segments' samples and end of stream"
                .into(),
        );
    }
    Ok(())
}
