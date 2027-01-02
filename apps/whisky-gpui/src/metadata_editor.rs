//! A per-entry draft. Search results never write storage: only explicit Save
//! commits the selected platform IDs, category policy and manual overrides.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{prelude::*, *};
use serde_json::{Value, json};

use crate::state::WhiskyApp;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) const PROVIDERS: [&str; 5] = ["steam", "bangumi", "vndb", "ymgal", "nextmoe"];

pub(crate) const MANUAL_FIELDS: [&str; 9] = [
    "manualTitle",
    "manualOriginalTitle",
    "manualDeveloper",
    "manualReleaseDate",
    "manualAlternateTitles",
    "manualSummary",
    "manualSeries",
    "manualSortTitle",
    "manualNotes",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GameInfoTab {
    #[default]
    Details,
    Artwork,
    Sources,
    Organize,
}

#[cfg(test)]
pub(crate) const CATEGORIES: &[(&str, &str)] = &[
    ("basic", "基本信息"),
    ("summary", "简介"),
    ("cover", "封面"),
    ("characters", "角色"),
];

pub(crate) fn provider_label(id: &str) -> &str {
    crate::onboarding::source_label(id)
}

pub(crate) fn category_label(id: &str) -> &str {
    let m = &crate::i18n::s().metadata;
    match id {
        "basic" => m.cat_basic_short,
        "summary" => m.cat_summary,
        "cover" => m.cat_cover,
        "characters" => m.cat_characters,
        other => other,
    }
}

pub(crate) fn categories() -> [(&'static str, &'static str); 4] {
    let m = &crate::i18n::s().metadata;
    [
        ("basic", m.cat_basic_short),
        ("summary", m.cat_summary),
        ("cover", m.cat_cover),
        ("characters", m.cat_characters),
    ]
}

/// Split comma/newline-separated alternate titles, trimming and deduplicating
/// case-insensitively while preserving user order.
pub(crate) fn parse_alternate_titles(raw: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for piece in raw.split([',', '，', '、', ';', '；', '\n']) {
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub(crate) fn format_alternate_titles(items: &[String]) -> String {
    items.join(", ")
}

/// Accept only a provider's known work URL or stable ID, never search text or
/// a URL whose host merely contains the provider's name.
pub(crate) fn platform_id(source: &str, input: &str) -> Option<String> {
    let input = input.trim();
    let id = if let Some(url) = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://")) {
        let (host, path) = url.split_once('/')?;
        let path = path.split(['?', '#']).next()?.trim_end_matches('/');
        match source {
            "steam" if matches!(host, "store.steampowered.com" | "steamcommunity.com") =>
                path.strip_prefix("app/")?.split('/').next()?,
            "bangumi" if matches!(host, "bgm.tv" | "bangumi.tv" | "chii.in") =>
                path.strip_prefix("subject/")?,
            "vndb" if matches!(host, "vndb.org" | "www.vndb.org") => path,
            "ymgal" if matches!(host, "ymgal.games" | "www.ymgal.games") =>
                path.strip_prefix("ga")?,
            _ => return None,
        }
    } else { input };
    let digits = match source {
        "vndb" => id.strip_prefix('v').unwrap_or(id),
        "ymgal" => id.strip_prefix("ga").unwrap_or(id),
        "steam" | "bangumi" | "nextmoe" => id,
        _ => return None,
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || digits.bytes().all(|byte| byte == b'0') {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    Some(if source == "vndb" { format!("v{digits}") } else { digits.into() })
}

pub(crate) struct MetadataEditor {
    pub(crate) generation: u64,
    /// Monotonic within this editor generation; allocated before dispatch.
    pub(crate) search_request: u64,
    pub(crate) record: Value,
    pub(crate) saved: Value,
    pub(crate) capabilities: Value,
    pub(crate) loaded: bool,
    pub(crate) busy: bool,
    pub(crate) search_source: String,
    pub(crate) search_queries: BTreeMap<String, String>,
    pub(crate) inputs: BTreeMap<&'static str, Entity<InputState>>,
    pub(crate) textareas: BTreeMap<&'static str, Entity<TextareaState>>,
    pub(crate) message: Option<String>,
    pub(crate) characters_expanded: bool,
    pub(crate) refresh_after_save: bool,
}

impl Default for MetadataEditor {
    fn default() -> Self {
        Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            search_request: 0,
            record: json!({}),
            saved: json!({}),
            capabilities: json!({}),
            loaded: false,
            busy: false,
            search_source: "steam".into(),
            search_queries: BTreeMap::new(),
            inputs: BTreeMap::new(),
            textareas: BTreeMap::new(),
            message: None,
            characters_expanded: false,
            refresh_after_save: false,
        }
    }
}

impl MetadataEditor {
    /// The network allow-list does not forbid using already local metadata.
    pub(crate) fn policy_sources(&self, mut allowed: Vec<String>) -> Vec<String> {
        for &source in &PROVIDERS {
            if self.record["bindings"][source].is_string()
                || self.record["snapshots"][source].is_object() {
                if !allowed.iter().any(|enabled| enabled == source) {
                    allowed.push(source.into());
                }
            }
        }
        allowed
    }

    pub(crate) fn switch_search_source(&mut self, source: &str, current_query: Option<String>) {
        if let Some(query) = current_query {
            self.search_queries.insert(self.search_source.clone(), query);
        }
        self.search_source = source.into();
    }

    pub(crate) fn manual_enabled(&self, field: &str) -> bool {
        if field == "manualAlternateTitles" {
            self.record[field].is_array()
        } else {
            self.record[field].is_string()
        }
    }

    pub(crate) fn override_count(&self) -> usize {
        MANUAL_FIELDS
            .iter()
            .filter(|&&field| self.manual_enabled(field))
            .count()
    }

    /// Empty is an intentional local override, not "inherit".
    pub(crate) fn set_manual(&mut self, field: &str, value: Option<&str>) {
        match value {
            Some(value) => {
                if field == "manualAlternateTitles" {
                    self.record[field] = json!(parse_alternate_titles(value));
                } else {
                    self.record[field] = json!(value);
                }
            }
            None => {
                if let Some(record) = self.record.as_object_mut() {
                    record.remove(field);
                }
            }
        }
    }

    pub(crate) fn bound_snapshot(&self, category: &str) -> Option<&Value> {
        let source = self.effective_source(category);
        let id = self.record["bindings"][source].as_str()?;
        let snap = self.record["snapshots"].get(source)?;
        (snap["source"].as_str() == Some(source) && snap["sourceID"].as_str() == Some(id))
            .then_some(snap)
    }

    /// The scraped default value for a manual-overridable field, before any
    /// manual override is applied.
    pub(crate) fn scraped_default(&self, field: &str) -> String {
        match field {
            "manualTitle" => self
                .bound_snapshot("basic")
                .and_then(|s| s["title"].as_str())
                .unwrap_or("")
                .to_owned(),
            "manualOriginalTitle" => self
                .bound_snapshot("basic")
                .and_then(|s| s["originalTitle"].as_str())
                .unwrap_or("")
                .to_owned(),
            "manualDeveloper" => self
                .bound_snapshot("basic")
                .and_then(|s| s["developer"].as_str())
                .unwrap_or("")
                .to_owned(),
            "manualReleaseDate" => self
                .bound_snapshot("basic")
                .and_then(|s| s["releaseDate"].as_str())
                .unwrap_or("")
                .to_owned(),
            "manualAlternateTitles" => self
                .bound_snapshot("basic")
                .and_then(|s| s["alternateTitles"].as_array())
                .map(|items| {
                    let list: Vec<String> = items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                    format_alternate_titles(&list)
                })
                .unwrap_or_default(),
            "manualSummary" => self
                .bound_snapshot("summary")
                .and_then(|s| s["summary"].as_str())
                .unwrap_or("")
                .to_owned(),
            _ => String::new(),
        }
    }

    /// Effective text shown in an editor field: manual override if present,
    /// otherwise the scraped default from the bound source snapshot.
    pub(crate) fn effective_value(&self, field: &str) -> String {
        if self.manual_enabled(field) {
            if field == "manualAlternateTitles" {
                self.record[field]
                    .as_array()
                    .map(|items| {
                        let list: Vec<String> = items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect();
                        format_alternate_titles(&list)
                    })
                    .unwrap_or_default()
            } else {
                self.record[field].as_str().unwrap_or("").to_owned()
            }
        } else {
            self.scraped_default(field)
        }
    }

    /// Synchronize a live text edit into `record`: matching the scraped default
    /// clears the manual override; diverging from it records an explicit override.
    pub(crate) fn sync_field_input(&mut self, field: &str, text: &str) {
        let default = self.scraped_default(field);
        if field == "manualAlternateTitles" {
            let parsed = parse_alternate_titles(text);
            let default_list = parse_alternate_titles(&default);
            if parsed == default_list {
                self.set_manual(field, None);
            } else {
                self.record[field] = json!(parsed);
            }
        } else if text == default {
            self.set_manual(field, None);
        } else {
            self.record[field] = json!(text);
        }
    }

    /// Clear a single manual override and return the scraped default value.
    pub(crate) fn reset_manual_field(&mut self, field: &str) -> String {
        self.set_manual(field, None);
        self.scraped_default(field)
    }

    /// Clear all manual overrides in the draft.
    pub(crate) fn reset_all_manual(&mut self) {
        for &field in &MANUAL_FIELDS {
            self.set_manual(field, None);
        }
    }

    /// Drop mounted inputs for fields that inherit from scraped sources so they
    /// pick up new defaults after binding or source policy changes.
    pub(crate) fn clear_non_overridden_inputs(&mut self) {
        let record = &self.record;
        let is_overridden = |field: &&str| {
            if *field == "manualAlternateTitles" {
                record[*field].is_array()
            } else {
                record[*field].is_string()
            }
        };
        self.inputs.retain(|field, _| is_overridden(field));
        self.textareas.retain(|field, _| is_overridden(field));
    }

    pub(crate) fn effective_source(&self, category: &str) -> &str {
        let source = self.source(category);
        if source.is_empty() { self.source("default") } else { source }
    }

    pub(crate) fn accept_reply(&mut self, reply: &Value) -> Result<(), String> {
        let record = &reply["record"];
        if !record.is_object() || !record["defaultSource"].is_string() {
            return Err(crate::i18n::s().metadata.err_invalid_reply.into());
        }
        self.capabilities = reply["capabilities"].clone();
        self.record = record.clone();
        self.saved = self.record.clone();
        self.loaded = true;
        self.inputs.clear();
        self.textareas.clear();
        Ok(())
    }

    pub(crate) fn source(&self, category: &str) -> &str {
        if category == "default" {
            self.record["defaultSource"].as_str().unwrap_or("steam")
        } else {
            self.record["categorySources"][category].as_str().unwrap_or("")
        }
    }

    pub(crate) fn set_source(&mut self, category: &str, source: &str) {
        if category == "default" {
            self.record["defaultSource"] = json!(source);
        } else if source.is_empty() {
            if let Some(overrides) = self.record["categorySources"].as_object_mut() {
                overrides.remove(category);
            }
        } else {
            self.record["categorySources"][category] = json!(source);
        }
        self.clear_non_overridden_inputs();
    }

    /// IDs, not translated/display titles, define the remote work.
    pub(crate) fn bind(&mut self, source: &str, snapshot: Value) -> Result<(), String> {
        let m = &crate::i18n::s().metadata;
        let id = snapshot["sourceID"].as_str().filter(|id| !id.trim().is_empty())
            .ok_or(m.err_missing_platform_id)?.to_owned();
        if snapshot["source"].as_str() != Some(source) {
            return Err(m.err_platform_mismatch.into());
        }
        // Search hits are summaries. Re-selecting the same work must not
        // replace hydrated details (especially characters) with that summary.
        if self.record["bindings"][source].as_str() == Some(&id)
            && self.record["snapshots"][source]["sourceID"].as_str() == Some(&id) {
            return Ok(());
        }
        self.record["bindings"][source] = json!(id);
        self.record["snapshots"][source] = snapshot;
        self.clear_non_overridden_inputs();
        Ok(())
    }
}

impl WhiskyApp {
    pub(crate) fn metadata_search_input(
        &mut self, window: &mut Window, cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let page = self.game_info.as_mut().expect("game info is open");
        if let Some(input) = &page.input { return input.clone(); }
        let value = page.editor.search_queries.get(&page.editor.search_source)
            .cloned().unwrap_or_else(|| page.title.clone());
        let input = cx.new(|cx| InputState::new(window, cx)
            .placeholder(crate::i18n::s().metadata.search_placeholder)
            .default_value(value));
        page.input = Some(input.clone());
        input
    }

    pub(crate) fn bind_metadata_id(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy || page.searching { return; }
        let input = page.input.as_ref().map(|input| input.read(cx).value().to_string()).unwrap_or_default();
        let source = page.editor.search_source.clone();
        let Some(id) = platform_id(&source, &input) else {
            page.error = Some(crate::i18n::s().metadata.err_invalid_id_or_url.into());
            cx.notify();
            return;
        };
        if page.editor.record["bindings"][&source].as_str() != Some(&id) {
            if let Some(snapshots) = page.editor.record["snapshots"].as_object_mut() {
                snapshots.remove(&source);
            }
        }
        page.editor.record["bindings"][&source] = json!(id);
        page.editor.clear_non_overridden_inputs();
        page.error = None;
        page.editor.message = Some(crate::i18n::s().metadata.msg_id_staged.into());
        cx.notify();
    }

    pub(crate) fn metadata_editor_input(
        &mut self,
        field: &'static str,
        placeholder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let page = self.game_info.as_mut().expect("game info is open");
        if let Some(input) = page.editor.inputs.get(field) {
            return input.clone();
        }
        let value = page.editor.effective_value(field);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                if let Some(page) = this.game_info.as_mut() {
                    if page.editor.loaded && !page.editor.busy {
                        page.editor.sync_field_input(field, &text);
                    }
                }
                cx.notify();
            }
        })
        .detach();
        page.editor.inputs.insert(field, input.clone());
        input
    }

    pub(crate) fn metadata_editor_textarea(
        &mut self,
        field: &'static str,
        placeholder: String,
        min_rows: usize,
        max_rows: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let page = self.game_info.as_mut().expect("game info is open");
        if let Some(area) = page.editor.textareas.get(field) {
            return area.clone();
        }
        let value = page.editor.effective_value(field);
        let area = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
                .auto_grow(min_rows, max_rows)
        });
        cx.subscribe(&area, move |this, area, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = area.read(cx).value().to_string();
                if let Some(page) = this.game_info.as_mut() {
                    if page.editor.loaded && !page.editor.busy {
                        page.editor.sync_field_input(field, &text);
                    }
                }
                cx.notify();
            }
        })
        .detach();
        page.editor.textareas.insert(field, area.clone());
        area
    }

    pub(crate) fn reset_metadata_field(
        &mut self,
        field: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy { return; }
        let default_val = page.editor.reset_manual_field(field);
        let input = page.editor.inputs.get(field).cloned();
        let textarea = page.editor.textareas.get(field).cloned();
        if let Some(input) = input {
            input.update(cx, |state, cx| state.set_value(default_val.clone(), window, cx));
        }
        if let Some(textarea) = textarea {
            textarea.update(cx, |state, cx| state.set_value(default_val, window, cx));
        }
        cx.notify();
    }

    pub(crate) fn set_metadata_field_value(
        &mut self,
        field: &'static str,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy { return; }
        page.editor.sync_field_input(field, &value);
        let input = page.editor.inputs.get(field).cloned();
        let textarea = page.editor.textareas.get(field).cloned();
        if let Some(input) = input {
            input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
        }
        if let Some(textarea) = textarea {
            textarea.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        cx.notify();
    }

    pub(crate) fn reset_all_metadata_manual(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy { return; }
        page.editor.reset_all_manual();
        let input_updates: Vec<(Entity<InputState>, String)> = page
            .editor
            .inputs
            .iter()
            .map(|(&field, input)| (input.clone(), page.editor.scraped_default(field)))
            .collect();
        let area_updates: Vec<(Entity<TextareaState>, String)> = page
            .editor
            .textareas
            .iter()
            .map(|(&field, area)| (area.clone(), page.editor.scraped_default(field)))
            .collect();
        for (input, default_val) in input_updates {
            input.update(cx, |state, cx| state.set_value(default_val, window, cx));
        }
        for (area, default_val) in area_updates {
            area.update(cx, |state, cx| state.set_value(default_val, window, cx));
        }
        cx.notify();
    }

    pub(crate) fn set_metadata_source(&mut self, category: &str, source: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.game_info.as_mut() {
            if page.editor.loaded && !page.editor.busy {
                page.editor.set_source(category, source);
            }
        }
        cx.notify();
    }

    pub(crate) fn set_metadata_search_source(&mut self, source: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.game_info.as_mut() {
            if !page.searching && !page.editor.busy {
                let query = page.input.take().map(|input| input.read(cx).value().to_string());
                page.editor.switch_search_source(source, query);
                page.groups.clear();
            }
        }
        cx.notify();
    }

    pub(crate) fn unbind_metadata_source(&mut self, source: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.game_info.as_mut() {
            if page.editor.loaded && !page.editor.busy {
                if let Some(bindings) = page.editor.record["bindings"].as_object_mut() {
                    bindings.remove(source);
                }
                if let Some(snapshots) = page.editor.record["snapshots"].as_object_mut() {
                    snapshots.remove(source);
                }
                page.editor.clear_non_overridden_inputs();
            }
        }
        cx.notify();
    }

    pub(crate) fn save_metadata_editor(&mut self, cx: &mut Context<Self>) {
        let is_cloud = self
            .game_info
            .as_ref()
            .and_then(|page| crate::model::cloud_work_id(&page.entry_id));
        if is_cloud.is_none() && !self.service_available("metadata.configuration.save") {
            return;
        }
        let sources = if self.flag("offline") { Vec::new() } else { self.metadata_sources() };
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy { return; }
        let input_values: Vec<(&'static str, String)> = page
            .editor
            .inputs
            .iter()
            .map(|(&field, input)| (field, input.read(cx).value().to_string()))
            .collect();
        let area_values: Vec<(&'static str, String)> = page
            .editor
            .textareas
            .iter()
            .map(|(&field, area)| (field, area.read(cx).value().to_string()))
            .collect();
        for (field, value) in input_values {
            page.editor.sync_field_input(field, &value);
        }
        for (field, value) in area_values {
            page.editor.sync_field_input(field, &value);
        }
        if let Some(work_id) = is_cloud {
            let record = page.editor.record.clone();
            if let Err(err) = self.save_cloud_work_metadata(work_id, &record, cx) {
                if let Some(page) = self.game_info.as_mut() {
                    page.error = Some(err);
                }
            } else if let Some(page) = self.game_info.as_mut() {
                page.editor.saved = page.editor.record.clone();
                page.editor.message = Some(crate::i18n::s().metadata.msg_saved.into());
                page.error = None;
            }
            cx.notify();
            return;
        }
        page.editor.busy = true;
        page.error = None;
        self.bridge.metadata_record(&page.container, &page.entry_id,
            page.editor.generation, "save", Some(page.editor.record.clone()), Some(sources));
        cx.notify();
    }

    pub(crate) fn load_metadata_editor(&mut self, cx: &mut Context<Self>) {
        if let Some(work_id) = self
            .game_info
            .as_ref()
            .and_then(|page| crate::model::cloud_work_id(&page.entry_id))
        {
            let allowed = self.metadata_sources();
            let reply = self.cloud_work_metadata_record(work_id);
            if let Some(page) = self.game_info.as_mut() {
                match reply {
                    Some(reply) => {
                        if let Err(err) = page.editor.accept_reply(&reply) {
                            page.error = Some(err);
                        } else {
                            let preferred = page.editor.source("default").to_owned();
                            if allowed.contains(&preferred) {
                                page.editor.search_source = preferred;
                            } else if let Some(first) = allowed.first() {
                                page.editor.search_source = first.clone();
                            }
                            page.error = None;
                        }
                    }
                    None => {
                        page.error = Some(crate::i18n::s().metadata.err_invalid_reply.into());
                    }
                }
                page.editor.busy = false;
            }
            cx.notify();
            return;
        }
        let available = self.service_available("metadata.configuration.get");
        let Some(page) = self.game_info.as_mut() else { return; };
        if !available {
            page.error = Some(crate::i18n::s().metadata.err_bridge_no_source_edit.into());
        } else {
            page.editor.busy = true;
            self.bridge.metadata_record(&page.container, &page.entry_id,
                page.editor.generation, "get", None, None);
        }
        cx.notify();
    }

    pub(crate) fn metadata_editor_dirty(&self, cx: &Context<Self>) -> bool {
        self.game_info.as_ref().is_some_and(|page| {
            if page.editor.record != page.editor.saved {
                return true;
            }
            let input_dirty = page.editor.inputs.iter().any(|(&field, input)| {
                let current = input.read(cx).value();
                current.as_ref() != page.editor.effective_value(field)
            });
            if input_dirty {
                return true;
            }
            page.editor.textareas.iter().any(|(&field, area)| {
                let current = area.read(cx).value();
                current.as_ref() != page.editor.effective_value(field)
            })
        })
    }

    pub(crate) fn refresh_metadata_editor(&mut self, cx: &mut Context<Self>) {
        if !self.service_available("metadata.refresh") || self.flag("offline") {
            return;
        }
        if self.metadata_editor_dirty(cx) {
            if let Some(page) = self.game_info.as_mut() {
                page.editor.refresh_after_save = true;
            }
            self.save_metadata_editor(cx);
            return;
        }
        let sources = self.metadata_sources();
        if sources.is_empty() { return; }
        let Some(page) = self.game_info.as_mut() else { return; };
        if !page.editor.loaded || page.editor.busy { return; }
        let sources = sources.into_iter().filter(|source|
            page.editor.record["bindings"][source].is_string()
                && page.editor.capabilities[source]["refresh"].as_bool() == Some(true))
            .collect::<Vec<_>>();
        if sources.is_empty() { return; }
        page.editor.busy = true;
        page.error = None;
        self.bridge.metadata_record(&page.container, &page.entry_id,
            page.editor.generation, "refresh", None, Some(sources));
        cx.notify();
    }

    /// Smart Enter handler for the metadata search input: if the user pasted a
    /// direct VNDB / Bangumi / Steam / YMGal URL, auto-select that provider and
    /// bind by ID instead of running a text search on the URL.
    pub(crate) fn submit_metadata_search_or_url(&mut self, cx: &mut Context<Self>) {
        let query = self.preview.inputs.get("metadata-search")
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed = query.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let detected = PROVIDERS
                .into_iter()
                .find(|source| platform_id(source, trimmed).is_some());
            if let Some(source) = detected {
                if let Some(page) = self.game_info.as_mut() {
                    page.editor.search_source = source.into();
                }
                self.bind_metadata_id(cx);
                return;
            }
        }
        self.command(crate::views::Command::MetadataSearch, cx);
    }

    pub(crate) fn metadata_record_result(
        &mut self, container: String, entry_id: String, generation: u64,
        operation: String, result: Result<Value, String>, cx: &mut Context<Self>,
    ) {
        // A save still updates the library if its editor was dismissed.
        if operation != "get" && result.is_ok() {
            self.bridge.load_entries(&container);
            if operation == "save"
                && self.flag("bangumi-auto-sync")
                && self.flag("bangumi-sync-comment")
                && self.bangumi_token.can_auto_sync()
                && !self.offline()
                && self.service_available("metadata.bangumiSync.pushComment")
            {
                let saved_notes = result
                    .as_ref()
                    .ok()
                    .and_then(|reply| reply["record"]["manualNotes"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let should_push = self
                    .entries
                    .iter()
                    .find(|g| g.container == container && g.id == entry_id)
                    .is_some_and(|g| {
                        let bound = g.bangumi_subject_id.is_some();
                        let collected = g.play_status.is_some()
                            || g.bangumi_sync.as_ref().is_some_and(|s| {
                                s.remote_status.is_some() || s.synced_status.is_some()
                            });
                        let synced_comment = g
                            .bangumi_sync
                            .as_ref()
                            .and_then(|s| s.synced_comment.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        bound && collected && saved_notes.as_deref() != synced_comment
                    });
                if should_push {
                    self.bangumi_token.push_comment(
                        &self.bridge,
                        &container,
                        &entry_id,
                        saved_notes.as_deref(),
                    );
                }
            }
        }
        let allowed = self.metadata_sources();
        let Some(page) = self.game_info.as_mut().filter(|page|
            page.container == container && page.entry_id == entry_id
                && page.editor.generation == generation) else { return; };
        page.editor.busy = false;
        let chain_refresh = operation == "save"
            && std::mem::take(&mut page.editor.refresh_after_save)
            && result.is_ok();
        match result {
            Ok(reply) => {
                if let Err(reason) = page.editor.accept_reply(&reply) {
                    page.error = Some(reason);
                    cx.notify();
                    return;
                }
                if operation == "get" {
                    let preferred = page.editor.source("default");
                    page.editor.search_source = allowed.iter().find(|source| *source == preferred)
                        .or_else(|| allowed.first()).cloned().unwrap_or_else(|| preferred.into());
                }
                let m = &crate::i18n::s().metadata;
                page.error = reply["errors"].as_object().filter(|errors| !errors.is_empty())
                    .map(|errors| errors.iter().map(|(source, error)| format!("{source}: {}", error.as_str().unwrap_or(m.err_refresh_failed)))
                        .collect::<Vec<_>>().join("\n"));
                page.editor.message = (operation != "get").then(|| if operation == "refresh" {
                    m.msg_refreshed_by_id.into()
                } else { m.msg_saved.into() });
            }
            Err(reason) => {
                page.editor.refresh_after_save = false;
                page.error = Some(reason);
            }
        }
        if chain_refresh {
            self.refresh_metadata_editor(cx);
            return;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{MetadataEditor, PROVIDERS, parse_alternate_titles, platform_id};
    use serde_json::json;

    #[test]
    fn translated_titles_do_not_change_binding_identity() {
        let mut draft = MetadataEditor::default();
        for title in ["Original title", "中文标题"] {
            draft.bind("vndb", json!({"source":"vndb","sourceID":"v17","title":title})).unwrap();
            assert_eq!(draft.record["bindings"]["vndb"], "v17");
        }
        assert_eq!(draft.record["bindings"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn rebinding_same_id_preserves_hydrated_details_but_changed_id_replaces_them() {
        let mut draft = MetadataEditor::default();
        let hydrated = json!({"source":"vndb","sourceID":"v17","title":"Full title",
            "characters":[{"id":"c1","name":"Character"}],"summary":"Full summary"});
        draft.bind("vndb", hydrated.clone()).unwrap();
        draft.bind("vndb", json!({"source":"vndb","sourceID":"v17","title":"Search variant"})).unwrap();
        assert_eq!(draft.record["snapshots"]["vndb"], hydrated);
        draft.bind("vndb", json!({"source":"vndb","sourceID":"v18","title":"Different work"})).unwrap();
        assert_eq!(draft.record["bindings"]["vndb"], "v18");
        assert!(draft.record["snapshots"]["vndb"]["characters"].is_null());
    }

    #[test]
    fn missing_or_mismatched_identity_never_binds() {
        let mut draft = MetadataEditor::default();
        assert!(draft.bind("steam", json!({"source":"steam","title":"Ambiguous"})).is_err());
        assert!(draft.bind("steam", json!({"source":"vndb","sourceID":"1"})).is_err());
        assert!(draft.record["bindings"].is_null());
    }

    #[test]
    fn category_inheritance_preserves_other_fields() {
        let mut draft = MetadataEditor::default();
        draft.record = json!({"futureField":42});
        draft.set_source("default", "bangumi");
        draft.set_source("cover", "steam");
        draft.set_source("cover", "");
        assert_eq!(draft.source("default"), "bangumi");
        assert_eq!(draft.source("cover"), "");
        assert_eq!(draft.record["futureField"], 42);
    }

    #[test]
    fn editing_and_cancel_do_not_change_the_saved_record() {
        let reply = json!({"record":{"version":1,"defaultSource":"bangumi","bindings":{},"snapshots":{}}});
        let mut draft = MetadataEditor::default();
        draft.accept_reply(&reply).unwrap();
        draft.bind("steam", json!({"source":"steam","sourceID":"42","title":"Game"})).unwrap();
        draft.set_source("cover", "steam");
        assert_eq!(draft.saved, reply["record"]);
        // Closing drops this editor; reopening consumes only the saved reply.
        let mut reopened = MetadataEditor::default();
        reopened.accept_reply(&reply).unwrap();
        assert_eq!(reopened.record, draft.saved);
        assert_ne!(reopened.generation, draft.generation);
    }

    #[test]
    fn invalid_reply_preserves_draft_and_category_follows_default() {
        let mut draft = MetadataEditor::default();
        draft.set_source("default", "bangumi");
        assert_eq!(draft.effective_source("basic"), "bangumi");
        let before = draft.record.clone();
        assert!(draft.accept_reply(&json!({"record":null})).is_err());
        assert_eq!(draft.record, before);
        assert!(!draft.loaded);
    }

    #[test]
    fn provider_urls_and_ids_are_explicit_and_host_checked() {
        for (source, input, id) in [
            ("steam", "https://store.steampowered.com/app/42/A_Title/?l=zh", "42"),
            ("bangumi", "https://bgm.tv/subject/123", "123"),
            ("vndb", "https://vndb.org/v17", "v17"),
            ("ymgal", "https://www.ymgal.games/ga123", "123"),
            ("vndb", "17", "v17"),
            ("steam", "0042", "42"),
            ("nextmoe", "0042", "42"),
        ] {
            assert_eq!(platform_id(source, input).as_deref(), Some(id));
        }
        for input in ["Game title", "0", "https://bgm.tv/subject/123",
            "https://store.steampowered.com.evil.test/app/42", "https://store.steampowered.com@evil.test/app/42"] {
            assert_eq!(platform_id("steam", input), None);
        }
    }

    #[test]
    fn editor_providers_match_search_and_preference_providers() {
        let editor: std::collections::BTreeSet<_> = PROVIDERS.iter().map(|id| *id).collect();
        let settings: std::collections::BTreeSet<_> = crate::onboarding::SOURCES.iter().map(|id| *id).collect();
        let search: std::collections::BTreeSet<_> = crate::state::METADATA_SOURCES.iter().map(|(_, id)| *id).collect();
        assert_eq!(editor, settings);
        assert_eq!(editor, search);
    }

    #[test]
    fn empty_manual_value_is_distinct_from_inherited_value() {
        let mut draft = MetadataEditor::default();
        draft.set_manual("manualTitle", Some(""));
        assert!(draft.manual_enabled("manualTitle"));
        assert_eq!(draft.record["manualTitle"], "");
        draft.set_manual("manualSummary", Some("  "));
        assert_eq!(draft.record["manualSummary"], "  ");
        draft.set_manual("manualTitle", None);
        assert!(!draft.manual_enabled("manualTitle"));
        assert!(draft.record.get("manualTitle").is_none());
        assert_eq!(draft.record["manualSummary"], "  ");
    }

    #[test]
    fn opening_preserves_existing_empty_and_nonempty_overrides() {
        let mut draft = MetadataEditor::default();
        let record = json!({"defaultSource":"vndb","manualTitle":"","manualSummary":"Existing summary","manualDeveloper":"Custom Studio"});
        draft.accept_reply(&json!({"record":record})).unwrap();
        assert_eq!(draft.record, record);
        assert_eq!(draft.saved, record);
        assert!(draft.manual_enabled("manualTitle"));
        assert!(draft.manual_enabled("manualSummary"));
        assert!(draft.manual_enabled("manualDeveloper"));
        assert_eq!(draft.override_count(), 3);
    }

    #[test]
    fn direct_editing_uses_scraped_defaults_and_resets_cleanly() {
        let mut draft = MetadataEditor::default();
        let reply = json!({
            "record": {
                "version": 1,
                "defaultSource": "bangumi",
                "bindings": {"bangumi": "42"},
                "snapshots": {
                    "bangumi": {
                        "source": "bangumi",
                        "sourceID": "42",
                        "title": "千恋＊万花",
                        "originalTitle": "千恋＊万花",
                        "developer": "ゆずソフト",
                        "releaseDate": "2016-07-29",
                        "summary": "Scraped summary",
                        "alternateTitles": ["Senren*Banka", "千恋万花"]
                    }
                }
            }
        });
        draft.accept_reply(&reply).unwrap();
        assert_eq!(draft.scraped_default("manualDeveloper"), "ゆずソフト");
        assert_eq!(draft.effective_value("manualDeveloper"), "ゆずソフト");
        assert_eq!(draft.override_count(), 0);

        // Editing developer creates an override; reverting text clears it.
        draft.sync_field_input("manualDeveloper", "Yuzusoft");
        assert!(draft.manual_enabled("manualDeveloper"));
        assert_eq!(draft.effective_value("manualDeveloper"), "Yuzusoft");
        assert_eq!(draft.override_count(), 1);

        draft.sync_field_input("manualDeveloper", "ゆずソフト");
        assert!(!draft.manual_enabled("manualDeveloper"));
        assert_eq!(draft.override_count(), 0);

        // Alternate titles parse multiple separators and deduplicate.
        assert_eq!(
            parse_alternate_titles("Alias A, 别名B、alias a；Alias C"),
            vec!["Alias A", "别名B", "Alias C"]
        );
        draft.sync_field_input("manualAlternateTitles", "Senren*Banka, 千恋万花, 柚子社");
        assert!(draft.manual_enabled("manualAlternateTitles"));
        assert_eq!(draft.record["manualAlternateTitles"], json!(["Senren*Banka", "千恋万花", "柚子社"]));

        // Reset restores the scraped default.
        let restored = draft.reset_manual_field("manualAlternateTitles");
        assert_eq!(restored, "Senren*Banka, 千恋万花");
        assert!(!draft.manual_enabled("manualAlternateTitles"));

        // Personal fields clear when emptied.
        draft.sync_field_input("manualSeries", "Yuzusoft Works");
        assert!(draft.manual_enabled("manualSeries"));
        draft.sync_field_input("manualSeries", "");
        assert!(!draft.manual_enabled("manualSeries"));
    }

    #[test]
    fn search_keywords_are_independent_including_explicit_empty_query() {
        let mut draft = MetadataEditor::default();
        draft.switch_search_source("vndb", Some("English name".into()));
        draft.switch_search_source("bangumi", Some("日本語名".into()));
        draft.switch_search_source("steam", Some("".into()));
        assert_eq!(draft.search_queries["steam"], "English name");
        assert_eq!(draft.search_queries["vndb"], "日本語名");
        assert_eq!(draft.search_queries["bangumi"], "");
        // Switching before an input is mounted never overwrites its keyword.
        draft.switch_search_source("vndb", None);
        assert_eq!(draft.search_queries["steam"], "English name");
    }

    #[test]
    fn cached_provider_remains_a_policy_choice_without_network_permission() {
        let mut draft = MetadataEditor::default();
        draft.bind("vndb", json!({"source":"vndb","sourceID":"v17","title":"Cached"})).unwrap();
        assert_eq!(draft.policy_sources(vec!["steam".into()]), vec!["steam", "vndb"]);
        assert_eq!(draft.policy_sources(vec![]), vec!["vndb"]);
    }
}
