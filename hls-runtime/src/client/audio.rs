//! The choice of the audio rendition of a master playlist: on its own while the mode is automatic,
//! or the host's choice, remembered by name and language across a variant switch, until the variant
//! changes again.

use alloc::string::String;
use alloc::vec::Vec;

use url::Url;

use super::output::{MasterSelection, RenditionInfo};

/// Whether the audio rendition is picked by the master's flags and the preferred language, or by
/// the host (`None` stops separate audio).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AudioMode {
    /// Picked from the master playlist: the preferred language, else `DEFAULT`, else a rendition
    /// with a URL of its own.
    Auto,
    /// The host's choice by candidate index, or none.
    Manual(Option<usize>),
}

/// The audio rendition the session plays: its index among the candidates, the rendition, and the
/// playlist URL of its own (absent when the rendition is carried in the variant's segments or is
/// the variant's own playlist).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioRendition {
    /// Index among [`MasterSelection::audio_candidates`].
    pub index: usize,
    /// The rendition's declaration.
    pub rendition: RenditionInfo,
    /// The playlist to play beside the variant, if the rendition has one of its own.
    pub url: Option<Url>,
}

/// The active audio choice: the mode, the preferred language and the active rendition.
#[derive(Debug, Clone)]
pub struct AudioChoice {
    auto_select: bool,
    mode: AudioMode,
    preferred_language: Option<String>,
    active: Option<AudioRendition>,
    pending: Option<Option<usize>>,
}

impl AudioChoice {
    /// An automatic choice (`auto_select`) that prefers `preferred_language` among the renditions
    /// a master playlist marks `AUTOSELECT` or `DEFAULT`.
    #[must_use]
    pub fn new(auto_select: bool, preferred_language: Option<String>) -> Self {
        Self {
            auto_select,
            mode: if auto_select {
                AudioMode::Auto
            } else {
                AudioMode::Manual(None)
            },
            preferred_language,
            active: None,
            pending: None,
        }
    }

    /// The mode: automatic or the host's choice.
    #[must_use]
    pub fn mode(&self) -> AudioMode {
        self.mode
    }

    /// The active rendition, if one is played.
    #[must_use]
    pub fn active(&self) -> Option<&AudioRendition> {
        self.active.as_ref()
    }

    /// The host's choice: `Some(index)` among the candidates of `master`, or `None` for no
    /// separate audio. `false` when `master` has no such candidate (or none at all).
    #[must_use]
    pub fn select(&mut self, master: &MasterSelection, choice: Option<usize>) -> bool {
        let candidates = master.audio_candidates();
        if choice.is_some_and(|index| index >= candidates.len()) {
            return false;
        }
        self.mode = AudioMode::Manual(choice);
        self.pending = Some(choice);
        true
    }

    /// The rendition to play for `master` in the current mode, and its playlist URL when it has
    /// one of its own. The active rendition is updated to it.
    #[must_use]
    pub fn choose(&mut self, master: &MasterSelection) -> Option<AudioRendition> {
        let candidates: Vec<RenditionInfo> =
            master.audio_candidates().into_iter().cloned().collect();
        let target = if let Some(choice) = self.pending.take() {
            choice.filter(|index| *index < candidates.len())
        } else {
            match self.mode {
                AudioMode::Auto => self.auto_pick(&candidates),
                AudioMode::Manual(None) => None,
                AudioMode::Manual(Some(_)) => self
                    .active
                    .as_ref()
                    .and_then(|old| {
                        candidates.iter().position(|r| {
                            r.name == old.rendition.name && r.language == old.rendition.language
                        })
                    })
                    .or_else(|| {
                        self.auto_select
                            .then(|| self.auto_pick(&candidates))
                            .flatten()
                    }),
            }
        };
        let chosen = target.and_then(|index| {
            let rendition = candidates.get(index)?.clone();
            let main_url = master.chosen_variant().and_then(|v| v.uri.as_ref());
            let url = rendition
                .url
                .as_deref()
                .filter(|u| Some(*u) != main_url.map(Url::as_str))
                .and_then(|u| Url::parse(u).ok());
            Some(AudioRendition {
                index,
                rendition,
                url,
            })
        });
        self.active = chosen.clone();
        chosen
    }

    fn auto_pick(&self, candidates: &[RenditionInfo]) -> Option<usize> {
        if let Some(pref) = self.preferred_language.as_deref()
            && let Some(index) = candidates.iter().position(|r| {
                (r.autoselect || r.default)
                    && r.language
                        .as_deref()
                        .is_some_and(|language| language_matches(pref, language))
            })
        {
            return Some(index);
        }
        candidates
            .iter()
            .position(|r| r.default)
            .or_else(|| candidates.iter().position(|r| r.url.is_some()))
    }
}

fn language_matches(preferred: &str, language: &str) -> bool {
    broadcast_common::lang::language_matches(preferred, language)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::output::VariantInfo;
    use broadcast_hls::MediaType;

    fn rendition(name: &str, language: &str, default: bool, url: Option<&str>) -> RenditionInfo {
        let mut r = RenditionInfo::new(MediaType::Audio, "a".to_string(), name.to_string())
            .with_language(language.to_string())
            .with_autoselect(true)
            .with_default(default);
        if let Some(url) = url {
            r = r.with_url(url.to_string());
        }
        r
    }

    fn master(variant: &str, renditions: Vec<RenditionInfo>) -> MasterSelection {
        let v = VariantInfo::new(Some(url::Url::parse(variant).unwrap()), 100_000)
            .with_audio_group("a".to_string());
        MasterSelection {
            variants: vec![v.clone()],
            chosen: 0,
            variant: v.variant,
            renditions,
        }
    }

    #[test]
    fn automatic_choice_takes_the_preferred_language_among_the_autoselected() {
        let m = master(
            "http://x/v.m3u8",
            vec![
                rendition("English", "en", true, Some("http://x/en.m3u8")),
                rendition("Deutsch", "de", false, Some("http://x/de.m3u8")),
            ],
        );
        let mut choice = AudioChoice::new(true, Some("de".to_string()));
        let picked = choice.choose(&m).expect("a rendition");
        assert_eq!(picked.index, 1);
        assert_eq!(picked.rendition.name, "Deutsch");
        assert_eq!(picked.url.unwrap().as_str(), "http://x/de.m3u8");
        assert_eq!(choice.mode(), AudioMode::Auto);
    }

    #[test]
    fn automatic_choice_falls_back_to_default_then_a_rendition_with_its_own_url() {
        let m = master(
            "http://x/v.m3u8",
            vec![
                rendition("Muxed", "en", false, None),
                rendition("Other", "fr", false, Some("http://x/fr.m3u8")),
            ],
        );
        let mut choice = AudioChoice::new(true, None);
        assert_eq!(choice.choose(&m).map(|r| r.index), Some(1));
        let m = master(
            "http://x/v.m3u8",
            vec![
                rendition("Muxed", "en", false, None),
                rendition("Default", "fr", true, Some("http://x/fr.m3u8")),
            ],
        );
        assert_eq!(choice.choose(&m).map(|r| r.index), Some(1));
    }

    #[test]
    fn a_manual_choice_takes_the_index_it_names_and_none_stops_separate_audio() {
        let m = master(
            "http://x/v.m3u8",
            vec![
                rendition("English", "en", true, Some("http://x/en.m3u8")),
                rendition("Deutsch", "de", false, Some("http://x/de.m3u8")),
            ],
        );
        let mut choice = AudioChoice::new(true, Some("en".to_string()));
        let _ = choice.choose(&m);
        assert!(choice.select(&m, None));
        assert_eq!(choice.choose(&m), None);
        assert!(choice.select(&m, Some(1)));
        let picked = choice.choose(&m).expect("a rendition");
        assert_eq!(picked.index, 1);
        assert!(!choice.select(&m, Some(2)), "no such candidate");
    }

    #[test]
    fn a_manual_choice_follows_its_rendition_across_a_variant_change() {
        let m = master(
            "http://x/v.m3u8",
            vec![
                rendition("English", "en", true, Some("http://x/en.m3u8")),
                rendition("Deutsch", "de", false, None),
            ],
        );
        let mut choice = AudioChoice::new(false, None);
        assert!(choice.select(&m, Some(1)));
        assert_eq!(choice.choose(&m).map(|r| r.index), Some(1));
        let same_rendition = master(
            "http://x/v2.m3u8",
            vec![
                rendition("Other", "fr", false, Some("http://x/fr.m3u8")),
                rendition("Deutsch", "de", false, Some("http://x/de.m3u8")),
            ],
        );
        let picked = choice.choose(&same_rendition).expect("the same rendition");
        assert_eq!(picked.index, 1);
        assert_eq!(picked.rendition.name, "Deutsch");
    }

    #[test]
    fn a_rendition_naming_the_variants_own_playlist_has_no_playlist_of_its_own() {
        let m = master(
            "http://x/v.m3u8",
            vec![rendition("Muxed", "en", true, Some("http://x/v.m3u8"))],
        );
        let mut choice = AudioChoice::new(true, None);
        assert_eq!(choice.choose(&m).map(|r| r.url), Some(None));
    }
}
