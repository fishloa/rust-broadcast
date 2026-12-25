//! What makes a DESCRIBE, a SETUP or a GET_PARAMETER conditional (RFC 7826 §4.6, §16.1, §18.24 to §18.27,
//! §18.31): the message body tags and dates of a resource, and what a request says about them.

use core::fmt;

use super::Date;
use super::reader::{HeaderFault, Reader, header_value, quoted, write_list};
use super::value::writable;
use crate::StatusCode;
use crate::lex::scan;

const WEAK: &str = "W/";
const ANY: &str = "*";
const OPAQUE_TAG: &str = "opaque-tag";

/// A message body tag, and the `MTag` header (RFC 7826 §4.6, §18.31): it names one version of a
/// resource, the description and the media together. A weak one also stands for versions that mean the
/// same (§16.1.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageTag {
    opaque: String,
    is_weak: bool,
}

impl MessageTag {
    /// A strong tag. It has to be another one for every version of the resource.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when `opaque` holds a control character.
    pub fn new(opaque: impl Into<String>) -> Result<Self, HeaderFault> {
        Ok(Self {
            opaque: writable(opaque.into(), OPAQUE_TAG)?,
            is_weak: false,
        })
    }

    /// The same tag as a weak one.
    #[must_use]
    pub fn into_weak(mut self) -> Self {
        self.is_weak = true;
        self
    }

    /// The text, without its quotes.
    #[must_use]
    pub fn opaque(&self) -> &str {
        &self.opaque
    }

    /// Whether it is a weak one.
    #[must_use]
    pub const fn is_weak(&self) -> bool {
        self.is_weak
    }

    /// Whether both name the same version: neither is weak (§16.1.3).
    #[must_use]
    pub fn matches_strongly(&self, other: &Self) -> bool {
        !self.is_weak && self == other
    }

    /// Whether both name the same version, or versions that mean the same (§16.1.3).
    #[must_use]
    pub fn matches_weakly(&self, other: &Self) -> bool {
        self.opaque == other.opaque
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let (opaque, is_weak) = match text.strip_prefix(WEAK) {
            Some(opaque) => (opaque, true),
            None => (text, false),
        };
        Ok(Self {
            opaque: quoted(opaque, OPAQUE_TAG)?,
            is_weak,
        })
    }
}

header_value!(MessageTag, MTag);

impl fmt::Display for MessageTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_weak {
            f.write_str(WEAK)?;
        }
        f.write_str(&scan::quote(&self.opaque))
    }
}

macro_rules! tags {
    ($(#[$doc:meta])* $ty:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $ty(Option<Vec<MessageTag>>);

        impl $ty {
            /// `*`: whatever version there is.
            #[must_use]
            pub const fn any() -> Self {
                Self(None)
            }

            /// One of `tags`.
            ///
            /// # Errors
            /// [`HeaderFault::Empty`] without a tag.
            pub fn new(tags: impl IntoIterator<Item = MessageTag>) -> Result<Self, HeaderFault> {
                let tags: Vec<_> = tags.into_iter().collect();
                if tags.is_empty() {
                    return Err(HeaderFault::Empty);
                }
                Ok(Self(Some(tags)))
            }

            /// The tags, `None` for `*`.
            #[must_use]
            pub fn tags(&self) -> Option<&[MessageTag]> {
                self.0.as_deref()
            }

            fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
                if text == ANY {
                    return Ok(Self::any());
                }
                cx.list(text, MessageTag::read).map(|tags| Self(Some(tags)))
            }
        }

        header_value!($ty, $ty);

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match &self.0 {
                    None => f.write_str(ANY),
                    Some(tags) => write_list(f, tags),
                }
            }
        }
    };
}

tags!(
    /// The `If-Match` header (RFC 7826 §18.24): set the stream up only if the resource is still the one
    /// that was described.
    IfMatch
);

tags!(
    /// The `If-None-Match` header (RFC 7826 §18.26): do it only if the resource is none of these versions.
    IfNoneMatch
);

macro_rules! date {
    ($(#[$doc:meta])* $ty:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $ty(Date);

        impl $ty {
            /// The header with this date.
            #[must_use]
            pub const fn new(date: Date) -> Self {
                Self(date)
            }

            /// The date.
            #[must_use]
            pub const fn date(self) -> Date {
                self.0
            }

            fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
                Date::read(text, cx).map(Self)
            }
        }

        header_value!($ty, $ty);

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

date!(
    /// The `If-Modified-Since` header (RFC 7826 §18.25): do it only if the resource has changed after
    /// this time.
    IfModifiedSince
);

date!(
    /// The `Last-Modified` header (RFC 7826 §18.27): when the description or the media changed last.
    LastModified
);

/// Which version of a resource an answer is about (RFC 7826 §16.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    pub(super) tag: Option<MessageTag>,
    pub(super) last_modified: Option<LastModified>,
}

impl Validators {
    /// Nothing is known about the version.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same with the tag of the version.
    #[must_use]
    pub fn with_tag(mut self, tag: MessageTag) -> Self {
        self.tag = Some(tag);
        self
    }

    /// The same with the time of the last change.
    #[must_use]
    pub const fn with_last_modified(mut self, at: Date) -> Self {
        self.last_modified = Some(LastModified(at));
        self
    }
}

/// What kind of request the conditions are in, as far as it matters to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Describe,
    Setup,
    Query,
}

/// The conditions of a request. The server compares them with the [`Validators`] of a successful answer
/// and sends 304 or 412 in its place where RFC 7826 wants that, so a host does not have to look at them.
/// One that prepares a stream may, to save itself the work: [`unmet`](Self::unmet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conditions {
    purpose: Purpose,
    if_match: Option<IfMatch>,
    if_none_match: Option<IfNoneMatch>,
    if_modified_since: Option<IfModifiedSince>,
}

impl Conditions {
    /// `None` for `If-Match` beside `If-None-Match`, which §18.26 calls illegal. An `If-Match` that the
    /// method does not have (§18) says nothing.
    pub(super) fn new(
        purpose: Purpose,
        if_match: Option<IfMatch>,
        if_none_match: Option<IfNoneMatch>,
        if_modified_since: Option<IfModifiedSince>,
    ) -> Option<Self> {
        if if_match.is_some() && if_none_match.is_some() {
            return None;
        }
        Some(Self {
            purpose,
            if_match: if_match.filter(|_| purpose == Purpose::Setup),
            if_none_match,
            if_modified_since,
        })
    }

    /// Whether the request has no condition.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.if_match.is_none() && self.if_none_match.is_none() && self.if_modified_since.is_none()
    }

    /// The versions a SETUP is for.
    #[must_use]
    pub const fn if_match(&self) -> Option<&IfMatch> {
        self.if_match.as_ref()
    }

    /// The versions the client has.
    #[must_use]
    pub const fn if_none_match(&self) -> Option<&IfNoneMatch> {
        self.if_none_match.as_ref()
    }

    /// Up to when the client knows of every change. In a GET_PARAMETER it is the host's to decide what it is
    /// worth alone: the table of §18 allows it there, and §18.25 gives it a meaning for DESCRIBE and SETUP
    /// only, so the engine refuses nothing for it.
    #[must_use]
    pub const fn if_modified_since(&self) -> Option<IfModifiedSince> {
        self.if_modified_since
    }

    /// What the request is answered with if the resource is as `current` says: 412 (Precondition Failed),
    /// 304 (Not Modified), or `None` when it is to be carried out.
    #[must_use]
    pub fn unmet(&self, current: &Validators) -> Option<StatusCode> {
        let is_current = |tags: Option<&[MessageTag]>,
                          matches: fn(&MessageTag, &MessageTag) -> bool| {
            tags.is_none_or(|tags| {
                let current = current.tag.as_ref();
                current.is_some_and(|current| tags.iter().any(|tag| matches(tag, current)))
            })
        };
        if let Some(wanted) = &self.if_match
            && !is_current(wanted.tags(), MessageTag::matches_strongly)
        {
            return Some(StatusCode::PreconditionFailed);
        }
        // Without a date nobody knows whether it was modified, and only the full answer is always right.
        let is_unmodified = self.if_modified_since.map(|since| {
            current
                .last_modified
                .is_some_and(|modified| modified.0 <= since.0)
        });
        let Some(known) = &self.if_none_match else {
            let is_refused = is_unmodified == Some(true) && self.purpose != Purpose::Query;
            return is_refused.then_some(StatusCode::NotModified);
        };
        // §16.1.3 has the weak comparison for the retrieval of a whole body only.
        let is_known = match self.purpose {
            Purpose::Describe => is_current(known.tags(), MessageTag::matches_weakly),
            Purpose::Setup | Purpose::Query => {
                is_current(known.tags(), MessageTag::matches_strongly)
            }
        };
        if !is_known || is_unmodified == Some(false) {
            return None;
        }
        Some(match self.purpose {
            Purpose::Describe => StatusCode::NotModified,
            Purpose::Setup | Purpose::Query => StatusCode::PreconditionFailed,
        })
    }
}
