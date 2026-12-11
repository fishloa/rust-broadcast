mod elements;
mod helpers;
mod namespaces;

pub(crate) use elements::{parse_style_attributes, serialize_tt_element};
pub(crate) use namespaces::{
    KEY_BINDINGS, KNOWN_FOREIGN_NAMESPACES, W, collect_namespaces, emit, put_nl,
};
