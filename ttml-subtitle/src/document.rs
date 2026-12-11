//! TTML document structure — W3C TTML2 §3 (element syntax).
//!
//! This module defines the full element tree for a TTML2 document. Each element
//! type captures all attributes listed in its syntax box (see `ttml2-syntax.md` §3)
//! plus any namespace-qualified attributes in the TT Style Namespaces, TT Metadata
//! Namespace, and TT Parameter Namespace.
//!
//! Parsing is a single pass over `quick-xml` `NsReader` events straight into the
//! typed structures (no intermediate document tree); serialization writes
//! `quick_xml::Writer` events. The parsed document is a fully typed Rust
//! structure that does NOT contain the original XML text (no raw-passthrough).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::foreign::{ForeignAttribute, UnknownElement, UnknownNode};
use broadcast_common::xml_chars::WriteRefusal;
use quick_xml::events::BytesDecl;

use crate::pull::{Item, Pull, StartTag};

mod parse;
mod types;
mod write;

use parse::*;
pub use types::*;
use write::*;
pub(crate) use write::{W, collect_namespaces, emit, put_nl, serialize_tt_element};
