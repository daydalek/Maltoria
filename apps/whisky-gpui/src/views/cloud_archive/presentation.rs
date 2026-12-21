//! Device-local presentation belongs to a Work UUID, not its title, thumbnail
//! path, current install directory, or cloud archive binding.
use crate::bridge::dto::MetadataDto;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_SNAPSHOT: usize = 512 * 1024;
const MAX_COVER: u64 = 30 * 1024 * 1024;
const MAX_CHARACTER_IMAGES: usize = 256;
pub(super) const OPERATION: &str = "cloud-details";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct SelectedSource {
    source: String,
    #[serde(rename = "sourceID")]
    source_id: String,
    language: String,
}

impl SelectedSource {
    pub(super) fn from_hit(raw: &serde_json::Value, language: &str) -> Option<Self> {
        let source = raw.get("source")?.as_str()?;
        let id = raw.get("sourceID")?.as_str()?;
        let source_id = match source {
            "steam" | "bangumi" => decimal(id),
            "vndb" => id.strip_prefix('v').is_some_and(decimal),
            "ymgal" | "nextmoe" => {
                !id.is_empty()
                    && id.len() <= 80
                    && id
                        .bytes()
                        .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'-' | b'_'))
            }
            _ => false,
        };
        if !source_id
            || !matches!(
                language,
                "zh-Hans" | "ja" | "en" | "ko" | "fr" | "es" | "it" | "de" | "ru"
            )
        {
            return None;
        }
        Some(Self {
            source: source.into(),
            source_id: id.into(),
            language: language.into(),
        })
    }

    fn matches(&self, value: &MetadataDto) -> bool {
        value.extra.get("source").and_then(|v| v.as_str()) == Some(self.source.as_str())
            && value.extra.get("sourceID").and_then(|v| v.as_str()) == Some(self.source_id.as_str())
    }
}

fn decimal(id: &str) -> bool {
    !id.is_empty() && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Presentation {
    work: Uuid,
    selection: SelectedSource,
    #[serde(default)]
    cover: Option<OwnedCover>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    character_images: BTreeMap<String, String>,
    #[serde(default)]
    hydrated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
struct OwnedCover(Uuid);

impl OwnedCover {
    fn path(self, bottle: &Path) -> Option<PathBuf> {
        if self.0.get_version_num() != 4 || !bottle.is_absolute() {
            return None;
        }
        // Store only the receipt's generated file identity. An absolute path
        // or a transient search thumbnail cannot become an owned cover.
        let metadata = bottle.join("Game Metadata");
        let covers = metadata.join("Custom Covers");
        for dir in [bottle, metadata.as_path(), covers.as_path()] {
            if !fs::symlink_metadata(dir).ok()?.file_type().is_dir() {
                return None;
            }
        }
        let file = covers.join(self.0.hyphenated().to_string().to_ascii_uppercase());
        let meta = fs::symlink_metadata(&file).ok()?;
        (meta.is_file() && (1..=MAX_COVER).contains(&meta.len())).then_some(file)
    }
}

fn cached_character_image_path(bottle: &Path, leaf: &str) -> Option<PathBuf> {
    if !bottle.is_absolute() || !maltoria_saves::is_hash(leaf) {
        return None;
    }
    let metadata = bottle.join("Game Metadata");
    let covers = metadata.join("Covers");
    for dir in [bottle, metadata.as_path(), covers.as_path()] {
        if !fs::symlink_metadata(dir).ok()?.file_type().is_dir() {
            return None;
        }
    }
    let file = covers.join(leaf);
    let meta = fs::symlink_metadata(&file).ok()?;
    (meta.is_file() && (1..=MAX_COVER).contains(&meta.len())).then_some(file)
}

fn validated_character_images(
    bottle: &Path,
    raw: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    raw.into_iter()
        .filter(|(id, leaf)| {
            !id.is_empty()
                && id.len() <= 128
                && !id.chars().any(char::is_control)
                && cached_character_image_path(bottle, leaf).is_some()
        })
        .take(MAX_CHARACTER_IMAGES)
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Hydrated {
    #[serde(rename = "workID")]
    work_id: Uuid,
    selection: SelectedSource,
    metadata: MetadataDto,
    #[serde(rename = "coverID")]
    cover_id: Option<OwnedCover>,
    #[serde(default)]
    character_images: BTreeMap<String, String>,
}

impl Presentation {
    pub(super) fn new(work: Uuid, selection: SelectedSource) -> Self {
        Self {
            work,
            selection,
            cover: None,
            character_images: BTreeMap::new(),
            hydrated: false,
        }
    }

    pub(super) fn request(&self) -> &SelectedSource {
        &self.selection
    }

    pub(super) fn cover_path(&self, work: Uuid, bottle: &Path) -> Option<PathBuf> {
        (work == self.work)
            .then_some(self.cover)
            .flatten()?
            .path(bottle)
    }

    pub(super) fn character_image_paths(
        &self,
        work: Uuid,
        bottle: &Path,
    ) -> BTreeMap<String, String> {
        if work != self.work {
            return BTreeMap::new();
        }
        self.character_images
            .iter()
            .filter_map(|(id, leaf)| {
                let path = cached_character_image_path(bottle, leaf)?;
                Some((id.clone(), path.to_string_lossy().into_owned()))
            })
            .collect()
    }

    /// One already-selected provider's details fill missing values. Existing
    /// user fields (including intentionally cleared manual fields) win. No
    /// network is involved in application to the catalogue or a later install.
    pub(super) fn accept(
        &mut self,
        work: Uuid,
        bottle: &Path,
        existing: Option<&MetadataDto>,
        mut reply: Hydrated,
    ) -> Option<MetadataDto> {
        if self.work != work
            || reply.work_id != work
            || self.selection != reply.selection
            || !self.selection.matches(&reply.metadata)
            || reply
                .metadata
                .extra
                .get("displayLanguage")
                .is_some_and(|language| language.as_str() != Some(self.selection.language.as_str()))
        {
            return None;
        }
        let images = validated_character_images(bottle, reply.character_images);
        if self.hydrated {
            let new_cover = self
                .cover_path(work, bottle)
                .is_none()
                .then(|| reply.cover_id.filter(|c| c.path(bottle).is_some()))
                .flatten();
            let fill_images = self.character_images.is_empty() && !images.is_empty();
            if new_cover.is_none() && !fill_images {
                return None;
            }
            let metadata = existing?.clone();
            if let Some(cover) = new_cover {
                self.cover = Some(cover);
            }
            if fill_images {
                self.character_images = images;
            }
            return Some(metadata);
        }
        clean_discovered(&mut reply.metadata);
        if serde_json::to_vec(&reply.metadata).ok()?.len() > MAX_SNAPSHOT {
            return None;
        }
        let before = existing.cloned().unwrap_or_default();
        let merged = merge_missing(before, reply.metadata);
        if serde_json::to_vec(&merged).ok()?.len() > MAX_SNAPSHOT {
            return None;
        }
        self.cover = self
            .cover
            .or(reply.cover_id.filter(|cover| cover.path(bottle).is_some()));
        if self.character_images.is_empty() && !images.is_empty() {
            self.character_images = images;
        }
        self.hydrated = true;
        Some(merged)
    }
}

fn clean_discovered(metadata: &mut MetadataDto) {
    metadata
        .extra
        .retain(|key, _| matches!(key.as_str(), "source" | "sourceID" | "displayLanguage"));
    metadata.provenance.clear();
    for character in metadata.characters.iter_mut().flatten() {
        character.image_url = None;
    }
}

fn merge_missing(mut existing: MetadataDto, discovered: MetadataDto) -> MetadataDto {
    macro_rules! fill_text {
        ($field:ident, $key:literal) => {
            if existing
                .$field
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
                && !existing.provenance.get($key).is_some_and(|p| p.manual)
            {
                existing.$field = discovered.$field;
            }
        };
    }
    fill_text!(title, "title");
    fill_text!(original_title, "originalTitle");
    fill_text!(summary, "summary");
    fill_text!(developer, "developer");
    fill_text!(release_date, "releaseDate");
    fill_text!(series, "series");
    fill_text!(sort_title, "sortTitle");
    fill_text!(notes, "notes");
    if existing.alternate_titles.is_none()
        && !existing
            .provenance
            .get("alternateTitles")
            .is_some_and(|p| p.manual)
    {
        existing.alternate_titles = discovered.alternate_titles;
    }
    if existing.characters.is_none()
        && !existing
            .provenance
            .get("characters")
            .is_some_and(|p| p.manual)
    {
        existing.characters = discovered.characters;
    }
    for (name, value) in discovered.extra {
        existing.extra.entry(name).or_insert(value);
    }
    existing
}

/// Derive display from an already-verified receipt association. The real
/// Bridge entry keeps its launch identity and state; no store or network is
/// edited, and a manually changed local cover never aliases the Work file.
pub(super) fn overlay_installed(
    game: &mut crate::model::Game,
    title: &str,
    metadata: Option<&MetadataDto>,
    cover: Option<PathBuf>,
    character_images: BTreeMap<String, String>,
) {
    let manual = |key: &str| game.metadata.as_ref().is_some_and(|snapshot| {
        snapshot.provenance.get(key).is_some_and(|origin| origin.manual)
    });
    let local_title = manual("title") || manual("basic") || game.metadata.as_ref()
        .and_then(|snapshot| snapshot.title.as_deref()).is_some_and(|value| !value.trim().is_empty());
    let local_cover = manual("cover") || game.art.as_ref().is_some_and(|art| {
        let owned = Path::new(&game.container).join("Game Metadata/Custom Covers");
        art.parent() == Some(owned.as_path())
            && art.file_name().and_then(|name| name.to_str()).is_some_and(|name|
                Uuid::parse_str(name).is_ok()
            )
    });
    if !local_title {
        game.title = title.to_owned();
    }
    if !local_cover && let Some(cover) = cover {
        game.art = Some(cover);
    }
    for (id, path) in character_images {
        game.character_images.entry(id).or_insert(path);
    }
    let Some(discovered) = metadata else { return };
    let merged = merge_missing(game.metadata.take().unwrap_or_default(), discovered.clone());
    if game.original_title.is_none() { game.original_title = merged.original_title.clone(); }
    if game.studio.is_none() { game.studio = merged.developer.clone(); }
    if game.description.is_none() { game.description = merged.summary.clone(); }
    if game.release.is_none() { game.release = merged.release_date.clone(); }
    if game.series.is_none() { game.series = merged.series.clone(); }
    if game.sort_title.is_none() { game.sort_title = merged.sort_title.clone(); }
    if game.notes.is_none() { game.notes = merged.notes.clone(); }
    if game.characters.is_empty() {
        game.characters = merged.characters.clone().unwrap_or_default();
    }
    if game.alternate_titles.is_empty() {
        game.alternate_titles = merged.alternate_titles.clone().unwrap_or_default();
    }
    game.metadata = Some(merged);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::dto::MetadataProvenanceDto;
    use serde_json::json;

    fn source(id: &str) -> SelectedSource {
        SelectedSource::from_hit(&json!({"source":"steam","sourceID":id}), "en").unwrap()
    }

    fn details(work: Uuid, id: &str, language: &str) -> Hydrated {
        serde_json::from_value(json!({
            "workID": work,
            "selection": {"source":"steam","sourceID":id,"language":language},
            "metadata": {
                "source": "steam", "sourceID": id, "title": "Same title",
                "developer": "Discovered", "summary": "Description",
                "coverURL":"https://fixture.invalid/transient.png",
                "characters":[{"name":"Fixture","imageURL":"https://fixture.invalid/unowned.png"}]
            }
        }))
        .unwrap()
    }

    #[test]
    fn same_title_does_not_transfer_metadata_between_works_or_locales() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let path = Path::new("/synthetic-bottle");
        let mut first = Presentation::new(a, source("123"));
        let mut second = Presentation::new(b, source("456"));
        assert!(
            first
                .accept(a, path, None, details(b, "456", "en"))
                .is_none()
        );
        assert!(
            first
                .accept(a, path, None, details(a, "123", "ja"))
                .is_none()
        );
        assert!(
            second
                .accept(b, path, None, details(a, "123", "en"))
                .is_none()
        );
        let mut wrong_language = details(a, "123", "en");
        wrong_language
            .metadata
            .extra
            .insert("displayLanguage".into(), json!("ja"));
        assert!(first.accept(a, path, None, wrong_language).is_none());
        let metadata = first
            .accept(a, path, None, details(a, "123", "en"))
            .unwrap();
        assert_eq!(metadata.summary.as_deref(), Some("Description"));
        assert!(metadata.extra.get("coverURL").is_none());
        assert!(metadata.characters.unwrap()[0].image_url.is_none());
        assert!(
            first
                .accept(a, path, None, details(a, "123", "en"))
                .is_none()
        );
    }

    #[test]
    fn fills_only_missing_fields_and_preserves_manual_clears() {
        let work = Uuid::new_v4();
        let mut presentation = Presentation::new(work, source("123"));
        let mut existing = MetadataDto {
            developer: Some("Local edit".into()),
            ..Default::default()
        };
        existing.provenance.insert(
            "summary".into(),
            MetadataProvenanceDto {
                source: None,
                manual: true,
            },
        );
        let output = presentation
            .accept(
                work,
                Path::new("/synthetic-bottle"),
                Some(&existing),
                details(work, "123", "en"),
            )
            .unwrap();
        assert_eq!(output.developer.as_deref(), Some("Local edit"));
        assert!(output.summary.is_none() && output.provenance["summary"].manual);
    }

    #[test]
    fn projection_keeps_manual_cover_and_title_without_touching_work_bytes_or_launch_binding() {
        use crate::model::Game;
        let root = std::env::temp_dir().join(format!("maltoria-handoff-fixture-{}", Uuid::new_v4()));
        let covers = root.join("Game Metadata/Custom Covers");
        fs::create_dir_all(&covers).unwrap();
        let cloud = covers.join(Uuid::new_v4().to_string());
        let custom = covers.join(Uuid::new_v4().to_string());
        fs::write(&cloud, b"owned canonical Work cover").unwrap();
        fs::write(&custom, b"user-selected local cover").unwrap();
        let executable = root.join("synthetic.exe");
        let mut game = Game {
            id: "folder:fixture-real-id".into(),
            identity: "fixture-local-identity".into(),
            container: root.to_string_lossy().into_owned(),
            executable: Some(executable.clone()),
            title: "Manual title".into(),
            art: Some(custom.clone()),
            is_folder: true,
            metadata: Some(MetadataDto {
                title: Some("Manual title".into()),
                ..Default::default()
            }),
            ..Game::default()
        };
        let cloud_meta = MetadataDto { summary: Some("Catalogue synopsis".into()), ..Default::default() };
        for _ in 0..2 {
            overlay_installed(&mut game, "Original title", Some(&cloud_meta), Some(cloud.clone()), BTreeMap::new());
        }
        assert_eq!(game.id, "folder:fixture-real-id");
        assert_eq!(game.identity, "fixture-local-identity");
        assert_eq!(game.executable, Some(executable));
        assert_eq!(game.title, "Manual title");
        assert_eq!(game.art, Some(custom.clone()));
        assert_eq!(game.description.as_deref(), Some("Catalogue synopsis"));
        assert_eq!(fs::read(&cloud).unwrap(), b"owned canonical Work cover");
        assert_eq!(fs::read(&custom).unwrap(), b"user-selected local cover");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn owned_cover_is_a_work_scoped_receipt_in_the_existing_store() {
        use std::os::unix::fs::symlink;
        let work = Uuid::new_v4();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!("maltoria-cover-fixture-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let bottle = Fixture(root);
        let dir = bottle.0.join("Game Metadata/Custom Covers");
        fs::create_dir_all(&dir).unwrap();
        let owned = OwnedCover(Uuid::new_v4());
        let file = dir.join(owned.0.to_string().to_ascii_uppercase());
        let diff = bottle.0.join("elsewhere");
        fs::write(&diff, b"fixture").unwrap();
        symlink(&diff, &file).unwrap();
        assert!(owned.path(&bottle.0).is_none());
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"fixture bytes already accepted by the helper").unwrap();
        let mut reply = details(work, "123", "en");
        reply.cover_id = Some(owned);
        let mut presentation = Presentation::new(work, source("123"));
        let mut text = presentation.accept(work, &bottle.0, None, details(work, "123", "en")).unwrap();
        assert!(presentation.cover_path(work, &bottle.0).is_none());
        text.title = Some("Locally edited".to_owned());
        let merged = presentation.accept(work, &bottle.0, Some(&text), reply).unwrap();
        assert_eq!(merged.title, text.title);
        assert_eq!(presentation.cover_path(work, &bottle.0), Some(file));
        assert!(presentation.cover_path(Uuid::new_v4(), &bottle.0).is_none());
    }

    #[test]
    fn character_images_resolve_only_regular_hashed_files_under_covers_cache() {
        use std::os::unix::fs::symlink;
        let work = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("maltoria-char-img-fixture-{}", Uuid::new_v4()));
        let covers = root.join("Game Metadata/Covers");
        fs::create_dir_all(&covers).unwrap();
        let valid_leaf = "a".repeat(64);
        let symlink_leaf = "b".repeat(64);
        let valid_file = covers.join(&valid_leaf);
        let target = root.join("outside.png");
        fs::write(&valid_file, b"portrait bytes").unwrap();
        fs::write(&target, b"outside bytes").unwrap();
        symlink(&target, covers.join(&symlink_leaf)).unwrap();

        let mut reply = details(work, "123", "en");
        reply.character_images.insert("char-1".into(), valid_leaf.clone());
        reply.character_images.insert("char-sym".into(), symlink_leaf);
        reply.character_images.insert("char-bad".into(), "../escape.png".into());

        let mut presentation = Presentation::new(work, source("123"));
        presentation.accept(work, &root, None, reply).unwrap();
        let resolved = presentation.character_image_paths(work, &root);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved.get("char-1").map(String::as_str), valid_file.to_str());
        assert!(presentation.character_image_paths(Uuid::new_v4(), &root).is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
