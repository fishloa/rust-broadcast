//! `spec_enum!`: a spec code table written once, one row per code, with the
//! label as the standard prints it. The macro generates the enum, the lossless
//! `from_*` / `to_*` conversions, `name()` and `Display`.

/// Declare a spec enum from the table of the standard: one row per code
/// (`code => Variant "label"`), and a last row `_ => Reserved` for every code
/// the table leaves unassigned. The enum carries that raw code in
/// `Reserved(repr)`, so `from_*` is lossless and `to_*` is its inverse.
///
/// Generated: the enum with your attributes, a doc line per variant made from
/// the code and the label (a row may add its own `///` lines), `const fn`
/// `from_*(repr) -> Self` and `to_*(self) -> repr` under the names and
/// visibilities you give, `name()` (the label, `"reserved"` for `Reserved`)
/// and `Display` through `broadcast_core::impl_spec_display!` (the calling
/// crate depends on `broadcast-core`). `name()` takes
/// `&self`; a table whose enum has always had `name(self)` ends its header with
/// `/ name(self)`. `from_* & MASK`
/// (a named `const`) masks the input first (the reserved variant carries the masked value). A
/// code listed twice fails the build.
///
/// ```
/// broadcast_common::spec_enum! {
///     /// `frame_rate_code`.
///     #[derive(Debug, Clone, Copy, PartialEq, Eq)]
///     pub enum Rate: u8 = from_u8 & 0x0F / to_u8 {
///         0 => Forbidden "forbidden",
///         1 => Fps24 "24 Hz",
///         _ => Reserved,
///     }
/// }
///
/// assert_eq!(Rate::from_u8(1), Rate::Fps24);
/// assert_eq!(Rate::from_u8(0x1F), Rate::Reserved(0x0F));
/// assert_eq!(Rate::Reserved(9).to_u8(), 9);
/// assert_eq!(Rate::Fps24.name(), "24 Hz");
/// assert_eq!(Rate::Reserved(9).to_string(), "reserved(0x09)");
/// ```
///
/// A code listed twice does not compile:
///
/// ```compile_fail
/// broadcast_common::spec_enum! {
///     #[derive(Debug)]
///     pub enum Twice: u8 = from_u8 / to_u8 {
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
        $vis:vis enum $name:ident: $repr:ident
            = $fvis:vis $from:ident $(& $mask:tt)? / $tvis:vis $to:ident / name(self)
        {
            $( $(#[$vmeta:meta])* $code:literal => $variant:ident $label:literal, )+
            _ => $catch:ident $($clabel:literal)? $(,)?
        }
    ) => {
        $crate::spec_enum! {
            @table $(#[$meta])* $vis enum $name: $repr
                = $fvis $from $(& $mask)? / $tvis $to
            { $( $(#[$vmeta])* $code => $variant $label, )+ _ => $catch }
        }

        impl $name {
            /// The label of the standard (`"reserved"` for an unassigned code).
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $( Self::$variant => $label, )+
                    Self::$catch(_) => $crate::spec_enum!(@label $($clabel)?),
                }
            }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident: $repr:ident
            = $fvis:vis $from:ident $(& $mask:tt)? / $tvis:vis $to:ident
        {
            $( $(#[$vmeta:meta])* $code:literal => $variant:ident $label:literal, )+
            _ => $catch:ident $($clabel:literal)? $(,)?
        }
    ) => {
        $crate::spec_enum! {
            @table $(#[$meta])* $vis enum $name: $repr
                = $fvis $from $(& $mask)? / $tvis $to
            { $( $(#[$vmeta])* $code => $variant $label, )+ _ => $catch }
        }

        impl $name {
            /// The label of the standard (`"reserved"` for an unassigned code).
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $( Self::$variant => $label, )+
                    Self::$catch(_) => $crate::spec_enum!(@label $($clabel)?),
                }
            }
        }
    };
    (@label) => { "reserved" };
    (@label $label:literal) => { $label };
    (
        @table
        $(#[$meta:meta])*
        $vis:vis enum $name:ident: $repr:ident
            = $fvis:vis $from:ident $(& $mask:tt)? / $tvis:vis $to:ident
        {
            $( $(#[$vmeta:meta])* $code:literal => $variant:ident $label:literal, )+
            _ => $catch:ident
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
}
