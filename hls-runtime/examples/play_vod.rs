//! Play an on-demand fMP4 (CMAF) Media Playlist with the sans-IO
//! [`HlsClient`], answering every fetch from committed fixture files.
//!
//! The client's first [`Action`] is the playlist GET; the caller answers it
//! with [`HlsClient::on_playlist`]. Each [`Action::FetchResource`] (the
//! Media Initialization Section, then the segments) is answered with
//! [`HlsClient::on_resource`]. [`HlsClient::next_output`] yields the tracks,
//! the init segment and ordered samples, then [`Output::EndOfStream`].

mod support;

use hls_runtime::client::{Action, HlsClient, Output};
use url::Url;

const PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n\
#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXTINF:1.000000,\nindex0.m4s\n#EXTINF:1.000000,\nindex1.m4s\n\
#EXTINF:1.000000,\nindex2.m4s\n#EXT-X-ENDLIST\n";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client: HlsClient =
        support::client(Url::parse("http://origin.example/vod/index.m3u8")?);

    let (mut tracks, mut inits, mut samples, mut ended) = (0, 0, 0, false);
    while !ended {
        let mut progressed = false;
        while let Some(action) = client.poll() {
            progressed = true;
            match action {
                Action::FetchPlaylist(request) => {
                    println!("GET {}", request.url);
                    client.on_playlist(PLAYLIST.as_bytes())?;
                }
                Action::FetchResource { id, url, .. } => {
                    println!("GET {url} ({id:?})");
                    let bytes =
                        test_fixtures::read(&format!("hls/cmaf-fmp4/{}", support::file_name(&url)));
                    client.on_resource(id, &bytes)?;
                }
                _ => {}
            }
        }
        while let Some(output) = client.next_output() {
            progressed = true;
            match output {
                Output::Tracks(set) => tracks = set.len(),
                Output::Init(_) => inits += 1,
                Output::Samples { samples: batch, .. } => samples += batch.len(),
                Output::EndOfStream => ended = true,
                _ => {}
            }
        }
        if !progressed {
            break;
        }
    }
    println!("{tracks} tracks, {inits} init, {samples} samples, ended: {ended}");
    if inits != 1 || samples == 0 || !ended {
        return Err("expected one init, samples and the end of the stream".into());
    }
    Ok(())
}
