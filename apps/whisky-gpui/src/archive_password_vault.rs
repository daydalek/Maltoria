//! Optional, device-local archive passwords. All OS-store calls can block;
//! use a background worker. Nothing here submits passwords to a decoder.
use serde::{Deserialize, Serialize};
use std::{io, sync::Mutex};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const MAX_RECORD: usize = 30 * 1024; // Also fits the platform lookup's 32 KiB output limit.
const MAX_ENTRIES: usize = 128;
const MAX_LABEL: usize = 240;
static WRITER: Mutex<()> = Mutex::new(());

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) id: Uuid,
    pub(crate) label: String,
    password: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    games: Vec<String>,
}
impl Entry {
    #[cfg(test)]
    pub(crate) fn fixture(label: &str, password: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: label.into(),
            password: password.into(),
            games: Vec::new(),
        }
    }
    /// Match only committed user input; no trimming, normalization or guessing.
    pub(crate) fn matches_prefix(&self, prefix: &str) -> bool {
        self.password.starts_with(prefix)
    }
    /// Only the public label is searched. Secret typing may reorder suggestions,
    /// but neither a typo nor a partial secret hides a saved entry.
    pub(crate) fn matches_label(&self, query: &str) -> bool {
        self.label.to_lowercase().contains(&query.trim().to_lowercase())
    }
    pub(crate) fn used_for(&self, game: &str) -> bool {
        self.games.iter().any(|key| key == game)
    }
    pub(crate) fn password(&self) -> &str {
        &self.password
    }
}
impl Drop for Entry {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    entries: Vec<Entry>,
}
fn error() -> io::Error {
    io::Error::other("archive password store unavailable")
}
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid archive password record",
    )
}
fn valid_password(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n'))
}
fn valid_label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= MAX_LABEL && !s.chars().any(char::is_control)
}
fn decode(raw: Option<Vec<u8>>) -> io::Result<Vec<Entry>> {
    let Some(raw) = raw.map(Zeroizing::new) else {
        return Ok(Vec::new());
    };
    if raw.len() > MAX_RECORD + 1 {
        return Err(invalid());
    } // secret-tool may append a newline.
    let v: Record = serde_json::from_slice(&raw).map_err(|_| invalid())?;
    if v.version != 1
        || v.entries.len() > MAX_ENTRIES
        || v.entries.iter().enumerate().any(|(i, e)| {
            e.id.is_nil()
                || !valid_label(&e.label)
                || !valid_password(&e.password)
                || v.entries[..i]
                    .iter()
                    .any(|p| p.id == e.id || p.password == e.password)
        })
    {
        return Err(invalid());
    }
    Ok(v.entries)
}
fn encode(entries: Vec<Entry>) -> io::Result<Zeroizing<Vec<u8>>> {
    let v = Record {
        version: 1,
        entries,
    };
    let raw = Zeroizing::new(serde_json::to_vec(&v).map_err(|_| invalid())?);
    if v.entries.len() > MAX_ENTRIES || raw.len() > MAX_RECORD {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "archive password store is full",
        ));
    }
    Ok(raw)
}

#[cfg(not(test))]
const SERVICE: &str = "com.daydalek.Maltoria.archive-passwords";
#[cfg(not(test))]
const ACCOUNT: &str = "local-list-v1";

#[cfg(all(not(test), target_os = "macos"))]
mod system {
    use super::*;
    use crate::google_byoc::keychain_item;
    use security_framework::passwords::{
        delete_generic_password_options, generic_password, set_generic_password_options,
    };
    pub(super) fn read() -> io::Result<Option<Vec<u8>>> {
        match generic_password(keychain_item(SERVICE, ACCOUNT)) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err(error()),
        }
    }
    pub(super) fn write(value: Option<&[u8]>) -> io::Result<()> {
        let item = keychain_item(SERVICE, ACCOUNT);
        if let Some(v) = value {
            set_generic_password_options(v, item).map_err(|_| error())
        } else {
            match delete_generic_password_options(item) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(_) => Err(error()),
            }
        }
    }
}

#[cfg(all(not(test), target_os = "linux"))]
mod system {
    use super::*;
    use crate::google_byoc::os_secret_tool_named;
    const LABEL: &str = "--label=Maltoria archive passwords";
    pub(super) fn read() -> io::Result<Option<Vec<u8>>> {
        os_secret_tool_named("lookup", SERVICE, ACCOUNT, None, LABEL).map_err(|_| error())
    }
    pub(super) fn write(value: Option<&[u8]>) -> io::Result<()> {
        let action = if value.is_some() { "store" } else { "clear" };
        os_secret_tool_named(action, SERVICE, ACCOUNT, value, LABEL)
            .map(|_| ())
            .map_err(|_| error())
    }
}

// An application test can never open the developer's personal credential store.
#[cfg(test)]
mod system {
    use super::*;
    static RECORD: Mutex<Option<Zeroizing<Vec<u8>>>> = Mutex::new(None);
    pub(super) fn read() -> io::Result<Option<Vec<u8>>> {
        Ok(RECORD.lock().map_err(|_| error())?.as_deref().cloned())
    }
    pub(super) fn write(value: Option<&[u8]>) -> io::Result<()> {
        *RECORD.lock().map_err(|_| error())? = value.map(|b| Zeroizing::new(b.to_vec()));
        Ok(())
    }
}

/// Reading is never a request to remember a password. The caller owns and
/// drops the snapshot when the chooser closes.
pub(crate) fn load() -> io::Result<Vec<Entry>> {
    decode(system::read()?)
}
fn edit(change: impl FnOnce(&mut Vec<Entry>) -> io::Result<bool>) -> io::Result<()> {
    let _serial = WRITER.lock().map_err(|_| error())?;
    // The lock file is empty. Registered entries are held only in the OS
    // store. Fail rather than overwriting another instance's concurrent edit.
    #[cfg(not(test))]
    let _exclusive = crate::google_byoc::writer_lock(
        std::path::Path::new("/tmp"),
        unsafe { libc::geteuid() },
        "archive-passwords",
    )?;
    let mut entries = load()?;
    if !change(&mut entries)? {
        return Ok(());
    }
    if entries.is_empty() {
        system::write(None)
    } else {
        let raw = encode(entries)?;
        system::write(Some(&raw))
    }
}

fn clean_label(label: &str) -> Option<String> {
    // A long title is still a valid label: truncate at a UTF-8 boundary.
    let label: String = label
        .chars()
        .filter(|c| !c.is_control())
        .scan(0usize, |n, c| {
            *n += c.len_utf8();
            (*n <= MAX_LABEL).then_some(c)
        })
        .collect();
    valid_label(&label).then_some(label)
}

/// Called only after successful use with an explicit local-save choice.
#[cfg(test)]
pub(crate) fn remember(label: &str, password: &str) -> io::Result<()> {
    record_use("", label, password, None, true)
}

/// Persist after verified extraction only. Picking a stored item updates its
/// usage, not its secret; an edited/new secret needs separate save consent.
pub(crate) fn record_use(game: &str, label: &str, password: &str, picked: Option<Uuid>, save: bool) -> io::Result<()> {
    if !valid_password(password) {
        return Err(invalid());
    }
    edit(|entries| {
        let mut entry = if let Some(i) = entries.iter().position(|e| e.password == password) {
            if !save && picked != Some(entries[i].id) { return Ok(false); }
            entries.remove(i)
        } else if save {
            Entry { id: Uuid::new_v4(), label: clean_label(label).ok_or_else(invalid)?,
                password: password.to_owned(), games: Vec::new() }
        } else {
            return Ok(false);
        };
        if !game.is_empty() {
            entry.games.retain(|key| key != game);
            entry.games.insert(0, game.to_owned());
            entry.games.truncate(8);
        }
        entries.insert(0, entry);
        Ok(true)
    })
}
pub(crate) fn forget(id: Uuid) -> io::Result<()> {
    edit(|entries| {
        let prev = entries.len();
        entries.retain(|e| e.id != id);
        Ok(entries.len() != prev)
    })
}

pub(crate) fn rename(id: Uuid, label: &str) -> io::Result<()> {
    let label = clean_label(label).ok_or_else(invalid)?;
    edit(|entries| {
        let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        if entry.label == label {
            return Ok(false);
        }
        entry.label = label;
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_roundtrip_prefix_and_forget_preserve_original_unicode() {
        // Synthetic values only. Never read developer credentials.
        let pw = " 示例：全角Ａ　 ";
        remember("测试作品", pw).unwrap();
        remember("另一个来源", pw).unwrap();
        let rows = load().unwrap();
        let matched: Vec<_> = rows.iter().filter(|e| e.password() == pw).collect();
        assert_eq!(matched.len(), 1);
        assert!(matched[0].matches_prefix(" 示例：全角Ａ"));
        assert!(!matched[0].matches_prefix("示例"));
        assert!(!matched[0].matches_prefix(" 示例：全角A"));
        assert_eq!(matched[0].label, "测试作品");
        assert!(rename(matched[0].id, " \n\t").is_err());
        rename(matched[0].id, "测试\n圈子").unwrap();
        let renamed = load().unwrap();
        let updated = renamed.iter().find(|e| e.id == matched[0].id).unwrap();
        assert_eq!(updated.label, "测试圈子");
        assert_eq!(updated.password(), pw);
        forget(matched[0].id).unwrap();
        assert!(!load().unwrap().iter().any(|e| e.password() == pw));
    }

    #[test]
    fn label_search_never_matches_a_secret_and_verified_use_ranks_by_game_then_recency() {
        let first = Entry::fixture("My Circle 作品集", "  夏日Ｂ  ");
        assert!(first.matches_label(" CiRcLe "));
        assert!(!first.matches_label("夏日"));
        let pw = "fixture for saved selection";
        record_use("work-a", "original label", pw, None, true).unwrap();
        let id = load().unwrap().into_iter().find(|e| e.password() == pw).unwrap().id;
        record_use("work-b", "ignored", "typed different secret", Some(id), false).unwrap();
        assert!(!load().unwrap().iter().any(|e| e.password() == "typed different secret"));
        record_use("work-b", "ignored", pw, Some(id), false).unwrap();
        let rows = load().unwrap();
        let item = rows.iter().find(|e| e.id == id).unwrap();
        assert!(item.used_for("work-a") && item.used_for("work-b"));
        assert_eq!(item.label, "original label");
        forget(id).unwrap();
    }

    #[test]
    fn vault_concurrent_updates_merge_and_labels_do_not_split_utf8() {
        let label = "题".repeat(MAX_LABEL);
        let values = ["fixture/一", "fixture/二", "fixture/三"];
        std::thread::scope(|scope| {
            for value in values {
                let label = &label;
                scope.spawn(move || remember(label, value).unwrap());
            }
        });
        let entries = load().unwrap();
        for value in values {
            let entry = entries.iter().find(|e| e.password() == value).unwrap();
            assert_eq!(entry.label, "题".repeat(MAX_LABEL / 3));
            forget(entry.id).unwrap();
        }
    }

    #[test]
    fn vault_rejects_corrupt_records_and_unrepresentable_values() {
        assert!(decode(Some(br#"{"version":2,"entries":[]}"#.to_vec())).is_err());
        assert!(decode(Some(vec![0; MAX_RECORD + 2])).is_err());
        assert!(
            encode(
                (0..=MAX_ENTRIES)
                    .map(|i| Entry::fixture("label", &i.to_string()))
                    .collect()
            )
            .is_err()
        );
        for s in ["", "\r", "one\ntwo", "\0"] {
            assert!(remember("example", s).is_err());
        }
        assert!(remember(" ", "ordinary").is_err());
    }
}
