//! The subtitle renditions a program's teletext pages declare: their `NAME`,
//! `AUTOSELECT` and playlist URI are derived here, once, from the pages.

use media_plane::segmenter::subtitle::TeletextPage;

use super::SubtitleRenditionDecl;

/// Prefix of the relative URI of a subtitle media playlist.
pub const SUBTITLE_PLAYLIST_PREFIX: &str = "subs-";

/// Extension of the relative URI of a subtitle media playlist.
pub const SUBTITLE_PLAYLIST_EXTENSION: &str = ".m3u8";

/// Suffix of the `NAME` of a hearing-impaired page.
const HEARING_IMPAIRED_SUFFIX: &str = " (SDH)";

impl SubtitleRenditionDecl {
    /// Relative URI of the media playlist of subtitle `slot`.
    #[must_use]
    pub fn playlist_uri(slot: usize) -> String {
        format!("{SUBTITLE_PLAYLIST_PREFIX}{slot}{SUBTITLE_PLAYLIST_EXTENSION}")
    }

    /// The rendition declarations for `pages`, one per page in slot order:
    /// `NAME` is the language (with ` (SDH)` for a hearing-impaired page), plus
    /// the page number where two pages would otherwise share it; only the
    /// first page of a repeated name is `AUTOSELECT`.
    #[must_use]
    pub fn for_pages(pages: &[TeletextPage]) -> Vec<Self> {
        let base: Vec<String> = pages
            .iter()
            .map(|page| {
                let suffix = if page.hearing_impaired {
                    HEARING_IMPAIRED_SUFFIX
                } else {
                    ""
                };
                format!("{}{suffix}", page.language)
            })
            .collect();
        pages
            .iter()
            .enumerate()
            .map(|(slot, page)| {
                let clash = base.iter().filter(|name| **name == base[slot]).count() > 1;
                let name = if clash {
                    format!("{} {}", base[slot], page.number())
                } else {
                    base[slot].clone()
                };
                let mut decl = Self::new(name, page.language.clone(), Self::playlist_uri(slot));
                decl.hearing_impaired = page.hearing_impaired;
                decl.autoselect = !base[..slot].contains(&base[slot]);
                decl
            })
            .collect()
    }
}
