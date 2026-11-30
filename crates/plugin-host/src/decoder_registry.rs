//! Which decoder handles which file.
//!
//! A decoder's manifest lists the file extensions it handles. For a file, the
//! decoders that list its extension are probed first; only if none of them
//! accepts the file are the others probed. The best answer wins. Between
//! equal answers the listener's preference decides, and without one a decoder
//! bundled with the player is preferred over an installed one.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::catalog::{Origin, ValidatedPlugin};
use crate::decoder::ProbeMatch;

/// A decoder plugin as far as choosing one is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredDecoder {
    pub id: String,
    pub origin: Origin,
    /// Lowercase, without the dot.
    pub extensions: Vec<String>,
    pub media_types: Vec<String>,
    /// Display names of the formats it decodes.
    pub formats: Vec<String>,
}

impl RegisteredDecoder {
    /// The registration for a validated plugin, or `None` when the plugin is
    /// not a decoder.
    pub fn of(plugin: &ValidatedPlugin, origin: Origin) -> Option<Self> {
        let section = plugin.manifest.decoder.as_ref()?;
        Some(Self {
            id: plugin.manifest.id.clone(),
            origin,
            extensions: section.extensions.clone(),
            media_types: section.media_types.clone(),
            formats: section
                .formats
                .iter()
                .map(|format| format.name.clone())
                .collect(),
        })
    }
}

/// The decoders available, and the listener's say over them.
#[derive(Debug, Clone, Default)]
pub struct DecoderRegistry {
    decoders: Vec<RegisteredDecoder>,
    disabled: HashSet<String>,
    /// Plugin ids, most preferred first.
    preference: Vec<String>,
}

fn rank(answer: ProbeMatch) -> u8 {
    match answer {
        ProbeMatch::No => 0,
        ProbeMatch::Possible => 1,
        ProbeMatch::Certain => 2,
    }
}

impl DecoderRegistry {
    pub fn new(decoders: Vec<RegisteredDecoder>) -> Self {
        Self {
            decoders,
            disabled: HashSet::new(),
            preference: Vec::new(),
        }
    }

    /// Enables or disables a decoder. A disabled decoder is never chosen and
    /// its extensions are not listed.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        if enabled {
            self.disabled.remove(id);
        } else {
            self.disabled.insert(id.to_owned());
        }
    }

    /// Sets the listener's preference: plugin ids, most preferred first.
    pub fn set_preference(&mut self, ids: Vec<String>) {
        self.preference = ids;
    }

    fn enabled(&self) -> impl Iterator<Item = &RegisteredDecoder> {
        self.decoders
            .iter()
            .filter(|decoder| !self.disabled.contains(&decoder.id))
    }

    /// The extensions the enabled decoders handle, each with the names of the
    /// formats of the decoders that list it.
    pub fn supported_extensions(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut supported: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for decoder in self.enabled() {
            for extension in &decoder.extensions {
                supported
                    .entry(extension.clone())
                    .or_default()
                    .extend(decoder.formats.iter().cloned());
            }
        }
        supported
    }

    /// Position in the order ties are broken by: the listener's preference
    /// first, then bundled before installed, then by id so that the choice
    /// does not depend on the order plugins were found in.
    fn tie_break(&self, decoder: &RegisteredDecoder) -> (usize, u8, String) {
        let preferred = self
            .preference
            .iter()
            .position(|id| *id == decoder.id)
            .unwrap_or(usize::MAX);
        let origin = match decoder.origin {
            Origin::Bundled => 0,
            Origin::Installed => 1,
        };
        (preferred, origin, decoder.id.clone())
    }

    fn best<'a>(
        &self,
        candidates: impl Iterator<Item = &'a RegisteredDecoder>,
        probe: &mut dyn FnMut(&RegisteredDecoder) -> ProbeMatch,
    ) -> Option<&'a RegisteredDecoder> {
        candidates
            .map(|decoder| (rank(probe(decoder)), decoder))
            .filter(|(answer, _)| *answer > 0)
            .min_by_key(|(answer, decoder)| (std::cmp::Reverse(*answer), self.tie_break(decoder)))
            .map(|(_, decoder)| decoder)
    }

    /// Chooses the decoder for a file with `extension`. `probe` asks a decoder
    /// whether it accepts the file.
    pub fn choose(
        &self,
        extension: Option<&str>,
        mut probe: impl FnMut(&RegisteredDecoder) -> ProbeMatch,
    ) -> Option<&RegisteredDecoder> {
        let lists = |decoder: &&RegisteredDecoder| {
            extension.is_some_and(|extension| {
                decoder
                    .extensions
                    .iter()
                    .any(|listed| listed.eq_ignore_ascii_case(extension))
            })
        };
        self.best(self.enabled().filter(lists), &mut probe)
            .or_else(|| self.best(self.enabled().filter(|decoder| !lists(decoder)), &mut probe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoder(id: &str, origin: Origin, extensions: &[&str]) -> RegisteredDecoder {
        RegisteredDecoder {
            id: id.to_owned(),
            origin,
            extensions: extensions
                .iter()
                .map(|extension| (*extension).to_owned())
                .collect(),
            media_types: Vec::new(),
            formats: vec![format!("{id} format")],
        }
    }

    fn chosen(
        registry: &DecoderRegistry,
        extension: Option<&str>,
        answers: &[(&str, ProbeMatch)],
    ) -> Option<String> {
        registry
            .choose(extension, |decoder| {
                answers
                    .iter()
                    .find(|(id, _)| *id == decoder.id)
                    .map_or(ProbeMatch::No, |(_, answer)| *answer)
            })
            .map(|decoder| decoder.id.clone())
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn decoder_that_lists_the_extension_and_accepts_the_file_is_chosen() {
        let registry = DecoderRegistry::new(vec![
            decoder("flac", Origin::Bundled, &["flac"]),
            decoder("mp3", Origin::Bundled, &["mp3"]),
        ]);

        assert_eq!(
            chosen(&registry, Some("mp3"), &[("mp3", ProbeMatch::Certain)]),
            Some("mp3".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn extension_is_matched_without_regard_to_case() {
        let registry = DecoderRegistry::new(vec![decoder("flac", Origin::Bundled, &["flac"])]);

        assert_eq!(
            chosen(&registry, Some("FLAC"), &[("flac", ProbeMatch::Certain)]),
            Some("flac".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn decoder_answering_certain_wins_over_one_answering_possible() {
        let registry = DecoderRegistry::new(vec![
            decoder("a", Origin::Bundled, &["ogg"]),
            decoder("b", Origin::Installed, &["ogg"]),
        ]);

        assert_eq!(
            chosen(
                &registry,
                Some("ogg"),
                &[("a", ProbeMatch::Possible), ("b", ProbeMatch::Certain)]
            ),
            Some("b".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn between_equal_answers_the_bundled_decoder_is_chosen() {
        let registry = DecoderRegistry::new(vec![
            decoder("installed", Origin::Installed, &["ogg"]),
            decoder("bundled", Origin::Bundled, &["ogg"]),
        ]);

        assert_eq!(
            chosen(
                &registry,
                Some("ogg"),
                &[
                    ("installed", ProbeMatch::Certain),
                    ("bundled", ProbeMatch::Certain)
                ]
            ),
            Some("bundled".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn between_equal_answers_the_listeners_preference_overrides_bundled_first() {
        let mut registry = DecoderRegistry::new(vec![
            decoder("installed", Origin::Installed, &["ogg"]),
            decoder("bundled", Origin::Bundled, &["ogg"]),
        ]);
        registry.set_preference(vec!["installed".into()]);

        assert_eq!(
            chosen(
                &registry,
                Some("ogg"),
                &[
                    ("installed", ProbeMatch::Certain),
                    ("bundled", ProbeMatch::Certain)
                ]
            ),
            Some("installed".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn better_answer_wins_over_the_listeners_preference() {
        let mut registry = DecoderRegistry::new(vec![
            decoder("a", Origin::Bundled, &["ogg"]),
            decoder("b", Origin::Bundled, &["ogg"]),
        ]);
        registry.set_preference(vec!["a".into()]);

        assert_eq!(
            chosen(
                &registry,
                Some("ogg"),
                &[("a", ProbeMatch::Possible), ("b", ProbeMatch::Certain)]
            ),
            Some("b".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn decoder_listing_the_extension_wins_over_a_better_answer_from_one_that_does_not() {
        let registry = DecoderRegistry::new(vec![
            decoder("lists", Origin::Installed, &["dat"]),
            decoder("other", Origin::Bundled, &["bin"]),
        ]);

        assert_eq!(
            chosen(
                &registry,
                Some("dat"),
                &[
                    ("lists", ProbeMatch::Possible),
                    ("other", ProbeMatch::Certain)
                ]
            ),
            Some("lists".into())
        );
    }

    // nornheim: SOFT-9/AC10
    #[test]
    fn file_whose_extension_no_decoder_lists_goes_to_the_decoder_whose_probe_accepts_it() {
        let registry = DecoderRegistry::new(vec![
            decoder("flac", Origin::Bundled, &["flac"]),
            decoder("mp3", Origin::Bundled, &["mp3"]),
        ]);

        assert_eq!(
            chosen(&registry, Some("bin"), &[("flac", ProbeMatch::Certain)]),
            Some("flac".into())
        );
    }

    // nornheim: SOFT-9/AC2
    #[test]
    fn file_rejected_by_the_decoder_listing_its_extension_goes_to_another_that_accepts_it() {
        let registry = DecoderRegistry::new(vec![
            decoder("flac", Origin::Bundled, &["flac"]),
            decoder("mp3", Origin::Bundled, &["mp3"]),
        ]);

        assert_eq!(
            chosen(&registry, Some("flac"), &[("mp3", ProbeMatch::Possible)]),
            Some("mp3".into())
        );
    }

    // nornheim: SOFT-9/AC10
    #[test]
    fn file_without_an_extension_goes_to_the_decoder_whose_probe_accepts_it() {
        let registry = DecoderRegistry::new(vec![decoder("flac", Origin::Bundled, &["flac"])]);

        assert_eq!(
            chosen(&registry, None, &[("flac", ProbeMatch::Certain)]),
            Some("flac".into())
        );
    }

    // nornheim: SOFT-9
    #[test]
    fn file_no_decoder_accepts_gets_no_decoder() {
        let registry = DecoderRegistry::new(vec![decoder("flac", Origin::Bundled, &["flac"])]);

        assert_eq!(chosen(&registry, Some("flac"), &[]), None);
    }

    // nornheim: SOFT-9
    #[test]
    fn disabled_decoder_is_passed_over_for_an_enabled_one() {
        let mut registry = DecoderRegistry::new(vec![
            decoder("a", Origin::Bundled, &["ogg"]),
            decoder("b", Origin::Installed, &["ogg"]),
        ]);
        registry.set_enabled("a", false);

        assert_eq!(
            chosen(
                &registry,
                Some("ogg"),
                &[("a", ProbeMatch::Certain), ("b", ProbeMatch::Certain)]
            ),
            Some("b".into())
        );
    }

    // nornheim: SOFT-9/AC5
    #[test]
    fn supported_extensions_list_each_extension_with_its_format_names() {
        let registry = DecoderRegistry::new(vec![
            decoder("flac", Origin::Bundled, &["flac", "fla"]),
            decoder("mp3", Origin::Bundled, &["mp3"]),
        ]);

        let supported: Vec<(String, Vec<String>)> = registry
            .supported_extensions()
            .into_iter()
            .map(|(extension, formats)| (extension, formats.into_iter().collect()))
            .collect();

        assert_eq!(
            supported,
            [
                ("fla".to_owned(), vec!["flac format".to_owned()]),
                ("flac".to_owned(), vec!["flac format".to_owned()]),
                ("mp3".to_owned(), vec!["mp3 format".to_owned()]),
            ]
        );
    }

    // nornheim: SOFT-9/AC5
    #[test]
    fn supported_extensions_leave_out_those_of_a_disabled_decoder() {
        let mut registry = DecoderRegistry::new(vec![
            decoder("flac", Origin::Bundled, &["flac"]),
            decoder("mp3", Origin::Bundled, &["mp3"]),
        ]);
        registry.set_enabled("mp3", false);

        let extensions: Vec<String> = registry.supported_extensions().into_keys().collect();

        assert_eq!(extensions, ["flac"]);
    }

    // nornheim: SOFT-9/AC5
    #[test]
    fn re_enabled_decoder_has_its_extensions_listed_again() {
        let mut registry = DecoderRegistry::new(vec![decoder("mp3", Origin::Bundled, &["mp3"])]);
        registry.set_enabled("mp3", false);
        registry.set_enabled("mp3", true);

        let extensions: Vec<String> = registry.supported_extensions().into_keys().collect();

        assert_eq!(extensions, ["mp3"]);
    }
}
