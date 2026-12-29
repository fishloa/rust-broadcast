//! The serde form of a descriptor loop: the typed walk as a sequence, each
//! parse error as `{"parseError": "<Display>"}` so a malformed entry is
//! surfaced, never silently dropped (r03-W13).

use serde::Serialize;

struct Entry<D>(crate::error::Result<D>);

impl<D: Serialize> Serialize for Entry<D> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Ok(d) => d.serialize(s),
            Err(e) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("parseError", &alloc::string::ToString::to_string(e))?;
                m.end()
            }
        }
    }
}

pub(crate) fn serialize_walk<S, D>(
    s: S,
    walk: impl Iterator<Item = crate::error::Result<D>>,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
    D: Serialize,
{
    s.collect_seq(walk.map(Entry))
}
