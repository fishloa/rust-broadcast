//! `spec_enum!`: a spec code table written once, one row per code, with the
//! label as the standard prints it. The macro generates the enum, the lossless
//! `from_*` / `to_*` conversions, `name()` and `Display`.

/// Declare a spec enum from the table of the standard: one row per code
/// (`code => Variant "label"`), and a last row `_ => Reserved` for every code
/// the table leaves unassigned. The enum carries that raw code in
/// `Reserved(repr)`, so `from_*` is lossless and `to_*` is its inverse.
///
/// ```
/// broadcast_common::spec_enum! {
///     /// `frame_rate_code`.
///     #[derive(Debug, Clone, Copy, PartialEq, Eq)]
///     pub enum Rate: u8 & RATE_MASK {
///         0 => Forbidden "forbidden",
///         1 => Fps24 "24 Hz",
///         _ => Reserved,
///     }
/// }
/// const RATE_MASK: u8 = 0x0F;
///
/// assert_eq!(Rate::from_u8(1), Rate::Fps24);
/// assert_eq!(Rate::from_u8(0x1F), Rate::Reserved(0x0F));
/// assert_eq!(Rate::Reserved(9).to_u8(), 9);
/// assert_eq!(Rate::Fps24.name(), "24 Hz");
/// assert_eq!(Rate::Reserved(9).to_string(), "reserved(0x09)");
/// ```
///
/// Generated: the enum with your attributes, a doc line per variant made from
/// the code and the label (a row may add its own `///` lines), `pub const fn
/// from_u8(u8) -> Self` and `to_u8(self) -> u8` (`u16`, `u32` likewise),
/// `pub const fn name(&self)` (the label, `"reserved"` for `Reserved`) and
/// `Display` through `broadcast_core::impl_spec_display!` (the calling crate
/// depends on `broadcast-core`). A code listed twice fails the build.
///
/// The header says only what differs from that usual case, in this order:
///
/// - `& MASK`: `from_*` masks its input with the named `const` first; the
///   reserved variant carries the masked value.
/// - `= from_bits / to_bits`: other function names; each may carry a
///   visibility (`= pub(crate) from_bits / to_bits`).
/// - `, name(self)`: `name()` takes `self` instead of `&self`.
///
/// The last row may name another catch-all variant and its label:
/// `_ => Other "other"`.
///
/// A code listed twice does not compile:
///
/// ```compile_fail
/// broadcast_common::spec_enum! {
///     #[derive(Debug)]
///     pub enum Twice: u8 {
///         1 => A "a",
///         1 => B "b",
///         _ => Reserved,
///     }
/// }
/// ```
#[macro_export]
macro_rules! spec_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident: $repr:ident $($head:tt)*
    ) => {
        $crate::spec_enum!(
            @head [$(#[$meta])*] [$vis] $name $repr mask[] names[] recv[by_ref]; $($head)*
        );
    };

    (@head $m:tt $v:tt $n:ident $r:ident mask[$($mk:tt)*] names[$($nm:tt)*] recv[$rc:ident];
        & $mask:tt $($rest:tt)*) => {
        $crate::spec_enum!(@head $m $v $n $r mask[$mask] names[$($nm)*] recv[$rc]; $($rest)*);
    };
    (@head $m:tt $v:tt $n:ident $r:ident mask[$($mk:tt)*] names[$($nm:tt)*] recv[$rc:ident];
        = $fvis:vis $from:ident / $tvis:vis $to:ident $($rest:tt)*) => {
        $crate::spec_enum!(
            @head $m $v $n $r mask[$($mk)*] names[$fvis $from $tvis $to] recv[$rc]; $($rest)*
        );
    };
    (@head $m:tt $v:tt $n:ident $r:ident mask[$($mk:tt)*] names[$($nm:tt)*] recv[$rc:ident];
        , name(self) $($rest:tt)*) => {
        $crate::spec_enum!(@head $m $v $n $r mask[$($mk)*] names[$($nm)*] recv[by_value]; $($rest)*);
    };

    (@head $m:tt $v:tt $n:ident u8 mask[$($mk:tt)*] names[] recv[$rc:ident]; { $($rows:tt)* }) => {
        $crate::spec_enum!(@table $m $v $n u8 mask[$($mk)*] names[pub from_u8 pub to_u8] recv[$rc] { $($rows)* });
    };
    (@head $m:tt $v:tt $n:ident u16 mask[$($mk:tt)*] names[] recv[$rc:ident]; { $($rows:tt)* }) => {
        $crate::spec_enum!(@table $m $v $n u16 mask[$($mk)*] names[pub from_u16 pub to_u16] recv[$rc] { $($rows)* });
    };
    (@head $m:tt $v:tt $n:ident u32 mask[$($mk:tt)*] names[] recv[$rc:ident]; { $($rows:tt)* }) => {
        $crate::spec_enum!(@table $m $v $n u32 mask[$($mk)*] names[pub from_u32 pub to_u32] recv[$rc] { $($rows)* });
    };
    (@head $m:tt $v:tt $n:ident $r:ident mask[$($mk:tt)*] names[$($nm:tt)+] recv[$rc:ident]; { $($rows:tt)* }) => {
        $crate::spec_enum!(@table $m $v $n $r mask[$($mk)*] names[$($nm)+] recv[$rc] { $($rows)* });
    };

    (
        @table [$(#[$meta:meta])*] [$vis:vis] $name:ident $repr:ident
        mask[$($mask:tt)?] names[$fvis:vis $from:ident $tvis:vis $to:ident] recv[$recv:ident]
        {
            $( $(#[$vmeta:meta])* $code:literal => $variant:ident $label:literal, )+
            _ => $catch:ident $($clabel:literal)? $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $(
                #[doc = ::core::concat!("`", ::core::stringify!($code), "` — ", $label, ".")]
                $(#[$vmeta])*
                $variant,
            )+
            /// A code the table leaves unassigned; carries the value.
            $catch($repr),
        }

        impl $name {
            #[doc = ::core::concat!("The enum for a `", ::core::stringify!($repr), "` code; lossless.")]
            #[must_use]
            $fvis const fn $from(code: $repr) -> Self {
                match code $(& $mask)? {
                    $( $code => Self::$variant, )+
                    other => Self::$catch(other),
                }
            }

            #[doc = ::core::concat!("The `", ::core::stringify!($repr), "` code.")]
            #[must_use]
            $tvis const fn $to(self) -> $repr {
                match self {
                    $( Self::$variant => $code, )+
                    Self::$catch(code) => code,
                }
            }

            $crate::spec_enum!(@name $recv $catch [$($clabel)?] $( $variant $label ),+);
        }

        ::broadcast_core::impl_spec_display!($name, $catch);

        const _: () = {
            let codes = [$( $code as u128 ),+];
            let mut i = 0;
            while i < codes.len() {
                let mut j = i + 1;
                while j < codes.len() {
                    assert!(codes[i] != codes[j], "spec_enum!: a code is listed twice");
                    j += 1;
                }
                i += 1;
            }
        };
    };

    (@name by_ref $catch:ident [$($clabel:literal)?] $( $variant:ident $label:literal ),+) => {
        /// The label of the standard (`"reserved"` for an unassigned code).
        #[must_use]
        pub const fn name(&self) -> &'static str {
            match self {
                $( Self::$variant => $label, )+
                Self::$catch(_) => $crate::spec_enum!(@label $($clabel)?),
            }
        }
    };
    (@name by_value $catch:ident [$($clabel:literal)?] $( $variant:ident $label:literal ),+) => {
        /// The label of the standard (`"reserved"` for an unassigned code).
        #[must_use]
        pub const fn name(self) -> &'static str {
            match self {
                $( Self::$variant => $label, )+
                Self::$catch(_) => $crate::spec_enum!(@label $($clabel)?),
            }
        }
    };
    (@label) => { "reserved" };
    (@label $label:literal) => { $label };
}
