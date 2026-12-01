//! A library bound is the caller's: no limits or configuration type that
//! carries one supplies it through `Default` (audit 24). The check is a
//! compile error when a type gains the impl.

trait AmbiguousIfDefault<A> {
    fn check() {}
}

impl<T: ?Sized> AmbiguousIfDefault<()> for T {}

impl<T: ?Sized + Default> AmbiguousIfDefault<u8> for T {}

macro_rules! assert_not_default {
    ($ty:ty) => {
        let _ = <$ty as AmbiguousIfDefault<_>>::check;
    };
}

#[test]
fn bounds_have_no_default() {
    assert_not_default!(transmux::TsDemuxLimits);
    assert_not_default!(transmux::PsDemuxLimits);
    assert_not_default!(transmux::mp4_demux::Mp4DemuxConfig);
    #[cfg(feature = "matroska")]
    assert_not_default!(transmux::matroska_demux::MatroskaDemuxConfig);
}
