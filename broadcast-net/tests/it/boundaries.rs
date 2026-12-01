//! Edge cases of the moved HTTP, UDP and retry vocabulary.

use core::time::Duration;

use broadcast_net::backoff::{GrowthFactor, InvalidBackoff, RetrySchedule};
use broadcast_net::content_range::ContentRange;
use broadcast_net::net::{InterfaceError, JoinMismatch, MulticastInterface};

#[test]
fn a_content_range_may_end_at_the_last_byte_but_not_at_the_length() {
    let range = ContentRange::parse("bytes 0-9/10").expect("0-9 of 10 is the whole entity");
    assert_eq!(
        (range.first, range.last, range.complete_length),
        (0, 9, Some(10))
    );
    assert_eq!(range.len(), Some(10));
    assert!(!range.is_empty());
    assert!(ContentRange::parse("bytes 0-10/10").is_none());
    assert!(ContentRange::parse("bytes 9-0/10").is_none());
    let one = ContentRange::parse("bytes 5-5/10").expect("a one-byte range is satisfiable");
    assert_eq!(one.len(), Some(1));
    let middle = ContentRange::parse("bytes 2-9/10").expect("2-9 of 10");
    assert_eq!(middle.len(), Some(8));
    assert_eq!(
        ContentRange::parse("bytes 0-18446744073709551615/*")
            .expect("the whole u64 range, length unknown")
            .len(),
        None
    );
}

#[test]
fn an_interface_index_over_the_u32_range_is_an_index_error_not_an_address() {
    assert_eq!(
        MulticastInterface::parse("4294967296"),
        Err(InterfaceError::Index("4294967296".to_string()))
    );
    assert_eq!(
        MulticastInterface::parse("99999999999"),
        Err(InterfaceError::Index("99999999999".to_string()))
    );
    assert_eq!(
        MulticastInterface::parse("1.2.3"),
        Err(InterfaceError::Address("1.2.3".to_string()))
    );
    assert_eq!(
        MulticastInterface::parse("4294967295"),
        Ok(MulticastInterface::V6Index(u32::MAX))
    );
    assert_eq!(
        MulticastInterface::parse("eth0"),
        Ok(MulticastInterface::Name("eth0".to_string()))
    );
}

#[test]
fn a_join_mismatch_names_its_reason() {
    assert!(JoinMismatch::Group.reason().contains("multicast group"));
    assert!(JoinMismatch::Family.reason().contains("address family"));
    assert!(JoinMismatch::SourceFamily.reason().contains("unicast"));
}

#[test]
fn a_schedule_renders_its_bounds() {
    let schedule = RetrySchedule::new(Duration::from_secs(1), Duration::from_secs(60), 2.0, 1)
        .expect("a one-second floor");
    assert_eq!(
        format!("{schedule:?}"),
        "RetrySchedule { min: 1s, max: 60s, .. }"
    );
}

#[test]
fn a_backoff_refusal_renders_its_bound() {
    assert_eq!(
        InvalidBackoff::CapBelowFloor {
            floor: Duration::from_secs(1),
            cap: Duration::ZERO
        }
        .to_string(),
        "retry cap 0ns is below the first retry's 1s"
    );
    assert_eq!(
        InvalidBackoff::FloorAboveCeiling {
            floor: Duration::from_secs(60),
            ceiling: Duration::from_secs(30)
        }
        .to_string(),
        "retry floor 60s is above the largest accepted 30s"
    );
    assert_eq!(
        InvalidBackoff::GrowthFactor {
            factor: GrowthFactor::Nan
        }
        .to_string(),
        "retry growth factor is NaN"
    );
    assert_eq!(
        InvalidBackoff::GrowthFactor {
            factor: GrowthFactor::Below(0.5)
        }
        .to_string(),
        "retry growth factor 0.5 is under 1"
    );
    assert_eq!(GrowthFactor::Nan.name(), "is NaN");
    assert_eq!(GrowthFactor::Below(0.25).name(), "is under 1");
}

#[test]
fn an_interface_error_names_its_reason_and_appends_the_text() {
    let address = InterfaceError::Address("1.2.3".to_string());
    assert_eq!(
        address.name(),
        "not an IPv4 address (and not an interface name or index)"
    );
    assert_eq!(
        address.to_string(),
        "not an IPv4 address (and not an interface name or index): 1.2.3"
    );
    let index = InterfaceError::Index("4294967296".to_string());
    assert_eq!(index.name(), "not an interface index (above the u32 range)");
    assert_eq!(
        index.to_string(),
        "not an interface index (above the u32 range): 4294967296"
    );
}

#[test]
fn a_join_mismatch_reason_is_the_exact_text() {
    assert_eq!(
        JoinMismatch::Group.reason(),
        "the joined address is not a multicast group"
    );
    assert_eq!(
        JoinMismatch::Family.reason(),
        "multicast interface kind does not match the group's address family"
    );
    assert_eq!(
        JoinMismatch::SourceFamily.reason(),
        "multicast source must be a unicast address of the group's family"
    );
}
