//! Reusable non-intrusive guided Winetricks installation prompts.
//!
//! Each `GuidedInstallKind` declares its target Winetricks verb(s), visual
//! icon, and localized copy. When triggered, the prompt first appears as a
//! compact floating card in the bottom-left corner; clicking its primary CTA
//! transitions into a centered progress modal backed by `winetricks.install`.

use std::collections::BTreeSet;

/// Catalog of guided Winetricks installation recommendations.
///
/// Add new variants here to reuse the bottom-left floating card + centered
/// progress modal for future component recommendations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GuidedInstallKind {
    CjkFonts,
}

/// Resolved presentation and installation spec for a `GuidedInstallKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuidedInstallSpec {
    pub(crate) id: &'static str,
    pub(crate) verbs: &'static [&'static str],
    pub(crate) icon: &'static str,
    pub(crate) badge: &'static str,
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
    pub(crate) action_label: &'static str,
}

impl GuidedInstallKind {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::CjkFonts => "cjkfonts",
        }
    }

    pub(crate) fn verbs(self) -> &'static [&'static str] {
        match self {
            Self::CjkFonts => &["cjkfonts"],
        }
    }

    pub(crate) fn spec(self) -> GuidedInstallSpec {
        let g = &crate::i18n::s().guided_install;
        match self {
            Self::CjkFonts => GuidedInstallSpec {
                id: self.id(),
                verbs: self.verbs(),
                icon: "languages",
                badge: g.badge_recommended,
                title: g.cjkfonts_title,
                description: g.cjkfonts_desc,
                action_label: g.cjkfonts_action,
            },
        }
    }

    /// Whether every verb required by this guide is already present in `installed`.
    pub(crate) fn is_satisfied_by(self, installed: &BTreeSet<String>) -> bool {
        self.verbs().iter().all(|verb| installed.contains(*verb))
    }

    /// Human-readable comma-separated verb summary (e.g. `"cjkfonts"`).
    pub(crate) fn verbs_label(self) -> String {
        self.verbs().join(", ")
    }
}

/// Active presentation surface of a guided installation session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuidedInstallPhase {
    /// Non-intrusive floating card anchored to the bottom-left corner.
    Card,
    /// Centered progress modal shown after the user clicks the install CTA.
    ProgressModal,
    /// Hidden while the user chose to continue the installation in the background.
    Background,
}

/// Live state for one guided component installation flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GuidedInstallSession {
    pub(crate) kind: GuidedInstallKind,
    pub(crate) container: String,
    pub(crate) container_name: String,
    pub(crate) phase: GuidedInstallPhase,
    pub(crate) started_install: bool,
}

impl GuidedInstallSession {
    pub(crate) fn new(kind: GuidedInstallKind, container: String, container_name: String) -> Self {
        Self {
            kind,
            container,
            container_name,
            phase: GuidedInstallPhase::Card,
            started_install: false,
        }
    }

    pub(crate) fn is_card_visible(&self) -> bool {
        self.phase == GuidedInstallPhase::Card
    }

    pub(crate) fn is_modal_visible(&self) -> bool {
        self.phase == GuidedInstallPhase::ProgressModal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjkfonts_spec_and_satisfaction_check() {
        let kind = GuidedInstallKind::CjkFonts;
        assert_eq!(kind.id(), "cjkfonts");
        assert_eq!(kind.verbs(), &["cjkfonts"]);
        assert_eq!(kind.verbs_label(), "cjkfonts");

        let mut installed = BTreeSet::new();
        assert!(!kind.is_satisfied_by(&installed));
        installed.insert("vcrun2022".to_owned());
        assert!(!kind.is_satisfied_by(&installed));
        installed.insert("cjkfonts".to_owned());
        assert!(kind.is_satisfied_by(&installed));
    }

    #[test]
    fn session_starts_as_non_intrusive_card() {
        let session = GuidedInstallSession::new(
            GuidedInstallKind::CjkFonts,
            "/bottles/main".into(),
            "Main".into(),
        );
        assert!(session.is_card_visible());
        assert!(!session.is_modal_visible());
        assert!(!session.started_install);
    }
}
