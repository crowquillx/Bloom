//! The languages offered for default tracks, stored as ISO 639-2/B codes.

/// Label and stored code, in the order the settings list them.
pub const TRACK_LANGUAGES: [(&str, &str); 25] = [
    ("English", "eng"), ("Japanese", "jpn"), ("Spanish", "spa"), ("French", "fre"), ("German", "ger"),
    ("Italian", "ita"), ("Portuguese", "por"), ("Russian", "rus"), ("Chinese", "chi"), ("Korean", "kor"),
    ("Arabic", "ara"), ("Hindi", "hin"), ("Dutch", "dut"), ("Swedish", "swe"), ("Norwegian", "nor"),
    ("Danish", "dan"), ("Finnish", "fin"), ("Polish", "pol"), ("Turkish", "tur"), ("Czech", "cze"),
    ("Greek", "gre"), ("Hebrew", "heb"), ("Indonesian", "ind"), ("Thai", "tha"), ("Vietnamese", "vie"),
];

const ALIASES: [(&str, &str); 31] = [
    ("en", "eng"), ("ja", "jpn"), ("es", "spa"), ("fr", "fre"), ("fra", "fre"), ("de", "ger"), ("deu", "ger"),
    ("it", "ita"), ("pt", "por"), ("ru", "rus"), ("zh", "chi"), ("zho", "chi"), ("ko", "kor"), ("ar", "ara"),
    ("hi", "hin"), ("nl", "dut"), ("nld", "dut"), ("sv", "swe"), ("no", "nor"), ("da", "dan"), ("fi", "fin"),
    ("pl", "pol"), ("tr", "tur"), ("cs", "cze"), ("ces", "cze"), ("el", "gre"), ("ell", "gre"), ("he", "heb"),
    ("id", "ind"), ("th", "tha"), ("vi", "vie"),
];

/// The offered code for a language in any common spelling.
pub fn track_language(text: &str) -> Option<&'static str> {
    let text = text.trim();
    let code = ALIASES.iter().find(|(alias, _)| text.eq_ignore_ascii_case(alias)).map_or(text, |(_, code)| code);
    TRACK_LANGUAGES.iter().map(|(_, known)| *known).find(|known| code.eq_ignore_ascii_case(known))
}
