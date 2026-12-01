//! The registered ISO/IEC 23090-10 identifiers: the `v3ct`, `v3va`, `v3vg` and
//! `v3vo` track references, the `eply` and `swpc` entity groups and the `v3nt`
//! brand. They name registrations only; no layout of their own is modelled.

use isobmff::item::EntityGroupType;
use isobmff::registered::{Brand, TrackReferenceType};

#[test]
fn the_identifiers_are_named() {
    for code in [b"v3ct", b"v3va", b"v3vg", b"v3vo"] {
        let t = TrackReferenceType::from_fourcc(*code);
        assert!(!matches!(t, TrackReferenceType::Other(_)), "{t:?}");
        assert_eq!(t.fourcc(), *code);
    }
    assert_eq!(
        EntityGroupType::from_fourcc(*b"eply"),
        EntityGroupType::Eply
    );
    assert_eq!(
        EntityGroupType::from_fourcc(*b"swpc"),
        EntityGroupType::Swpc
    );
    assert!(!matches!(Brand::from_fourcc(*b"v3nt"), Brand::Other(_)));
}
