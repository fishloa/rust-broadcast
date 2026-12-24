//! `v2_headers` — the RTSP 2.0 (RFC 7826) header values of one SETUP and PLAY, from both sides.
//!
//! There is no RTSP 2.0 engine in this crate yet, so the example carries the field values from one
//! side to the other itself. It shows the two ways of reading: a server refuses a broken request,
//! a client keeps what it can use of a broken answer and gets a report.
//!
//! ```text
//! cargo run -p rtsp-runtime --example v2_headers --features rtsp2
//! ```

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::damage::Damage;
use rtsp_runtime::v2::{
    Address, AddressPair, DeltaSeconds, HeaderLimits, InterleavedChannels, Interval, NptTime,
    Reading, RtpInfo, RtpProfile, Session, SessionToken, TimeRange, TransportAnswer,
    TransportOffer, TransportSpec,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = HeaderLimits::for_profile(Profile::Device).with_max_list_items(16);

    let ports = AddressPair::new(Address::port_only(8000), Address::port_only(8001));
    let offer = TransportOffer::new([
        TransportSpec::unicast(RtpProfile::Avp, Some(ports)),
        TransportSpec::interleaved(RtpProfile::Avp, InterleavedChannels::new(0, 1)?),
    ])?;
    println!("C->S Transport: {offer}");

    let received = TransportOffer::parse(offer.to_string(), &limits, Reading::Strict)?;
    let chosen = received
        .value()
        .understood()
        .nth(1)
        .ok_or("the interleaved offer")?;
    let answer = TransportAnswer::new(chosen.clone().with_ssrc([0x93CB_001E]));
    let session = Session::new(SessionToken::random()?).with_timeout(DeltaSeconds::new(90)?)?;
    println!("S->C Transport: {answer}");
    println!("S->C Session: {session}");

    let session = Session::parse(session.to_string(), &limits, Reading::BestEffort)?;
    assert_eq!(session.value().timeout(), Duration::from_secs(90));

    let range = TimeRange::Npt(Interval::From(NptTime::at(Duration::from_millis(30_500))?));
    println!("C->S Range: {range}");

    let refused = TimeRange::parse("npt=1:2:3:4-", &limits, Reading::Strict);
    println!("server refuses: {}", refused.unwrap_err());

    let request_uri = url::Url::parse("rtsp://example.com/twister.3gp/")?;
    let broken = r#"url="trackID=1" ssrc=4F312DD8:seq=981888;rtptime=2876889"#;
    let (rtp_info, reports) = RtpInfo::parse(broken, &limits, Reading::BestEffort)?.into_parts();
    let stream = &rtp_info.streams()[0];
    println!("client plays: {}", stream.resolve(&request_uri)?);
    let source = &stream.ssrcs()[0];
    assert_eq!((source.seq(), source.rtptime()), (None, Some(2_876_889)));
    println!("client keeps: {rtp_info}");
    for report in reports {
        println!("client is told: {:?}", Damage::from(report));
    }
    Ok(())
}
