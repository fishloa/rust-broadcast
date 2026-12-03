//! The header form a box was read with, carried once for every typed box.
//!
//! ISO/IEC 14496-12:2026 §4.2 lets a box state its length three ways: the
//! 32-bit `size`, `size = 1` with a 64-bit `largesize`, or `size = 0` for "to
//! the end of the file". A typed box models its content and writes the 32-bit
//! form (the 64-bit one only when its length needs it), so on its own it loses
//! which form the bytes used. [`Framed`] keeps that fact beside any typed box,
//! at the header level and in one place, so a box read with a 64-bit or
//! to-the-end header is written back with the same header byte for byte.

use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, LARGESIZE_SIZE, SIZE_INDICATES_LARGESIZE, SIZE_TO_EOF,
    parse_box,
};
use crate::error::{Error, Result};

/// How a box states its length on the wire (ISO/IEC 14496-12:2026 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HeaderForm {
    /// The 32-bit `size` field.
    Compact,
    /// `size = 1` followed by the 64-bit `largesize`.
    Largesize,
    /// `size = 0`: the box runs to the end of the enclosing data.
    ToEnd,
}

impl HeaderForm {
    /// The form's label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Largesize => "largesize",
            Self::ToEnd => "to-end",
        }
    }
}

broadcast_core::impl_spec_display!(HeaderForm);

/// A typed box together with the header form it was read with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Framed<T> {
    form: HeaderForm,
    inner: T,
}

impl<T> Framed<T> {
    /// A box to be written with `form`.
    #[must_use]
    pub fn new(form: HeaderForm, inner: T) -> Self {
        Self { form, inner }
    }

    /// The header form the bytes used.
    #[must_use]
    pub const fn form(&self) -> HeaderForm {
        self.form
    }

    /// The typed box.
    #[must_use]
    pub const fn inner(&self) -> &T {
        &self.inner
    }

    /// The typed box, without its header form.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.inner
    }
}

impl<'a, T> Parse<'a> for Framed<T>
where
    T: for<'b> Parse<'b, Error = Error>,
{
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (item, _) = parse_box(bytes)?;
        let form = if item.has_largesize() {
            HeaderForm::Largesize
        } else if item.to_end() {
            HeaderForm::ToEnd
        } else {
            HeaderForm::Compact
        };
        Ok(Self {
            form,
            inner: T::parse(bytes)?,
        })
    }
}

impl<T: Serialize<Error = Error>> Serialize for Framed<T> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let inner = self.inner.serialized_len();
        match self.form {
            HeaderForm::Largesize
                if u64::try_from(inner).is_ok_and(|n| n <= u64::from(u32::MAX)) =>
            {
                inner.saturating_add(LARGESIZE_SIZE)
            }
            _ => inner,
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Framed")?;
        let mut compact = vec![0u8; self.inner.serialized_len()];
        let written = self.inner.serialize_into(&mut compact)?;
        compact.truncate(written);
        let rewritten = rewrite_header(self.form, &compact)?;
        buf[..rewritten.len()].copy_from_slice(&rewritten);
        Ok(rewritten.len())
    }
}

fn rewrite_header(form: HeaderForm, bytes: &[u8]) -> Result<Vec<u8>> {
    let head = bytes
        .get(..BOX_HEADER_MIN_SIZE)
        .ok_or(Error::InvalidInput("a box shorter than its header"))?;
    let already_large = head[..BOX_TYPE_OFFSET] == SIZE_INDICATES_LARGESIZE.to_be_bytes();
    let mut out = Vec::with_capacity(bytes.len() + LARGESIZE_SIZE);
    match form {
        HeaderForm::Compact => out.extend_from_slice(bytes),
        HeaderForm::ToEnd => {
            out.extend_from_slice(&SIZE_TO_EOF.to_be_bytes());
            out.extend_from_slice(&bytes[BOX_TYPE_OFFSET..]);
        }
        HeaderForm::Largesize if already_large => out.extend_from_slice(bytes),
        HeaderForm::Largesize => {
            let total = u64::try_from(bytes.len() + LARGESIZE_SIZE)
                .map_err(|_| Error::InvalidInput("a box longer than the address space"))?;
            out.extend_from_slice(&SIZE_INDICATES_LARGESIZE.to_be_bytes());
            out.extend_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
            out.extend_from_slice(&total.to_be_bytes());
            out.extend_from_slice(&bytes[BOX_HEADER_MIN_SIZE..]);
        }
    }
    Ok(out)
}
