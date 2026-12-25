//! What one SDP costs: a body over `max_sdp_bytes` is refused before it is parsed, so a 16 MiB body of tiny
//! media sections (about 55 times its size once parsed) holds next to nothing under every profile.

use broadcast_core::Profile;
use rtsp_runtime::RtspLimits;
use rtsp_runtime::sdp::SdpDescription;

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const BODY_BYTES: usize = 16 << 20;
const SECTION: &str = "m=a 0 b c\r\n";
const SMALL_PEAK: usize = 64 << 10;
const PROFILES: [Profile; 4] = [
    Profile::Embedded,
    Profile::Device,
    Profile::Server,
    Profile::Headend,
];

const HEAD: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=x\r\nt=0 0\r\n";

fn body(bytes: usize) -> String {
    HEAD.to_owned() + &SECTION.repeat((bytes - HEAD.len()) / SECTION.len())
}

fn a_16_mib_sdp_is_refused_by_every_profile_before_it_is_parsed() {
    let body = body(BODY_BYTES);
    let (unbounded, parsed) = ALLOC.peak_during(|| SdpDescription::parse(&body));
    assert!(parsed.is_ok());
    drop(parsed);
    println!("unlimited parse: peak {} KiB", unbounded >> 10);
    for profile in PROFILES {
        let limit = RtspLimits::for_profile(profile).max_sdp_bytes;
        let (peak, result) = ALLOC.peak_during(|| SdpDescription::parse_limited(&body, limit));
        println!("{profile:?}: limit {limit} B, peak {peak} B");
        assert!(result.is_err());
        assert!(peak <= SMALL_PEAK, "{profile:?}: peak {peak}");
    }
}

fn an_sdp_at_the_limit_costs_a_bounded_multiple_of_it() {
    const PER_BYTE: usize = 128;
    for profile in PROFILES {
        let limit = RtspLimits::for_profile(profile).max_sdp_bytes;
        let body = body(limit);
        let (peak, result) = ALLOC.peak_during(|| SdpDescription::parse_limited(&body, limit));
        assert!(result.is_ok());
        println!("{profile:?}: at the limit {} B, peak {peak} B", body.len());
        assert!(peak <= PER_BYTE * limit, "{profile:?}: peak {peak}");
    }
}

/// One test, because the peak is of the whole process.
#[test]
fn what_one_sdp_costs_is_bounded() {
    a_16_mib_sdp_is_refused_by_every_profile_before_it_is_parsed();
    an_sdp_at_the_limit_costs_a_bounded_multiple_of_it();
}
