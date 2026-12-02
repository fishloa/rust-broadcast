use broadcast_core::Parse;
use dvb_ci::Error;
use dvb_ci::tpdu::{NewTc, ResponseTpdu};

#[test]
fn a_response_status_trailer_without_the_sb_tag_is_an_unexpected_tpdu_tag() {
    let bytes = [0xA0, 0x01, 0x01, 0x00, 0x02, 0x01, 0x00];
    assert_eq!(
        ResponseTpdu::parse(&bytes).unwrap_err(),
        Error::unexpected_tpdu_tag(0x00, 0x80, "R_TPDU SB_tag")
    );
}

#[test]
fn a_new_t_c_with_another_tag_is_an_unexpected_tpdu_tag() {
    let bytes = [0x82, 0x01, 0x01];
    assert_eq!(
        NewTc::parse(&bytes).unwrap_err(),
        Error::unexpected_tpdu_tag(0x82, 0x87, "New_T_C")
    );
}
