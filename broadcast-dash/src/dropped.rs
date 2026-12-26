//! What an MPD held that the model does not carry: elements and attributes
//! present in the document and absent from [`crate::Mpd::to_xml`]'s output of
//! it (ISO/IEC 23009-1:2026, Annex B schema).
//!
//! The parser reads what the model holds; anything else an MPD carries is not
//! kept, so writing the model out loses it. [`crate::Mpd::parse_with_dropped`] names
//! each one instead of losing it silently.

use std::collections::BTreeSet;

use broadcast_common::xml::Elem;

use crate::parse::Ns;

/// One name the model does not hold: an element, or an attribute of one.
///
/// `element` is the local name of the element the name was found on (`"MPD"`,
/// `"AdaptationSet"`, `"Viewpoint"`, ...); `attribute` is the local name of
/// the attribute (`"scanType"`), or `None` when it is a child element that is
/// itself reported by its own `Dropped` entry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct Dropped {
    /// The element's local name (`"Viewpoint"`, `"mspr:pro"`, ...).
    pub element: String,
    /// The attribute's local name, when this is an attribute
    /// (`"scanType"`); `None` for an element.
    pub attribute: Option<String>,
}

impl Dropped {
    fn element(name: &str) -> Self {
        Self {
            element: name.to_string(),
            attribute: None,
        }
    }

    fn attribute(element: &str, attribute: &str) -> Self {
        Self {
            element: element.to_string(),
            attribute: Some(attribute.to_string()),
        }
    }
}

fn names(e: &Elem<Ns>, out: &mut BTreeSet<Dropped>) {
    for attr in &e.attrs {
        out.insert(Dropped::attribute(&e.name, &attr.name));
    }
    for child in &e.children {
        out.insert(Dropped::element(&child.name));
    }
    for child in &e.children {
        names(child, out);
    }
}

fn collect(root: &Elem<Ns>) -> BTreeSet<Dropped> {
    let mut out = BTreeSet::new();
    names(root, &mut out);
    out
}

/// The names present in `input` and absent from `written`.
pub(crate) fn diff(input: &Elem<Ns>, written: &Elem<Ns>) -> Vec<Dropped> {
    let have = collect(written);
    collect(input)
        .into_iter()
        .filter(|name| !have.contains(name))
        .collect()
}
