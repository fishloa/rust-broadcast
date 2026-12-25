#![no_main]

use broadcast_core::Profile;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v2::{
    AcceptRanges, CSeq, Connection, Date, HeaderError, HeaderLimits, IfMatch,
    IfModifiedSince, IfNoneMatch, LastModified, MessageTag, MediaProperties, MediaRange,
    NotifyReason, OfferEntry, Parsed, PipelineId, ProxySupported, Reading, RequestStatus, Require,
    RetryAfter, RtpInfo, Scale, SeekStyle, Session, Speed, Supported, TerminateReason, TimeRange,
    Timestamp, TransportAnswer, TransportOffer, Unsupported,
};

// RFC 7826 §18 and §20: the first byte picks the header, the rest is its value. Nothing panics;
// what strict reading accepts, best-effort reading reads the same way with the same reports; whatever best effort keeps is written without a control character, reads back equal
// and is a fixed point.
fn check<T: PartialEq + core::fmt::Debug + core::fmt::Display>(
    value: &[u8],
    keeps_broken_text: impl Fn(&T) -> bool,
    parse: impl Fn(&[u8], Reading) -> Result<Parsed<T>, HeaderError>,
) {
    let strict = parse(value, Reading::Strict);
    let best = parse(value, Reading::BestEffort);
    if strict.is_ok() {
        assert_eq!(strict, best);
    }
    let Ok(best) = best else { return };
    assert!(strict.is_ok() || !best.reports().is_empty());
    let (kept, _) = best.into_parts();
    let text = kept.to_string();
    assert!(!text.contains(|c: char| c.is_ascii_control()), "{text:?}");
    let (again, reports) = parse(text.as_bytes(), Reading::BestEffort)
        .expect("a written value reads back")
        .into_parts();
    assert!(reports.is_empty() || keeps_broken_text(&kept), "{text:?}");
    assert_eq!(again, kept);
    assert_eq!(again.to_string(), text);
}

fuzz_target!(|data: &[u8]| {
    let Some((&pick, value)) = data.split_first() else {
        return;
    };
    // Room for a canonical form longer than its input, such as a lower transport written out.
    let limits = HeaderLimits::for_profile(Profile::Server).with_max_value_bytes(usize::MAX);
    macro_rules! pick {
        ($($index:literal => $ty:ident),+ $(,)?) => {
            match pick % 29 {
                $($index => check(value, |_| false, |v, r| $ty::parse(v, &limits, r)),)+
                _ => check(
                    value,
                    |offer: &TransportOffer| {
                        offer.entries().iter().any(|e| matches!(e, OfferEntry::Ignored(_)))
                    },
                    |v, r| TransportOffer::parse(v, &limits, r),
                ),
            }
        };
    }
    pick!(
        0 => AcceptRanges,
        1 => CSeq,
        2 => Connection,
        3 => Date,
        4 => MediaProperties,
        5 => MediaRange,
        6 => NotifyReason,
        7 => PipelineId,
        8 => ProxySupported,
        9 => RequestStatus,
        10 => Require,
        11 => RetryAfter,
        12 => Scale,
        13 => SeekStyle,
        14 => Session,
        15 => Speed,
        16 => Supported,
        17 => TerminateReason,
        18 => TimeRange,
        19 => Timestamp,
        20 => TransportAnswer,
        21 => Unsupported,
        22 => RtpInfo,
        23 => IfMatch,
        24 => IfNoneMatch,
        25 => IfModifiedSince,
        26 => LastModified,
        27 => MessageTag,
    );
});
