use super::{Check, GameIdentity, GlobalSaves, Inventory, SetRow, Tab, Target, Version, WhiskyApp};

/// Representative local fixture used only by the native visual-regression renderer.
/// No account, repository, filesystem operation or network transfer is involved.
impl WhiskyApp {
    pub(crate) fn capture_save_workspace(&mut self, view: &str) {
        self.demo = false;
        self.preview.page = crate::state::PreviewPage::Saves;
        self.entries = crate::model::demo_data().iter().take(5).cloned().collect();
        let titles = [
            "雨の駅で — After the Last Train",
            "遥かなる海の向こう、いつかの夏をもう一度",
            "Snow Letters / 雪の日記",
            "光の窓 — やがて朝になる",
            "春の岸辺",
        ];
        let g = &mut self.global_saves;
        *g = GlobalSaves::default();
        for (i, (entry, title)) in self.entries.iter_mut().zip(titles).enumerate() {
            entry.container = "/fixture/library".into();
            entry.title = title.into();
            if i >= 3 {
                continue;
            }
            let set = format!("fixture-set-{i}");
            let latest = format!("fixture-version-{i}");
            let ms = 1784700840000 + i as i64 * 3600000;
            g.checks.insert(
                set.clone(),
                if i == 1 {
                    Check::Changed
                } else {
                    Check::Current
                },
            );
            g.data.versions.push(Version {
                id: latest.clone(),
                set: set.clone(),
                title: title.into(),
                date: ms,
                safety: false,
            });
            g.data.sets.insert(
                set.clone(),
                SetRow {
                    target: Target {
                        game: GameIdentity {
                            set_id: set,
                            title: title.into(),
                            backend: "Wine".into(),
                            container_label: Some("Visual Novels".into()),
                            ..Default::default()
                        },
                        sources: Ok(vec![]),
                    },
                    container: Some(entry.container.as_str().into()),
                    entry: Some(entry.id.clone()),
                    paths: vec![],
                    latest: Some(latest),
                    latest_ms: Some(ms),
                    delivered: None,
                    automatic: Some(i != 2),
                    uploaded_ms: Some(ms),
                    latest_uploaded: true,
                },
            );
        }
        if view == "empty" {
            self.entries.clear();
            g.data = Inventory::default();
        }
        if view == "loading" {
            g.busy = true;
            g.cancel = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )));
            *g.progress.lock().unwrap() = Some((
                1,
                3,
                maltoria_saves::Progress {
                    stage: maltoria_saves::Stage::Hash,
                    files: 19,
                    bytes: 1_500_000,
                },
            ));
        }
        if view == "failure" {
            g.error = Some(crate::i18n::s().global_saves.offline.to_owned());
        }
        if view == "cloud" {
            g.tab = Tab::Remote;
        }
    }
}
