use super::*;
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    fn child(box_type: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(box_type);
        out.extend_from_slice(body);
        out
    }

    fn sinf(children: &[Vec<u8>], trailing: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for item in children {
            body.extend_from_slice(item);
        }
        body.extend_from_slice(trailing);
        child(b"sinf", &body)
    }

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let parsed = ProtectionSchemeInfoBox::parse(bytes).unwrap();
        let mut out = vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        out.truncate(n);
        out
    }

    fn frma() -> Vec<u8> {
        child(b"frma", b"cenc")
    }

    fn schm() -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(b"cenc");
        body.extend_from_slice(&1u32.to_be_bytes());
        child(b"schm", &body)
    }

    #[test]
    fn sinf_keeps_the_wire_order_of_its_typed_children() {
        let bytes = sinf(&[schm(), frma(), child(b"schi", &[])], &[]);
        assert_eq!(round_trip(&bytes), bytes);
    }

    #[test]
    fn sinf_keeps_a_repeated_schm() {
        let bytes = sinf(&[frma(), schm(), schm()], &[]);
        assert_eq!(round_trip(&bytes), bytes);
    }

    #[test]
    fn sinf_keeps_bytes_after_its_last_child() {
        let bytes = sinf(&[frma()], &[0, 0, 0, 0]);
        assert_eq!(round_trip(&bytes), bytes);
    }
