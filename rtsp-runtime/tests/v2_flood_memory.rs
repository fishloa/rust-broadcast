#![cfg(feature = "rtsp2")]

//! A server that asks and asks, whose answers the host cannot get rid of, costs `v2::Client` the
//! answers the caller allows and no more. Those that are polled cost nothing.

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{Client, ClientConfig, Rtsp2Limits, Rtsp2Timings, Security};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const ANSWERS: usize = 8;
const ECHO_BYTES: usize = 2 << 10;

#[test]
fn a_flood_of_requests_costs_what_the_caller_allows() {
    let url: url::Url = "rtsp://example.com/".parse().unwrap();
    let limits =
        Rtsp2Limits::for_profile(Profile::Device).with_max_unwritten_answers_per_session(ANSWERS);
    let config = ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut client = Client::new(config);
    let now = Instant::from_millis(1);
    client.on_connected(Security::Plain, now).unwrap();
    let echo = "a".repeat(ECHO_BYTES);
    let request = format!("OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nProxy-Supported: {echo}\r\n\r\n");

    let round = |client: &mut Client| {
        for _ in 0..ANSWERS {
            client.on_data(request.as_bytes(), now).unwrap();
        }
        assert_eq!(
            core::iter::from_fn(|| client.poll(now)).count(),
            ANSWERS,
            "each is answered"
        );
    };
    round(&mut client);
    let before = ALLOC.live();
    for _ in 0..1_000 {
        round(&mut client);
    }
    let after = ALLOC.live();
    assert!(after <= before + ECHO_BYTES, "{before} bytes, then {after}");

    let flood = request.repeat(1_000);
    let (peak, ()) = ALLOC.peak_during(|| {
        for piece in flood.as_bytes().chunks(request.len()) {
            client.on_data(piece, now).unwrap();
        }
    });
    assert!(!client.is_connected());
    // Each answer has the echo once, in a buffer that may be twice as long.
    let bound = (ANSWERS + 8) * 2 * request.len();
    assert!(peak <= bound, "a peak of {peak} bytes");
}
