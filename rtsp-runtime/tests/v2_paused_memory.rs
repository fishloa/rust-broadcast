#![cfg(feature = "rtsp2")]

//! A host that does not read the connection for hours holds the client to a record per session, not
//! to a record per keep-alive: what it keeps after thousands of unanswered keep-alives is what it
//! kept after a hundred.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, InterleavedChannels, RangeFormat, RtpProfile,
    Rtsp2Limits, Rtsp2Timings, Security, SetupRequest, Startup, TransportOffer, TransportSpec,
};
use url::Url;

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const SERVER: &str = "rtsp://example.com/movie/";
const FIRST: usize = 100;
const MORE: usize = 5_000;
/// What a growing list of records would add over `MORE` keep-alives is far over this.
const SLACK: usize = 8 << 10;
const PEAK: usize = 256 << 10;

fn setup() -> SetupRequest {
    let channels = InterleavedChannels::new(0, 1).unwrap();
    let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
    SetupRequest::new(
        TransportOffer::new([spec]).unwrap(),
        AcceptRanges::new([RangeFormat::Npt]).unwrap(),
    )
}

fn cseq_of(action: Option<Action>) -> u32 {
    let Some(Action::Write(bytes)) = action else {
        panic!("a request was written");
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let line = text.lines().find(|l| l.starts_with("CSeq:")).unwrap();
    line["CSeq:".len()..].trim().parse().unwrap()
}

fn keep_alive_for(client: &mut Client, now: &mut Instant, count: usize) {
    for _ in 0..count {
        let due = client.next_deadline().expect("a keep-alive is due");
        *now = due.max(*now);
        client.on_deadline(*now).unwrap();
        while client.poll().is_some() {}
        *now = now.checked_add(Duration::from_millis(1)).unwrap();
    }
}

#[test]
fn unanswered_keep_alives_of_a_paused_host_hold_one_record() {
    let url = Url::parse(SERVER).unwrap();
    let limits = Rtsp2Limits::for_profile(Profile::Device);
    let config = ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut client = Client::new(config);
    let mut now = Instant::from_millis(1_000);
    client.on_connected(Security::Plain, now).unwrap();
    let session = client.open(Startup::Sequential).unwrap();
    let track = Url::parse(&format!("{SERVER}track0")).unwrap();
    client.setup(session, &track, setup(), now).unwrap();
    let cseq = cseq_of(client.poll());
    let answer = format!(
        "RTSP/2.0 200 OK\r\nCSeq: {cseq}\r\nSession: abcdefgh;timeout=20\r\n\
         Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\n\
         Media-Properties: Random-Access, Immutable, Unlimited\r\n\r\n"
    );
    client.on_data(answer.as_bytes(), now).unwrap();
    while client.next_event().is_some() {}

    client.set_reading(false, now);
    keep_alive_for(&mut client, &mut now, FIRST);
    let after_first = ALLOC.live();
    let (peak, ()) = ALLOC.peak_during(|| keep_alive_for(&mut client, &mut now, MORE));
    let grown = ALLOC.live().saturating_sub(after_first);
    assert!(
        grown <= SLACK,
        "{MORE} more keep-alives held {grown} bytes more"
    );
    assert!(peak <= PEAK, "a peak of {peak} bytes");
    assert!(
        client.next_event().is_none(),
        "no event for a keep-alive nobody read"
    );
}
