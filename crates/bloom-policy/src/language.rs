//! Matching the language tags of streams and settings.

/// How closely two tags that name the same language agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LanguageMatch {
    Exact,
    /// Another region or script: `pt-PT` for `pt-BR`.
    OtherVariant,
}

/// Codes that name the same language, by the ISO 639-2/B code Bloom stores.
#[rustfmt::skip]
const ALIASES: &[(&str, &str)] = &[
    ("en", "eng"), ("ja", "jpn"), ("es", "spa"), ("fr", "fre"), ("fra", "fre"), ("de", "ger"),
    ("deu", "ger"), ("it", "ita"), ("pt", "por"), ("ru", "rus"), ("zh", "chi"), ("zho", "chi"),
    ("ko", "kor"), ("ar", "ara"), ("hi", "hin"), ("nl", "dut"), ("nld", "dut"), ("sv", "swe"),
    ("no", "nor"), ("da", "dan"), ("fi", "fin"), ("pl", "pol"), ("tr", "tur"), ("cs", "cze"),
    ("ces", "cze"), ("el", "gre"), ("ell", "gre"), ("he", "heb"), ("id", "ind"), ("th", "tha"),
    ("vi", "vie"),
];

/// The stored code of a language, or the tag itself in lowercase when Bloom knows no other name
/// for it. A tag with a region is not taken apart: `pt-BR` stays `pt-br`.
pub fn normalize_language(tag: &str) -> String {
    let tag = tag.trim().to_lowercase();
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == tag)
        .map_or(tag, |(_, code)| (*code).to_owned())
}

/// Compares BCP 47 or ISO 639 tags in any case and with either separator. Tags that name no
/// spoken language (`und`, `mul`, `zxx`, `mis`, private use) match nothing, not even themselves.
pub fn match_language(candidate: &str, preferred: &str) -> Option<LanguageMatch> {
    let candidate = candidate.trim().to_lowercase().replace('_', "-");
    let preferred = preferred.trim().to_lowercase().replace('_', "-");
    let (language, variant) = split_tag(&candidate);
    let (wanted, wanted_variant) = split_tag(&preferred);
    if !names_language(language)
        || !names_language(wanted)
        || normalize_language(language) != normalize_language(wanted)
    {
        return None;
    }
    Some(if variant == wanted_variant {
        LanguageMatch::Exact
    } else {
        LanguageMatch::OtherVariant
    })
}

/// Whether the tag names no spoken language, including an empty one.
pub(crate) fn is_undetermined(tag: &str) -> bool {
    match_language(tag, tag).is_none()
}

fn split_tag(tag: &str) -> (&str, &str) {
    tag.split_at(tag.find('-').unwrap_or(tag.len()))
}

fn names_language(primary: &str) -> bool {
    (2..=3).contains(&primary.chars().count()) && !matches!(primary, "und" | "mul" | "zxx" | "mis")
}
