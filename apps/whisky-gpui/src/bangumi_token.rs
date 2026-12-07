//! Optional Bangumi access token and bidirectional play-status sync state.
//! The token value stays in the system credential store; this module only tracks
//! presence, verified account health, and in-flight sync requests.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::component::input::InputState;
use gpui_kit::{AppContext, Context, Entity, Window};
use serde_json::{Value, json};

use crate::bridge::BridgeSupervisor;
use crate::bridge::dto::ActivityDto;
use crate::state::WhiskyApp;
use crate::translation::next_request_id;

pub(crate) const BANGUMI_TOKEN_PAGE_URL: &str = "https://next.bgm.tv/demo/access-token";

struct PendingBangumiToken {
    method: String,
    generation: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum BangumiTokenHealth {
    #[default]
    Unknown,
    Verifying,
    Valid {
        username: String,
        nickname: String,
        can_read_collection: bool,
    },
    AuthFailed {
        code: String,
        detail: Option<String>,
    },
    TransientError(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BangumiSyncSummary {
    pub(crate) pulled: u64,
    pub(crate) pushed: u64,
    pub(crate) in_sync: u64,
    pub(crate) conflicts: u64,
    pub(crate) skipped_unbound: u64,
    pub(crate) failed: u64,
}

#[derive(Debug)]
pub(crate) enum BangumiSyncOutcome {
    EntryUpdated {
        container: String,
        entry_id: String,
        activity: ActivityDto,
        notes: Option<Option<String>>,
        notice: Option<String>,
    },
    SyncAllCompleted {
        notice: String,
        reload_library: bool,
    },
    Notice(String),
}

pub(crate) struct BangumiTokenState {
    pub(crate) has_token: bool,
    pub(crate) storage: String,
    pub(crate) message: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) health: BangumiTokenHealth,
    /// Pauses automatic background sync after 401/403/email-unverified until
    /// the user updates or re-verifies the token.
    pub(crate) sync_paused_due_to_auth: bool,
    pub(crate) syncing_all: bool,
    pub(crate) last_sync_summary: Option<BangumiSyncSummary>,
    pub(crate) syncing_entries: BTreeSet<(String, String)>,
    auto_pulled_entries: BTreeSet<(String, String)>,
    generation: u64,
    pending: BTreeMap<u64, PendingBangumiToken>,
    pending_entries: BTreeMap<u64, (String, String, String)>,
    pending_sync_all: Option<u64>,
    input: Option<Entity<InputState>>,
}

impl Default for BangumiTokenState {
    fn default() -> Self {
        Self {
            has_token: false,
            storage: String::new(),
            message: None,
            error: None,
            health: BangumiTokenHealth::Unknown,
            sync_paused_due_to_auth: false,
            syncing_all: false,
            last_sync_summary: None,
            syncing_entries: BTreeSet::new(),
            auto_pulled_entries: BTreeSet::new(),
            generation: 0,
            pending: BTreeMap::new(),
            pending_entries: BTreeMap::new(),
            pending_sync_all: None,
            input: None,
        }
    }
}

impl BangumiTokenState {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending
            .values()
            .any(|pending| pending.generation == self.generation)
    }

    pub(crate) fn verified_username(&self) -> Option<&str> {
        match &self.health {
            BangumiTokenHealth::Valid { username, .. } if !username.is_empty() => Some(username),
            _ => None,
        }
    }

    pub(crate) fn is_entry_syncing(&self, container: &str, entry_id: &str) -> bool {
        self.syncing_entries
            .contains(&(container.to_owned(), entry_id.to_owned()))
    }

    pub(crate) fn can_auto_sync(&self) -> bool {
        self.has_token && !self.sync_paused_due_to_auth
    }

    pub(crate) fn refresh(&mut self, bridge: &BridgeSupervisor) {
        if self.is_busy() {
            return;
        }
        self.dispatch(bridge, "metadata.bangumiToken.status", json!({}), false);
    }

    pub(crate) fn verify(&mut self, bridge: &BridgeSupervisor) {
        if !self.has_token {
            return;
        }
        self.health = BangumiTokenHealth::Verifying;
        self.dispatch(bridge, "metadata.bangumiToken.verify", json!({}), false);
    }

    pub(crate) fn save(
        &mut self,
        bridge: &BridgeSupervisor,
        window: &mut Window,
        cx: &mut Context<WhiskyApp>,
    ) {
        let raw = self
            .input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let key = raw.trim().to_owned();
        if key.is_empty() {
            self.error = Some(crate::i18n::s().settings.bangumi_token_err_empty.into());
            self.message = None;
            return;
        }
        if let Some(input) = &self.input {
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
        self.sync_paused_due_to_auth = false;
        self.auto_pulled_entries.clear();
        self.dispatch(bridge, "metadata.bangumiToken.set", json!({ "key": key }), true);
    }

    pub(crate) fn remove(&mut self, bridge: &BridgeSupervisor) {
        self.sync_paused_due_to_auth = false;
        self.health = BangumiTokenHealth::Unknown;
        self.last_sync_summary = None;
        self.auto_pulled_entries.clear();
        self.dispatch(bridge, "metadata.bangumiToken.delete", json!({}), true);
    }

    pub(crate) fn push_entry(
        &mut self,
        bridge: &BridgeSupervisor,
        container: &str,
        entry_id: &str,
        sync_rating: bool,
        sync_comment: bool,
    ) {
        let key = (container.to_owned(), entry_id.to_owned());
        let request = next_request_id();
        let params = json!({
            "container": container,
            "entryID": entry_id,
            "syncRating": sync_rating,
            "syncComment": sync_comment,
        });
        if bridge
            .translation_request(request, "metadata.bangumiSync.pushEntry", params)
            .is_ok()
        {
            self.syncing_entries.insert(key);
            self.pending_entries.insert(
                request,
                (
                    container.to_owned(),
                    entry_id.to_owned(),
                    "metadata.bangumiSync.pushEntry".to_owned(),
                ),
            );
        }
    }

    pub(crate) fn push_comment(
        &mut self,
        bridge: &BridgeSupervisor,
        container: &str,
        entry_id: &str,
        comment: Option<&str>,
    ) {
        let key = (container.to_owned(), entry_id.to_owned());
        let request = next_request_id();
        let mut params = json!({
            "container": container,
            "entryID": entry_id,
        });
        if let Some(comment) = comment {
            params["comment"] = json!(comment);
        }
        if bridge
            .translation_request(request, "metadata.bangumiSync.pushComment", params)
            .is_ok()
        {
            self.syncing_entries.insert(key);
            self.pending_entries.insert(
                request,
                (
                    container.to_owned(),
                    entry_id.to_owned(),
                    "metadata.bangumiSync.pushComment".to_owned(),
                ),
            );
        }
    }

    pub(crate) fn pull_entry(
        &mut self,
        bridge: &BridgeSupervisor,
        container: &str,
        entry_id: &str,
        force: bool,
        sync_rating: bool,
        sync_comment: bool,
    ) {
        let key = (container.to_owned(), entry_id.to_owned());
        if !force && self.auto_pulled_entries.contains(&key) {
            return;
        }
        if self.syncing_entries.contains(&key) {
            return;
        }
        self.auto_pulled_entries.insert(key.clone());
        let request = next_request_id();
        let mut params = json!({
            "container": container,
            "entryID": entry_id,
            "syncRating": sync_rating,
            "syncComment": sync_comment,
        });
        if let Some(username) = self.verified_username() {
            params["username"] = json!(username);
        }
        if bridge
            .translation_request(request, "metadata.bangumiSync.pullEntry", params)
            .is_ok()
        {
            self.syncing_entries.insert(key);
            self.pending_entries.insert(
                request,
                (
                    container.to_owned(),
                    entry_id.to_owned(),
                    "metadata.bangumiSync.pullEntry".to_owned(),
                ),
            );
        }
    }

    pub(crate) fn resolve_conflict(
        &mut self,
        bridge: &BridgeSupervisor,
        container: &str,
        entry_id: &str,
        resolution: &str,
        sync_rating: bool,
        sync_comment: bool,
    ) {
        let key = (container.to_owned(), entry_id.to_owned());
        let request = next_request_id();
        let params = json!({
            "container": container,
            "entryID": entry_id,
            "resolution": resolution,
            "syncRating": sync_rating,
            "syncComment": sync_comment,
        });
        if bridge
            .translation_request(request, "metadata.bangumiSync.resolveConflict", params)
            .is_ok()
        {
            self.syncing_entries.insert(key);
            self.pending_entries.insert(
                request,
                (
                    container.to_owned(),
                    entry_id.to_owned(),
                    "metadata.bangumiSync.resolveConflict".to_owned(),
                ),
            );
        }
    }

    pub(crate) fn sync_all(
        &mut self,
        bridge: &BridgeSupervisor,
        container: Option<&str>,
        sync_rating: bool,
        sync_comment: bool,
    ) {
        if self.syncing_all {
            return;
        }
        let request = next_request_id();
        let mut params = json!({
            "syncRating": sync_rating,
            "syncComment": sync_comment,
        });
        if let Some(container) = container {
            params["container"] = json!(container);
        }
        if let Some(username) = self.verified_username() {
            params["username"] = json!(username);
        }
        if bridge
            .translation_request(request, "metadata.bangumiSync.syncAll", params)
            .is_ok()
        {
            self.syncing_all = true;
            self.pending_sync_all = Some(request);
            self.error = None;
            self.message = None;
        }
    }

    pub(crate) fn input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<WhiskyApp>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.input {
            return input.clone();
        }
        let placeholder = if self.has_token {
            crate::i18n::s().settings.bangumi_token_replace
        } else {
            crate::i18n::s().settings.bangumi_token_placeholder
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder.to_owned())
                .default_value(String::new())
                .masked(true)
        });
        self.input = Some(input.clone());
        input
    }

    pub(crate) fn reply(
        &mut self,
        request: u64,
        method: &str,
        result: Result<Value, String>,
        bridge: &BridgeSupervisor,
        can_verify: bool,
        offline: bool,
    ) -> Option<BangumiSyncOutcome> {
        if let Some((container, entry_id, expected_method)) = self.pending_entries.remove(&request) {
            self.syncing_entries
                .remove(&(container.clone(), entry_id.clone()));
            if expected_method != method {
                return None;
            }
            return self.handle_entry_sync_reply(container, entry_id, method, result);
        }
        if self.pending_sync_all == Some(request) && method == "metadata.bangumiSync.syncAll" {
            self.pending_sync_all = None;
            self.syncing_all = false;
            return self.handle_sync_all_reply(result);
        }

        let Some(pending) = self.pending.remove(&request) else {
            return None;
        };
        if pending.method != method || pending.generation != self.generation {
            return None;
        }
        match result {
            Ok(value) => match method {
                "metadata.bangumiToken.status" => {
                    self.apply_presence(&value);
                    if self.has_token
                        && can_verify
                        && !offline
                        && matches!(self.health, BangumiTokenHealth::Unknown)
                    {
                        self.verify(bridge);
                    }
                }
                "metadata.bangumiToken.set" => {
                    self.apply_presence(&value);
                    self.input = None;
                    self.message = Some(crate::i18n::s().translation.msg_cred_saved.into());
                    self.error = None;
                    self.health = BangumiTokenHealth::Unknown;
                    self.sync_paused_due_to_auth = false;
                    if self.has_token && can_verify && !offline {
                        self.verify(bridge);
                    }
                }
                "metadata.bangumiToken.delete" => {
                    if let Some(storage) = value.get("storage").and_then(Value::as_str) {
                        self.storage = storage.to_owned();
                    }
                    if value.get("deleted").and_then(Value::as_bool) == Some(true) {
                        self.set_has_token(false);
                        self.input = None;
                        self.health = BangumiTokenHealth::Unknown;
                        self.sync_paused_due_to_auth = false;
                        self.last_sync_summary = None;
                        self.message = Some(crate::i18n::s().translation.msg_cred_removed.into());
                        self.error = None;
                    } else {
                        self.error = Some(crate::i18n::s().translation.err_no_cred_to_remove.into());
                        self.message = None;
                    }
                }
                "metadata.bangumiToken.verify" => {
                    self.apply_verify_reply(&value);
                }
                _ => {}
            },
            Err(error) => {
                if method == "metadata.bangumiToken.verify" {
                    self.health = BangumiTokenHealth::TransientError(error.clone());
                }
                self.error = Some(error);
                self.message = None;
            }
        }
        None
    }

    fn apply_verify_reply(&mut self, value: &Value) {
        let valid = value.get("valid").and_then(Value::as_bool).unwrap_or(false);
        if valid {
            let username = value
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let nickname = value
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let can_read = value
                .get("canReadCollection")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let error_code = value
                .get("errorCode")
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.health = BangumiTokenHealth::Valid {
                username,
                nickname,
                can_read_collection: can_read,
            };
            self.sync_paused_due_to_auth = !can_read;
            if let Some(code) = error_code {
                self.error = Some(describe_bangumi_error(&code, None));
            } else {
                self.error = None;
            }
            return;
        }
        let code = value
            .get("errorCode")
            .and_then(Value::as_str)
            .unwrap_or("network_error")
            .to_owned();
        let detail = value
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let auth_failure = value
            .get("authFailure")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if auth_failure {
            self.sync_paused_due_to_auth = true;
            self.health = BangumiTokenHealth::AuthFailed {
                code: code.clone(),
                detail: detail.clone(),
            };
        } else {
            self.health = BangumiTokenHealth::TransientError(
                detail.clone().unwrap_or_else(|| code.clone()),
            );
        }
        self.error = Some(describe_bangumi_error(&code, detail.as_deref()));
        self.message = None;
    }

    fn handle_entry_sync_reply(
        &mut self,
        container: String,
        entry_id: String,
        method: &str,
        result: Result<Value, String>,
    ) -> Option<BangumiSyncOutcome> {
        let value = match result {
            Ok(v) => v,
            Err(err) => {
                return Some(BangumiSyncOutcome::Notice(err));
            }
        };
        let auth_failure = value
            .get("authFailure")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let error_code = value.get("errorCode").and_then(Value::as_str);
        let error_msg = value.get("errorMessage").and_then(Value::as_str);
        if auth_failure {
            self.sync_paused_due_to_auth = true;
            if let Some(code) = error_code {
                self.health = BangumiTokenHealth::AuthFailed {
                    code: code.to_owned(),
                    detail: error_msg.map(str::to_owned),
                };
            }
        }
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let notice = match status {
            "cleared_local_only" => Some(crate::i18n::s().library.bangumi_delete_unsupported.to_owned()),
            "conflict" => Some(crate::i18n::s().library.bangumi_sync_conflict_notice.to_owned()),
            "error" => error_code.map(|code| describe_bangumi_error(code, error_msg)),
            "resolved_local" | "resolved_remote" => {
                Some(crate::i18n::s().library.bangumi_sync_resolved.to_owned())
            }
            "comment_pushed" => Some(crate::i18n::s().library.bangumi_comment_pushed.to_owned()),
            "pushed" if method == "metadata.bangumiSync.pushEntry" => None,
            "pulled" => Some(crate::i18n::s().library.bangumi_sync_pulled.to_owned()),
            _ => None,
        };
        let notes = if value.get("notesUpdated").and_then(Value::as_bool) == Some(true) {
            Some(
                value
                    .get("notes")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            )
        } else {
            None
        };
        if let Some(activity_val) = value.get("activity")
            && let Ok(activity) = serde_json::from_value::<ActivityDto>(activity_val.clone())
        {
            return Some(BangumiSyncOutcome::EntryUpdated {
                container,
                entry_id,
                activity,
                notes,
                notice,
            });
        }
        notice.map(BangumiSyncOutcome::Notice)
    }

    fn handle_sync_all_reply(&mut self, result: Result<Value, String>) -> Option<BangumiSyncOutcome> {
        let value = match result {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err.clone());
                return Some(BangumiSyncOutcome::Notice(err));
            }
        };
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let auth_failure = value
            .get("authFailure")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let error_code = value.get("errorCode").and_then(Value::as_str);
        let error_msg = value.get("errorMessage").and_then(Value::as_str);
        if auth_failure {
            self.sync_paused_due_to_auth = true;
            if let Some(code) = error_code {
                self.health = BangumiTokenHealth::AuthFailed {
                    code: code.to_owned(),
                    detail: error_msg.map(str::to_owned),
                };
            }
        }
        let summary = BangumiSyncSummary {
            pulled: value.get("pulled").and_then(Value::as_u64).unwrap_or(0),
            pushed: value.get("pushed").and_then(Value::as_u64).unwrap_or(0),
            in_sync: value.get("inSync").and_then(Value::as_u64).unwrap_or(0),
            conflicts: value.get("conflicts").and_then(Value::as_u64).unwrap_or(0),
            skipped_unbound: value
                .get("skippedUnbound")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            failed: value.get("failed").and_then(Value::as_u64).unwrap_or(0),
        };
        self.last_sync_summary = Some(summary);
        let notice = if !ok {
            let err = error_code
                .map(|code| describe_bangumi_error(code, error_msg))
                .unwrap_or_else(|| crate::i18n::s().settings.bangumi_sync_failed.to_owned());
            self.error = Some(err.clone());
            self.message = None;
            err
        } else {
            let msg = crate::i18n::s().settings.bangumi_sync_all_done(
                summary.conflicts,
                summary.pulled,
                summary.pushed,
            );
            self.message = Some(msg.clone());
            self.error = None;
            msg
        };
        let reload_library = summary.pulled > 0 || summary.pushed > 0 || summary.conflicts > 0;
        Some(BangumiSyncOutcome::SyncAllCompleted {
            notice,
            reload_library,
        })
    }

    fn dispatch(
        &mut self,
        bridge: &BridgeSupervisor,
        method: &str,
        params: Value,
        bump: bool,
    ) {
        let generation = if bump {
            self.generation.wrapping_add(1)
        } else {
            self.generation
        };
        let request = next_request_id();
        match bridge.translation_request(request, method, params) {
            Ok(()) => {
                self.generation = generation;
                self.pending.insert(
                    request,
                    PendingBangumiToken {
                        method: method.to_owned(),
                        generation,
                    },
                );
                if method != "metadata.bangumiToken.verify" {
                    self.error = None;
                    self.message = None;
                }
            }
            Err(error) => {
                self.error = Some(error);
                self.message = None;
            }
        }
    }

    fn apply_presence(&mut self, value: &Value) {
        if let Some(storage) = value.get("storage").and_then(Value::as_str) {
            self.storage = storage.to_owned();
        }
        let has_token = value.get("hasToken").and_then(Value::as_bool).unwrap_or(false);
        self.set_has_token(has_token);
    }

    fn set_has_token(&mut self, has_token: bool) {
        if self.has_token != has_token {
            self.input = None;
            if !has_token {
                self.health = BangumiTokenHealth::Unknown;
                self.sync_paused_due_to_auth = false;
            }
        }
        self.has_token = has_token;
    }
}

pub(crate) fn describe_bangumi_error(code: &str, fallback: Option<&str>) -> String {
    let s = &crate::i18n::s().settings;
    match code {
        "token_missing" => s.bangumi_err_token_missing.to_owned(),
        "token_expired" => s.bangumi_err_token_expired.to_owned(),
        "scope_missing_read" => s.bangumi_err_scope_read.to_owned(),
        "scope_missing_write" => s.bangumi_err_scope_write.to_owned(),
        "scope_missing" => s.bangumi_err_scope_generic.to_owned(),
        "email_unverified" => s.bangumi_err_email_unverified.to_owned(),
        "rate_limited" => s.bangumi_err_rate_limited.to_owned(),
        "offline" => s.bangumi_err_offline.to_owned(),
        "not_bound" => s.bangumi_err_not_bound.to_owned(),
        "not_collected" => s.bangumi_err_not_collected.to_owned(),
        _ => fallback
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| s.bangumi_sync_failed.to_owned()),
    }
}

impl WhiskyApp {
    pub(crate) fn refresh_bangumi_token_if_showing(&mut self) {
        if !self.bangumi_token_showing() || !self.service_available("metadata.bangumiToken.status")
        {
            return;
        }
        self.bangumi_token.refresh(&self.bridge);
    }

    pub(crate) fn refresh_bangumi_token_status_background(&mut self) {
        if self.demo || !self.service_available("metadata.bangumiToken.status") {
            return;
        }
        self.bangumi_token.refresh(&self.bridge);
    }

    fn bangumi_token_showing(&self) -> bool {
        if self.demo || !self.settings {
            return false;
        }
        // Linux keeps every settings section on one page. The detached settings
        // window shows only the selected section.
        if self.inline_settings_active() {
            return !self.translation_page.active;
        }
        self.settings_section == crate::state::SettingsSection::Metadata
    }
}
