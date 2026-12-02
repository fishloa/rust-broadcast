//! The renditions teletext subtitle pages declare: names, autoselect and the
//! playlist URI scheme, derived by the owner.

use broadcast_core::ids::TrackId;
use hls_runtime::server::SubtitleRenditionDecl;
use media_plane::segmenter::subtitle::TeletextPage;

const MAGAZINE: u8 = 8;

fn page(language: &str, hearing_impaired: bool, page: u8) -> TeletextPage {
    TeletextPage {
        source_track: TrackId::new(1),
        language: language.into(),
        hearing_impaired,
        magazine: MAGAZINE,
        page,
    }
}

#[test]
fn page_names_are_unique_and_flag_hearing_impaired() {
    let decls =
        SubtitleRenditionDecl::for_pages(&[page("fr", true, 0x88), page("fr", false, 0x89)]);
    assert_eq!(decls[0].name, "fr (SDH)");
    assert!(decls[0].hearing_impaired);
    assert_eq!(decls[1].name, "fr");
    assert!(!decls[1].hearing_impaired);
    assert_eq!(decls[1].uri, SubtitleRenditionDecl::playlist_uri(1));
    assert_eq!(decls[1].uri, "subs-1.m3u8");

    let clash =
        SubtitleRenditionDecl::for_pages(&[page("fr", false, 0x89), page("fr", false, 0x90)]);
    assert_eq!(clash[0].name, "fr 889");
    assert_eq!(clash[1].name, "fr 890");
}

#[test]
fn a_later_page_repeating_a_name_is_not_autoselect() {
    let decls = SubtitleRenditionDecl::for_pages(&[
        page("fr", false, 0x89),
        page("fr", false, 0x90),
        page("fr", true, 0x91),
    ]);
    assert!(decls[0].autoselect);
    assert!(!decls[1].autoselect);
    assert!(decls[2].autoselect);
}
