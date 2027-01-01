//! A work identity is not a storage address. Exact names can bridge metadata
//! providers; a similar title can only rank a human-reviewed candidate.
use crate::GameIdentity;
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkMatch {
    Conflict,
    Unrelated,
    Candidate,
    Original,
    Provider,
    Bound,
}
impl WorkMatch {
    pub fn automatic(self) -> bool {
        self >= Self::Original
    }
}
fn name(raw: &str) -> String {
    raw.nfkc()
        .case_fold()
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn real(name: &str) -> bool {
    name.chars().any(char::is_alphanumeric)
}
pub fn classify(a: &GameIdentity, b: &GameIdentity) -> WorkMatch {
    use WorkMatch::*;
    // A match on one provider must not mask disagreement on another.
    if a.account != b.account
        || matches!((&a.steam_app_id, &b.steam_app_id), (Some(x), Some(y)) if x != y)
    {
        return Conflict;
    }
    let mut provider = a
        .steam_app_id
        .as_ref()
        .zip(b.steam_app_id.as_ref())
        .is_some_and(|(x, y)| !x.is_empty() && x == y);
    for (k, v) in &a.bindings {
        if let Some(w) = b.bindings.get(k)
            && !v.trim().is_empty()
            && !w.trim().is_empty()
        {
            if v != w {
                return Conflict;
            }
            provider = true;
        }
    }
    if !a.set_id.is_empty() && a.set_id == b.set_id {
        return if a.install_id == b.install_id && !a.install_id.is_empty() {
            Bound
        } else {
            Conflict
        };
    }
    if provider {
        return Provider;
    }
    let original = |g: &GameIdentity| {
        g.original_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or(Some(g.title.as_str()))
            .map(name)
            .filter(|s| real(s))
    };
    if original(a).zip(original(b)).is_some_and(|(x, y)| x == y) {
        return Original;
    }
    let names = |g: &GameIdentity| {
        [Some(g.title.as_str()), g.original_title.as_deref()]
            .into_iter()
            .flatten()
            .map(name)
            .filter(|s| real(s))
            .collect::<Vec<_>>()
    };
    if names(a).iter().any(|x| {
        names(b).iter().any(|y| {
            x == y
                || (x.chars().count().min(y.chars().count()) >= 4
                    && (x.contains(y) || y.contains(x)))
        })
    }) {
        Candidate
    } else {
        Unrelated
    }
}
pub fn backend_review(a: &str, b: &str) -> bool {
    a != b && (a.starts_with("native:") || b.starts_with("native:"))
}
/// Metadata from different devices may not be collapsed on title alone.
pub fn same_history(a: &GameIdentity, b: &GameIdentity) -> bool {
    classify(a, b) >= WorkMatch::Provider
}
/// Keep evidence across devices, so a title-only history does not conceal a
/// genuine conflict between two IDs in the same scraper namespace.
pub fn compatible_histories<'a>(games: impl IntoIterator<Item = &'a GameIdentity>) -> bool {
    let mut ids = std::collections::BTreeMap::<(bool, &str), &str>::new();
    for g in games {
        for (key, value) in g
            .bindings
            .iter()
            .map(|(k, v)| ((false, k.as_str()), v.as_str()))
            .chain(
                g.steam_app_id
                    .iter()
                    .map(|v| ((true, "launch"), v.as_str())),
            )
        {
            if !value.is_empty() && ids.insert(key, value).is_some_and(|old| old != value) {
                return false;
            }
        }
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_conflicts_outrank_all_positive_evidence() {
        let mut a = GameIdentity {
            original_title: Some(" Ｆｏｒｅｓｔ　の　ガ ".into()),
            ..Default::default()
        };
        let mut b = GameIdentity {
            original_title: Some("forest の ガ".into()),
            ..Default::default()
        };
        a.bindings.insert("vndb".into(), "v1".into());
        b.bindings.insert("bangumi".into(), "b1".into());
        assert_eq!(classify(&a, &b), WorkMatch::Original);
        b.bindings.insert("vndb".into(), "v2".into());
        assert_eq!(classify(&a, &b), WorkMatch::Conflict);
        b.bindings.remove("vndb");
        b.original_title = Some("forest の ガ+".into());
        assert_eq!(classify(&a, &b), WorkMatch::Candidate);
        assert!(!same_history(&a, &b));
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;
    #[test]
    fn original_title_and_fallback_display_name_agree_and_keep_provider_scopes_separate() {
        let a = GameIdentity {
            title: "localized".into(),
            original_title: Some("Ｇａｍｅ　Ａ".into()),
            steam_app_id: Some("7".into()),
            bindings: [("steam".into(), "42".into())].into(),
            ..Default::default()
        };
        let b = GameIdentity {
            title: "game a".into(),
            original_title: Some("  ".into()),
            ..Default::default()
        };
        assert_eq!(classify(&a, &b), WorkMatch::Original);
        assert!(compatible_histories([&a, &b]));
    }
}
