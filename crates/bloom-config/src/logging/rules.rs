//! Which log lines are kept. The rule text is Qt's (`category.level=bool`, last match wins), so a
//! saved `settings.logging.qt_rules` keeps working.

use log::Level;

text_enum! {
    /// How much Bloom logs: `settings.logging.level`.
    LogLevel, default Info {
        Quiet = "quiet" | "warn" | "warning",
        Info = "info",
        Debug = "debug" | "verbose",
    }
}

/// The rules each level starts from. Info keeps routine cache and view-model noise out.
pub fn default_rules(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => "*.debug=true\n*.info=true",
        LogLevel::Quiet => "*.debug=false\n*.info=false",
        LogLevel::Info => "*.debug=false\n*.info=true\n*.warning=true\n*.critical=true\n\
            bloom.imagecache.debug=false\nbloom.imagecache.info=false\n\
            bloom.librarycache.debug=false\nbloom.librarycache.info=false\n\
            bloom.cache.debug=false\nbloom.cache.info=false\n\
            bloom.viewmodels.debug=false\nbloom.viewmodels.info=false\n\
            bloom.library.debug=false\nbloom.library.info=false\n\
            bloom.auth.debug=false\nbloom.discovery.debug=false\nbloom.config.debug=false\nbloom.ui.debug=false\n\
            bloom.playback.debug=false\nbloom.playback.ipc.debug=false\nbloom.playback.trickplay.debug=false\n\
            bloom.playback.trace.debug=false\nbloom.playback.trace.info=false\n\
            bloom.playback.displaytrace.debug=false\nbloom.playback.backend.*.debug=false\n\
            bloom.ui.scenegraph.debug=false\nbloom.gpu.trim.debug=false\nbloom.mediaSegments.debug=false\n\
            jellyfin.network.debug=false\nbloom.test.debug=false",
    }
}

#[derive(Clone, Debug)]
pub struct Rules { minimum: Level, foreign_minimum: Level, list: Vec<Rule> }

#[derive(Clone, Debug)]
struct Rule { pattern: Pattern, level: Option<Level>, on: bool, from_user: bool }

#[derive(Clone, Debug)]
enum Pattern { Exact(String), Prefix(String), Suffix(String), Contains(String) }

impl Rules {
    pub fn new(level: LogLevel, extra: &str) -> Self {
        let parse = |text: &str, from_user| text.lines().filter_map(|line| Rule::parse(line, from_user)).collect::<Vec<_>>();
        let mut list = parse(default_rules(level), false);
        list.extend(parse(extra, true));
        let (minimum, foreign_minimum) = match level {
            LogLevel::Quiet => (Level::Warn, Level::Warn),
            LogLevel::Info => (Level::Info, Level::Warn),
            LogLevel::Debug => (Level::Debug, Level::Info),
        };
        Self { minimum, foreign_minimum, list }
    }

    /// The most detailed level any line can have, for `log::set_max_level`.
    pub fn minimum(&self) -> Level { self.minimum }

    pub fn allows(&self, target: &str, level: Level) -> bool {
        // Qt had no finer level than debug.
        let level = level.min(Level::Debug);
        if level > self.minimum { return false; }
        let hit = self.list.iter().rev().find(|rule| rule.level.is_none_or(|at| at == level) && rule.pattern.matches(target));
        // Bloom's own rules know nothing of a library's chatter, which Qt never showed.
        let foreign = !["bloom", "jellyfin"].iter().any(|own| target.starts_with(own));
        if foreign && !hit.is_some_and(|rule| rule.from_user) { return level <= self.foreign_minimum; }
        hit.is_none_or(|rule| rule.on)
    }
}

impl Rule {
    fn parse(line: &str, from_user: bool) -> Option<Self> {
        let (name, value) = line.trim().split_once('=')?;
        let on = match value.trim().to_ascii_lowercase().as_str() { "true" => true, "false" => false, _ => return None };
        let name = name.trim();
        let (name, level) = [(".debug", Level::Debug), (".info", Level::Info), (".warning", Level::Warn), (".critical", Level::Error)]
            .into_iter().find_map(|(suffix, level)| Some((name.strip_suffix(suffix)?, Some(level)))).unwrap_or((name, None));
        let pattern = match (name.strip_prefix('*'), name.strip_suffix('*')) {
            (Some(_), Some(_)) => Pattern::Contains(name.trim_matches('*').to_owned()),
            (Some(rest), None) => Pattern::Suffix(rest.to_owned()),
            (None, Some(rest)) => Pattern::Prefix(rest.to_owned()),
            (None, None) => Pattern::Exact(name.to_owned()),
        };
        Some(Self { pattern, level, on, from_user })
    }
}

impl Pattern {
    fn matches(&self, target: &str) -> bool {
        match self {
            Self::Exact(name) => target == name,
            Self::Prefix(name) => target.starts_with(name.as_str()),
            Self::Suffix(name) => target.ends_with(name.as_str()),
            Self::Contains(name) => target.contains(name.as_str()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_from_string_recognizes_aliases() {
        for (text, level) in [
            ("info", LogLevel::Info), ("INFO", LogLevel::Info), ("debug", LogLevel::Debug), ("verbose", LogLevel::Debug),
            ("quiet", LogLevel::Quiet), ("unknown", LogLevel::Info),
        ] { assert_eq!(LogLevel::or_default(text), level, "{text}"); }
    }

    #[test]
    fn default_info_rules_silence_image_cache() {
        let rules = default_rules(LogLevel::Info);
        for rule in ["bloom.imagecache.debug=false", "bloom.imagecache.info=false", "bloom.viewmodels.info=false", "*.info=true", "*.warning=true", "*.critical=true"] {
            assert!(rules.lines().any(|line| line == rule), "{rule}");
        }
        assert!(!rules.contains("bloom.imagecache.debug=true"));
    }

    #[test]
    fn default_debug_and_quiet_rules() {
        assert_eq!(default_rules(LogLevel::Debug), "*.debug=true\n*.info=true");
        assert_eq!(default_rules(LogLevel::Quiet), "*.debug=false\n*.info=false");
    }

    #[test]
    fn rules_decide_lines() {
        let info = Rules::new(LogLevel::Info, "");
        assert!(info.allows("bloom.auth", Level::Info) && !info.allows("bloom.auth", Level::Debug));
        assert!(!info.allows("bloom.imagecache", Level::Info) && info.allows("bloom.imagecache", Level::Warn));
        assert!(!info.allows("bloom.playback.backend.linux.libmpv", Level::Debug));
        assert!(!info.allows("wgpu_core::device", Level::Info) && info.allows("wgpu_core::device", Level::Warn));

        let quiet = Rules::new(LogLevel::Quiet, "");
        assert!(!quiet.allows("bloom.auth", Level::Info) && quiet.allows("bloom.auth", Level::Error));

        let debug = Rules::new(LogLevel::Debug, "");
        assert!(debug.allows("bloom.imagecache", Level::Debug) && !debug.allows("zbus", Level::Debug) && debug.allows("zbus", Level::Info));
    }

    #[test]
    fn extra_rules_win_and_bad_lines_are_ignored() {
        let rules = Rules::new(LogLevel::Info, "bloom.imagecache.info=true\nnonsense\nbloom.auth=false\n *.network.info = false\nzbus.info=true");
        assert!(rules.allows("bloom.imagecache", Level::Info));
        assert!(!rules.allows("bloom.auth", Level::Error));
        assert!(!rules.allows("jellyfin.network", Level::Info));
        assert!(rules.allows("zbus", Level::Info));
    }
}
