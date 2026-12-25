//! Properties over generated values and damaged texts of every header type.
//!
//! The generator is a fixed pseudo-random sequence, so a failure repeats.

use core::num::NonZeroU32;
use core::time::Duration;

use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AcceptRanges, Address, AddressPair, CSeq, Connection, ConnectionOption, ContentModification,
    Date, Decimal, DeltaSeconds, ExtensionRange, FeatureTag, HeaderName, Host, IfMatch,
    IfModifiedSince, IfNoneMatch, InterleavedChannels, Interval, LastModified, MediaProperties,
    MediaProperty, MediaRange, MessageTag, NotifyReason, NptTime, OfferEntry, Parameter,
    PipelineId, PropertyExtension, ProxySupported, RandomAccess, RangeFormat, Reading,
    RequestStatus, Require, Retention, RetryAfter, RtpInfo, RtpProfile, Scale, ScaleSpan,
    SeekStyle, Session, SessionToken, SmpteRange, SmpteRate, SmpteTime, Speed, SsrcInfo,
    StreamInfo, Supported, TerminateCause, TerminateReason, TimeRange, Timestamp, TransportAnswer,
    TransportOffer, TransportSpec, Unsupported, UtcTime,
};

use super::typed::{Side, Typed, all_kinds, read};

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The decisions a value is built from. Changing one of them changes one field.
struct Choices<'a> {
    values: &'a [u64],
    next: usize,
}

const CHOICES: usize = 48;

impl Choices<'_> {
    fn any(&mut self) -> u64 {
        let value = self.values[self.next % self.values.len()];
        self.next += 1;
        value
    }

    /// Below `n`, with the edges more often than chance has them.
    fn below(&mut self, n: u64) -> u64 {
        let value = self.any();
        match value % 8 {
            0 => 0,
            1 => n - 1,
            _ => (value >> 3) % n,
        }
    }

    fn flag(&mut self) -> bool {
        self.any() & 1 == 1
    }

    fn maybe<T>(&mut self, make: impl FnOnce(&mut Self) -> T) -> Option<T> {
        self.flag().then(|| make(self))
    }

    fn list<T>(&mut self, min: u64, mut make: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let count = min + self.below(4);
        (0..count).map(|_| make(self)).collect()
    }

    fn u32(&mut self) -> u32 {
        self.below(1 << 32) as u32
    }

    fn u16(&mut self) -> u16 {
        self.below(1 << 16) as u16
    }

    fn u8(&mut self) -> u8 {
        self.below(1 << 8) as u8
    }

    fn token(&mut self) -> String {
        const TOKENS: [&str; 8] = [
            "x-a", "x.b", "!#$%&'*+", "^_`|~", "0", "Rap2", "x-smpte", "close-",
        ];
        let index = self.below(TOKENS.len() as u64) as usize;
        format!("{}{}", TOKENS[index], self.below(10))
    }

    fn text(&mut self) -> String {
        const TEXTS: [&str; 10] = [
            "",
            "a",
            " ",
            "a b",
            "\"",
            "\\",
            "a\\\"b;c,d=e",
            "é ☃",
            "\\\\\"\"",
            "[::1]",
        ];
        let first = TEXTS[self.below(TEXTS.len() as u64) as usize];
        let second = TEXTS[self.below(TEXTS.len() as u64) as usize];
        format!("{first}{second}")
    }

    fn decimal(&mut self) -> Decimal {
        let units = self.below(1_000_000_000_000);
        Decimal::new(units, self.below(1_000_000_000) as u32).unwrap()
    }

    fn positive(&mut self) -> Decimal {
        let decimal = self.decimal();
        if decimal.is_zero() {
            Decimal::ONE
        } else {
            decimal
        }
    }

    fn scale(&mut self) -> Scale {
        if self.flag() {
            Scale::forward(self.positive()).unwrap()
        } else {
            Scale::backward(self.positive()).unwrap()
        }
    }

    fn delta(&mut self) -> DeltaSeconds {
        DeltaSeconds::new(self.below(9_999_999_999_999_999_999) + 1).unwrap()
    }

    /// Within the years 0 to 9999.
    fn instant(&mut self) -> jiff::Timestamp {
        let second = self.below(315_000_000_000) as i64 - 62_000_000_000;
        jiff::Timestamp::new(second, self.below(1_000_000_000) as i32).unwrap()
    }

    fn message_tag(&mut self) -> MessageTag {
        let tag = MessageTag::new(self.text()).unwrap();
        if self.flag() { tag.into_weak() } else { tag }
    }

    fn date(&mut self) -> Date {
        Date::new(self.instant()).unwrap()
    }

    fn utc(&mut self) -> UtcTime {
        UtcTime::new(self.instant()).unwrap()
    }

    fn interval<T>(&mut self, mut time: impl FnMut(&mut Self) -> T) -> Interval<T> {
        match self.below(4) {
            0 => Interval::Query,
            1 => Interval::From(time(self)),
            2 => Interval::Until(time(self)),
            _ => Interval::Between(time(self), time(self)),
        }
    }

    fn npt(&mut self) -> NptTime {
        if self.below(5) == 0 {
            return NptTime::Now;
        }
        let seconds = self.below(9_999_999_999_999_999_999) + 1;
        NptTime::at(Duration::new(seconds, self.below(1_000_000_000) as u32)).unwrap()
    }

    fn smpte(&mut self) -> SmpteTime {
        SmpteTime::new(
            self.below(100) as u8,
            self.below(60) as u8,
            self.below(60) as u8,
        )
        .and_then(|time| time.with_frames(self.below(25) as u8, self.below(100) as u8))
        .unwrap()
    }

    fn range(&mut self) -> TimeRange {
        match self.below(4) {
            0 => TimeRange::Npt(self.interval(Self::npt)),
            1 => {
                let rates = [SmpteRate::Unnamed, SmpteRate::Drop30, SmpteRate::Fps25];
                let rate = rates[self.below(3) as usize];
                let interval = self.interval(Self::smpte);
                TimeRange::Smpte(SmpteRange::new(rate, interval).unwrap())
            }
            2 => TimeRange::Clock(self.interval(Self::utc)),
            _ => {
                const VALUES: [&str; 4] = ["1:2-3", "\"a, \\\"\"", "a\"b;\"c", "*"];
                let format = self.token();
                let value = self.maybe(|c| VALUES[c.below(4) as usize]);
                TimeRange::Extension(ExtensionRange::new(&format, value).unwrap())
            }
        }
    }

    fn format(&mut self) -> RangeFormat {
        let token = self.token();
        [
            RangeFormat::Npt,
            RangeFormat::Smpte,
            RangeFormat::Smpte30Drop,
            RangeFormat::Smpte25,
            RangeFormat::Clock,
            RangeFormat::try_from(token.as_str()).unwrap(),
        ][self.below(6) as usize]
            .clone()
    }

    fn tag(&mut self) -> FeatureTag {
        let token = self.token();
        [
            FeatureTag::PlayBasic,
            FeatureTag::PlayScale,
            FeatureTag::PlaySpeed,
            FeatureTag::SetupRtpRtcpMux,
            FeatureTag::try_from(token.as_str()).unwrap(),
        ][self.below(5) as usize]
            .clone()
    }

    fn parameter(&mut self) -> Parameter {
        let name = self.token();
        if self.flag() {
            Parameter::new(name, self.text()).unwrap()
        } else {
            Parameter::flag(name).unwrap()
        }
    }

    fn address(&mut self) -> Address {
        let host = match self.below(4) {
            0 => return Address::port_only(self.u16()),
            1 => Host::V4(self.u32().into()),
            2 => Host::V6((u128::from(self.any()) << 64 | u128::from(self.any())).into()),
            _ => Host::try_from(["a.example", "a,b;c=d", "%2f~"][self.below(3) as usize]).unwrap(),
        };
        Address::new(host, self.u16())
    }

    fn addresses(&mut self) -> AddressPair {
        if self.flag() {
            AddressPair::new(self.address(), self.address())
        } else {
            AddressPair::single(self.address())
        }
    }

    fn transport(&mut self, with_ssrc: bool) -> TransportSpec {
        let profile = [RtpProfile::Avp, RtpProfile::Avpf][self.below(2) as usize];
        let mut spec = match self.below(3) {
            0 => {
                let rtp = self.below(255) as u8;
                let channels = if self.flag() {
                    let rtcp = rtp + 1 + self.below(u64::from(255 - rtp)) as u8;
                    InterleavedChannels::new(rtp, rtcp).unwrap()
                } else {
                    InterleavedChannels::single(rtp)
                };
                TransportSpec::interleaved(profile, channels)
            }
            1 => {
                let dest = self.maybe(Self::addresses);
                TransportSpec::unicast(profile, dest)
            }
            _ => {
                let dest = self.maybe(Self::addresses);
                let mut spec = TransportSpec::multicast(profile, dest);
                if let Some(ttl) = self.maybe(Self::u8) {
                    spec = spec.with_ttl(ttl).unwrap();
                }
                if let Some(layers) = self.maybe(Self::u32).and_then(NonZeroU32::new) {
                    spec = spec.with_layers(layers).unwrap();
                }
                spec
            }
        };
        if let Some(src) = self.maybe(Self::addresses) {
            spec = spec.clone().with_src(src).unwrap_or(spec);
        }
        if with_ssrc {
            spec = spec.with_ssrc(self.list(0, Self::u32));
        }
        if self.flag() {
            spec.with_rtcp_mux()
        } else {
            spec
        }
    }

    fn properties(&mut self) -> MediaProperties {
        let mut properties = Vec::new();
        properties.extend(self.maybe(|c| {
            MediaProperty::RandomAccess(match c.below(4) {
                0 => RandomAccess::Anywhere(None),
                1 => RandomAccess::Anywhere(Some(c.decimal())),
                2 => RandomAccess::BeginningOnly,
                _ => RandomAccess::NoSeeking,
            })
        }));
        properties.extend(self.maybe(|c| {
            MediaProperty::Content(
                [
                    ContentModification::Immutable,
                    ContentModification::Dynamic,
                    ContentModification::TimeProgressing,
                ][c.below(3) as usize],
            )
        }));
        properties.extend(self.maybe(|c| {
            MediaProperty::Retention(match c.below(3) {
                0 => Retention::Unlimited,
                1 => Retention::TimeLimited(c.utc()),
                _ => Retention::TimeDuration(c.decimal()),
            })
        }));
        properties.extend(self.maybe(|c| {
            MediaProperty::Scales(c.list(1, |c| {
                if c.flag() {
                    ScaleSpan::Single(c.scale())
                } else {
                    ScaleSpan::Between(c.scale(), c.scale())
                }
            }))
        }));
        properties.extend(self.list(0, |c| {
            let name = c.token();
            let value = c.maybe(Self::text);
            MediaProperty::Extension(PropertyExtension::new(name, value).unwrap())
        }));
        properties
            .into_iter()
            .try_fold(MediaProperties::query(), MediaProperties::with)
            .unwrap()
    }

    fn stream(&mut self) -> StreamInfo {
        let url = [
            "rtsp://h/a",
            "rtsp://h/a,b;c?d=e",
            "rtsps://[::1]:1/",
            "rtsp://u@h/%20",
            "trackID=1",
            "",
            "//h",
            "/a?b",
        ][self.below(8) as usize];
        let mut ssrcs = self.list(1, |c| {
            let ssrc = c.u32();
            let info = match c.below(3) {
                0 => SsrcInfo::new(ssrc, c.u16(), c.u32()),
                1 => SsrcInfo::from_seq(ssrc, c.u16()),
                _ => SsrcInfo::from_rtptime(ssrc, c.u32()),
            };
            match c.maybe(Self::parameter) {
                Some(parameter) => info.with_extension(parameter).unwrap(),
                None => info,
            }
        });
        let first = ssrcs.remove(0);
        let stream = StreamInfo::from_reference(url, first).unwrap();
        ssrcs.into_iter().fold(stream, StreamInfo::with_ssrc)
    }

    fn value(&mut self, header: HeaderName, side: Side) -> Typed {
        match header {
            HeaderName::AcceptRanges => AcceptRanges::new(self.list(1, Self::format))
                .unwrap()
                .into(),
            HeaderName::Connection => Connection::new(self.list(1, |c| {
                let token = c.token();
                let options = [
                    ConnectionOption::Close,
                    ConnectionOption::try_from(token.as_str()).unwrap(),
                ];
                options[c.below(2) as usize].clone()
            }))
            .unwrap()
            .into(),
            HeaderName::CSeq => CSeq::new(self.below(1_000_000_000) as u32).unwrap().into(),
            HeaderName::Date => self.date().into(),
            HeaderName::IfMatch => match self.list(0, Self::message_tag) {
                tags if tags.is_empty() => IfMatch::any().into(),
                tags => IfMatch::new(tags).unwrap().into(),
            },
            HeaderName::IfNoneMatch => match self.list(0, Self::message_tag) {
                tags if tags.is_empty() => IfNoneMatch::any().into(),
                tags => IfNoneMatch::new(tags).unwrap().into(),
            },
            HeaderName::IfModifiedSince => IfModifiedSince::new(self.date()).into(),
            HeaderName::LastModified => LastModified::new(self.date()).into(),
            HeaderName::MTag => self.message_tag().into(),
            HeaderName::MediaProperties => self.properties().into(),
            HeaderName::MediaRange => MediaRange::new(self.list(0, Self::range)).into(),
            HeaderName::NotifyReason => {
                let token = self.token();
                let reasons = [
                    NotifyReason::EndOfStream,
                    NotifyReason::MediaPropertiesUpdate,
                    NotifyReason::ScaleChange,
                    NotifyReason::try_from(token.as_str()).unwrap(),
                ];
                reasons[self.below(4) as usize].clone().into()
            }
            HeaderName::PipelinedRequests => PipelineId::new(self.below(100_000_000) as u32)
                .unwrap()
                .into(),
            HeaderName::ProxySupported => {
                ProxySupported::new(self.list(0, Self::tag)).unwrap().into()
            }
            HeaderName::Range => self.range().into(),
            HeaderName::RequestStatus => {
                let status = StatusCode::from_code(100 + self.below(900) as u16).unwrap();
                let cseq = CSeq::new(self.below(1_000_000_000) as u32).unwrap();
                let reason = format!("{}.", self.text());
                RequestStatus::new(cseq, status, reason).unwrap().into()
            }
            HeaderName::Require => Require::new(self.list(1, Self::tag)).unwrap().into(),
            HeaderName::RetryAfter => {
                if self.flag() {
                    RetryAfter::At(self.date()).into()
                } else {
                    RetryAfter::In(self.delta()).into()
                }
            }
            HeaderName::RtpInfo => RtpInfo::new(self.list(0, Self::stream)).into(),
            HeaderName::Scale => self.scale().into(),
            HeaderName::SeekStyle => {
                let token = self.token();
                let styles = [
                    SeekStyle::Rap,
                    SeekStyle::CoRap,
                    SeekStyle::FirstPrior,
                    SeekStyle::Next,
                    SeekStyle::try_from(token.as_str()).unwrap(),
                ];
                styles[self.below(5) as usize].clone().into()
            }
            HeaderName::Session => {
                let id = format!("{:x}$-_.+Z", self.any());
                let session = Session::new(SessionToken::try_from(id.as_str()).unwrap());
                match self.maybe(Self::delta) {
                    Some(timeout) => session.with_timeout(timeout).unwrap().into(),
                    None => session.into(),
                }
            }
            HeaderName::Speed => {
                let mut ends = [self.positive(), self.positive()];
                ends.sort();
                Speed::new(ends[0], ends[1]).unwrap().into()
            }
            HeaderName::Supported => Supported::new(self.list(0, Self::tag)).unwrap().into(),
            HeaderName::TerminateReason => {
                let token = self.token();
                let causes = [
                    TerminateCause::SessionTimeout,
                    TerminateCause::ServerAdmin,
                    TerminateCause::InternalError,
                    TerminateCause::try_from(token.as_str()).unwrap(),
                ];
                let mut reason = TerminateReason::new(causes[self.below(4) as usize].clone());
                if let Some(time) = self.maybe(Self::utc) {
                    reason = reason.with_time(time);
                }
                if let Some(message) = self.maybe(Self::text) {
                    reason = reason.with_user_message(message).unwrap();
                }
                self.list(0, Self::parameter)
                    .into_iter()
                    .try_fold(reason, TerminateReason::with_extension)
                    .unwrap()
                    .into()
            }
            HeaderName::Timestamp => {
                let value =
                    ["0", "00.10", ".", "1234567890123456789.", ".5"][self.below(5) as usize];
                let timestamp = Timestamp::new(value).unwrap();
                match self.maybe(|c| (c.below(1_000_000_000), c.below(1_000_000_000) as u32)) {
                    Some((seconds, nanos)) => timestamp
                        .with_delay(Duration::new(seconds, nanos))
                        .unwrap()
                        .into(),
                    None => timestamp.into(),
                }
            }
            HeaderName::Transport if side == Side::Request => {
                TransportOffer::new(self.list(1, |c| c.transport(false)))
                    .unwrap()
                    .into()
            }
            HeaderName::Transport => TransportAnswer::new(self.transport(true)).into(),
            HeaderName::Unsupported => Unsupported::new(self.list(1, Self::tag)).unwrap().into(),
            other => panic!("no generator for {other}"),
        }
    }
}

fn build(header: HeaderName, side: Side, values: &[u64]) -> Typed {
    Choices { values, next: 0 }.value(header, side)
}

const ROUNDS: usize = 400;

#[test]
fn a_written_value_reads_back_equal_and_its_text_is_a_fixed_point() {
    let mut random = Random(1);
    for (header, side) in all_kinds() {
        for _ in 0..ROUNDS {
            let choices: [u64; CHOICES] = core::array::from_fn(|_| random.next());
            let value = build(header, side, &choices);
            let text = value.to_string();
            assert!(!text.contains(|c: char| c.is_ascii_control()), "{text:?}");
            for reading in [Reading::Strict, Reading::BestEffort] {
                let (back, reports) = read(header, side, &text, reading)
                    .unwrap_or_else(|fault| panic!("{header}: {text:?}: {fault}"));
                assert_eq!(back, value, "{header}: {text:?}");
                assert_eq!(reports, [], "{header}: {text:?}");
                assert_eq!(back.to_string(), text, "{header}");
            }
        }
    }
}

#[test]
fn changing_any_field_changes_the_text() {
    let mut random = Random(2);
    for (header, side) in all_kinds() {
        let mut changed = 0;
        for _ in 0..ROUNDS / 8 {
            let choices: [u64; CHOICES] = core::array::from_fn(|_| random.next());
            let value = build(header, side, &choices);
            for index in 0..CHOICES {
                let mut other = choices;
                other[index] = random.next();
                let other = build(header, side, &other);
                assert_eq!(
                    value == other,
                    value.to_string() == other.to_string(),
                    "{header}: {value:?} and {other:?}"
                );
                changed += usize::from(value != other);
            }
        }
        assert!(changed > ROUNDS / 16, "{header}: only {changed} changes");
    }
}

/// What must hold for any text at all.
fn check_reading(header: HeaderName, side: Side, text: &[u8]) {
    let strict = read(header, side, text, Reading::Strict);
    let best = read(header, side, text, Reading::BestEffort);
    let shown = || format!("{header}: {:?}", String::from_utf8_lossy(text));
    if let Ok((value, _)) = &strict {
        assert_eq!(Ok(value), best.as_ref().map(|(v, _)| v), "{}", shown());
        assert_eq!(strict, best, "{}", shown());
    }
    let Ok((value, reports)) = best else { return };
    assert!(
        strict.is_ok() || !reports.is_empty(),
        "refused strictly, silent in best effort: {}",
        shown()
    );
    let canonical = value.to_string();
    assert!(
        !canonical.contains(|c: char| c.is_ascii_control()),
        "{}",
        shown()
    );
    let (back, reports) = read(header, side, &canonical, Reading::BestEffort)
        .unwrap_or_else(|fault| panic!("{}: {canonical:?}: {fault}", shown()));
    assert_eq!(back, value, "{}: {canonical:?}", shown());
    assert_eq!(back.to_string(), canonical, "{}", shown());
    let keeps_text_as_received = matches!(&value, Typed::TransportOffer(offer)
        if offer.entries().iter().any(|e| matches!(e, OfferEntry::Ignored(_))));
    assert!(
        reports.is_empty() || keeps_text_as_received,
        "{}: {canonical:?}: {reports:?}",
        shown()
    );
}

#[test]
fn a_damaged_text_is_reported_and_what_is_kept_is_canonical() {
    const FRAGMENTS: [&str; 26] = [
        ",",
        ";",
        "=",
        "\"",
        "\\",
        "/",
        ":",
        "-",
        ".",
        " ",
        "\r\n ",
        "\r\n",
        "0",
        "9999999999",
        "a",
        "é",
        "\0",
        "%",
        "[",
        "]",
        ",,",
        ";;",
        "\"\"",
        "now",
        "unicast",
        "x=y",
    ];
    let mut random = Random(3);
    for (header, side) in all_kinds() {
        for _ in 0..ROUNDS * 4 {
            let choices: [u64; CHOICES] = core::array::from_fn(|_| random.next());
            let mut text = build(header, side, &choices).to_string().into_bytes();
            for _ in 0..1 + random.next() % 3 {
                let at = random.next() as usize % (text.len() + 1);
                let end = (at + random.next() as usize % 4).min(text.len());
                let fragment = FRAGMENTS[random.next() as usize % FRAGMENTS.len()];
                let with = if random.next().is_multiple_of(3) {
                    ""
                } else {
                    fragment
                };
                text.splice(at..end, with.bytes());
            }
            check_reading(header, side, &text);
        }
    }
}
