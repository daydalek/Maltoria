//! Persisted scraping policy and the local, cancellable welcome/settings draft.
use std::collections::BTreeMap;

use serde_json::{Value, json};

pub(crate) const COMPLETED: &str = "libraryOnboardingCompleted";
pub(crate) const ENABLED: &str = "libraryMetadataEnabledSources";
pub(crate) const DEFAULT_SOURCE: &str = "libraryMetadataDefaultSource";
pub(crate) const SOURCES: [&str; 5] = ["bangumi", "vndb", "steam", "ymgal", "nextmoe"];
/// Bangumi and 月幕 publish Chinese display text only. VNDB, Steam, and NextMoe
/// carry per-language titles (and, where the API has them, summaries and names).
pub(crate) const CHINESE_ONLY_SOURCES: [&str; 2] = ["bangumi", "ymgal"];

pub(crate) fn chinese_only_source(id: &str) -> bool {
    CHINESE_ONLY_SOURCES.contains(&id)
}

/// Simplified Chinese keeps every source. Other locales list a Chinese-only
/// source only when the saved preference already enables it.
pub(crate) fn listed_sources(
    locale: crate::i18n::Locale,
    persisted_enabled: &[String],
    selected: Option<&str>,
) -> Vec<&'static str> {
    SOURCES
        .into_iter()
        .filter(|id| {
            selected == Some(id)
                || locale == crate::i18n::Locale::ZhHans
                || !chinese_only_source(id)
                || persisted_enabled.iter().any(|source| source == *id)
        })
        .collect()
}
pub(crate) const CATEGORIES: [(&str, &str); 4] = [
    ("basic", "libraryMetadataBasicSource"),
    ("summary", "libraryMetadataSummarySource"),
    ("cover", "libraryMetadataCoverSource"),
    ("characters", "libraryMetadataCharactersSource"),
];

pub(crate) fn source_label(id: &str) -> &str {
    crate::i18n::lookup(crate::i18n::s().maps.source_label, id).unwrap_or(id)
}

pub(crate) fn category_label(id: &str) -> &str {
    let m = &crate::i18n::s().metadata;
    match id {
        "basic" => m.cat_basic,
        "summary" => m.cat_summary,
        "cover" => m.cat_cover,
        "characters" => m.cat_characters_short,
        other => other,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MetadataPreferences {
    pub(crate) default_source: String,
    pub(crate) category_sources: BTreeMap<String, String>,
    pub(crate) enabled_sources: Vec<String>,
}

impl Default for MetadataPreferences {
    fn default() -> Self {
        Self {
            default_source: "bangumi".into(),
            category_sources: BTreeMap::new(),
            enabled_sources: SOURCES.iter().map(|id| (*id).into()).collect(),
        }
    }
}

fn known(source: &str) -> bool {
    SOURCES.iter().any(|id| *id == source)
}

impl MetadataPreferences {
    pub(crate) fn read(values: &Value) -> Self {
        let mut result = Self::default();
        if let Some(source) = values
            .get(DEFAULT_SOURCE)
            .and_then(Value::as_str)
            .filter(|s| known(s))
        {
            result.default_source = source.into();
        }
        for (category, key) in CATEGORIES {
            if let Some(source) = values.get(key).and_then(Value::as_str).filter(|s| known(s)) {
                result
                    .category_sources
                    .insert(category.into(), source.into());
            }
        }
        if let Some(enabled) = values.get(ENABLED).and_then(Value::as_str) {
            // An explicit empty list is intentional, not a request for defaults.
            result.enabled_sources = SOURCES
                .iter()
                .filter(|id| enabled.split(',').any(|part| part.trim() == **id))
                .map(|id| (*id).into())
                .collect();
        }
        result
    }

    /// Default set used when the user has never saved a source list.
    /// Simplified Chinese keeps today's five sources. Every other locale
    /// starts from the multilingual sources only.
    pub(crate) fn implicit(locale: crate::i18n::Locale) -> Self {
        if locale == crate::i18n::Locale::ZhHans {
            return Self::default();
        }
        Self {
            default_source: "vndb".into(),
            category_sources: BTreeMap::new(),
            enabled_sources: SOURCES
                .into_iter()
                .filter(|id| !chinese_only_source(id))
                .map(str::to_owned)
                .collect(),
        }
    }

    pub(crate) fn values(&self) -> Value {
        let mut values = serde_json::Map::new();
        values.insert(DEFAULT_SOURCE.into(), json!(self.default_source));
        values.insert(ENABLED.into(), json!(self.enabled_sources.join(",")));
        for (category, key) in CATEGORIES {
            values.insert(
                key.into(),
                json!(
                    self.category_sources
                        .get(category)
                        .map(String::as_str)
                        .unwrap_or("inherit")
                ),
            );
        }
        Value::Object(values)
    }
}

#[derive(Clone)]
pub(crate) struct Onboarding {
    pub(crate) draft: MetadataPreferences,
    pub(crate) welcome: bool,
    pub(crate) step: usize,
    pub(crate) expanded: bool,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
}

impl Onboarding {
    pub(crate) fn new(draft: MetadataPreferences, welcome: bool) -> Self {
        Self {
            draft,
            welcome,
            step: if welcome { 0 } else { 1 },
            expanded: false,
            saving: false,
            error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strategy_round_trip_preserves_overrides_and_disabled_network_sources() {
        let mut policy = MetadataPreferences::default();
        policy
            .category_sources
            .insert("characters".into(), "vndb".into());
        policy.enabled_sources.clear();
        assert_eq!(MetadataPreferences::read(&policy.values()), policy);
    }

    #[test]
    fn unknown_values_do_not_enable_unknown_providers() {
        let policy = MetadataPreferences::read(&json!({
            DEFAULT_SOURCE: "unknown",
            ENABLED: "unknown,vndb,vndb",
            "libraryMetadataSummarySource": "inherit"
        }));
        assert_eq!(policy.default_source, "bangumi");
        assert_eq!(policy.enabled_sources, ["vndb"]);
        assert!(policy.category_sources.is_empty());
    }

    #[test]
    fn nextmoe_preferences_round_trip_and_respect_existing_choices() {
        assert!(MetadataPreferences::default().enabled_sources.contains(&"nextmoe".into()));
        let policy = MetadataPreferences::read(&json!({
            DEFAULT_SOURCE: "nextmoe",
            ENABLED: "vndb,nextmoe",
            "libraryMetadataCharactersSource": "nextmoe"
        }));
        assert_eq!(MetadataPreferences::read(&policy.values()), policy);
        assert_eq!(policy.default_source, "nextmoe");
        assert_eq!(policy.enabled_sources, ["vndb", "nextmoe"]);
        assert_eq!(MetadataPreferences::read(&json!({ENABLED: "vndb"})).enabled_sources, ["vndb"]);
    }

    #[test]
    fn non_chinese_locales_default_to_multilingual_sources_without_dropping_an_explicit_choice() {
        let chinese = MetadataPreferences::implicit(crate::i18n::Locale::ZhHans);
        assert_eq!(chinese.enabled_sources, ["bangumi", "vndb", "steam", "ymgal", "nextmoe"]);
        assert_eq!(chinese.default_source, "bangumi");
        for locale in [
            crate::i18n::Locale::En,
            crate::i18n::Locale::Ja,
            crate::i18n::Locale::Ko,
            crate::i18n::Locale::Fr,
            crate::i18n::Locale::Es,
            crate::i18n::Locale::It,
            crate::i18n::Locale::De,
            crate::i18n::Locale::Ru,
        ] {
            let implicit = MetadataPreferences::implicit(locale);
            assert_eq!(implicit.enabled_sources, ["vndb", "steam", "nextmoe"]);
            assert_eq!(implicit.default_source, "vndb");
            assert_eq!(
                listed_sources(locale, &implicit.enabled_sources, None),
                ["vndb", "steam", "nextmoe"]
            );
        }
        let kept = ["vndb".into(), "bangumi".into()];
        assert_eq!(
            listed_sources(crate::i18n::Locale::En, &kept, None),
            ["bangumi", "vndb", "steam", "nextmoe"]
        );
        assert_eq!(
            listed_sources(crate::i18n::Locale::ZhHans, &["vndb".into()], None),
            ["bangumi", "vndb", "steam", "ymgal", "nextmoe"]
        );
    }
}
