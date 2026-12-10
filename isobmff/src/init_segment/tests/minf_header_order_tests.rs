use super::*;

#[cfg(test)]
mod minf_header_order_tests {
    use super::*;
    use broadcast_core::Serialize;

    fn boxed(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(payload.len() + BOX_HEADER_MIN_SIZE)
            .expect("small box")
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn degraded_minf(bytes: &[u8]) -> (MediaInformationBox, usize) {
        let mut notes = Vec::new();
        let minf = {
            let mut sink = crate::box_support::Notes::new(bytes, 0, true, &mut notes);
            MediaInformationBox::parse_notes(bytes, Some(&mut sink))
        }
        .expect("a tolerant parse");
        (minf, notes.len())
    }

    /// A media header whose typed form cannot hold what the box carries is
    /// kept opaque in its own position, so the `minf` writes back the source
    /// bytes whatever the header's four-CC.
    #[test]
    fn every_media_header_kept_opaque_stays_in_its_position() {
        let dinf = boxed(b"dinf", &[]);
        let stbl = boxed(b"stbl", &[]);
        for fourcc in [b"vmhd", b"smhd", b"nmhd", b"hmhd", b"vvhd", b"sthd"] {
            for payload in [&[0u8, 0][..], &[0u8; 64][..]] {
                let header = boxed(fourcc, payload);
                let body = [dinf.clone(), header, stbl.clone()].concat();
                let minf = boxed(b"minf", &body);
                let (parsed, _) = degraded_minf(&minf);
                assert_eq!(
                    parsed.try_to_bytes().expect("re-emit"),
                    minf,
                    "{} with a {}-byte payload",
                    String::from_utf8_lossy(fourcc),
                    payload.len()
                );
            }
        }
    }
}
