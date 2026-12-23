//! Opt-in acceptance through the actual bundled decoder and the cloud import
//! coordinator. The provider serves only locally generated fixture bytes.
use super::{archive,ArchiveSource,ArchiveView,Binding,Provider,binding_store,data_root,test_app_window,OpenOutcome,Phase,Uuid};
use sha2::{Digest,Sha256};
use crate::archive_password_vault as vault;
use std::{fs,io,path::{Path,PathBuf},sync::{Arc,atomic::Ordering}};
use gpui_kit::TestAppContext;
use std::{
    collections::BTreeMap,
    io::Write,
    ops::Range,
    process::{Command, Stdio},
    sync::atomic::AtomicUsize,
};

struct FixtureSource {
    archives: BTreeMap<String, Vec<u8>>,
    requests: AtomicUsize,
}

impl ArchiveSource for FixtureSource {
    fn refresh(&self, object: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
        Ok(object.clone())
    }

    fn read_range(&self, object: &archive::RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        let bytes = self.archives.get(&object.item).ok_or(io::ErrorKind::NotFound)?;
        bytes.get(r.start as usize..r.end as usize)
            .map(<[u8]>::to_vec)
            .ok_or(io::ErrorKind::UnexpectedEof.into())
    }
}

fn bundled_helper() -> PathBuf {
    let executable = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let dir = executable.parent().unwrap();
    #[cfg(target_os = "macos")]
    let helper = dir.join("../Helpers/7zz");
    #[cfg(not(target_os = "macos"))]
    let helper = dir.join("7zz");
    assert!(helper.is_file(), "place the verified official decoder in the test executable's bundle layout");
    fs::canonicalize(helper).unwrap()
}

// Synthetic fixture password only; use the stdin interaction instead of argv.
// Child output is discarded and no password is emitted in an assertion.
fn protected_archive(
    helper: &Path, directory: &Path, name: &str, member: &str, content: &[u8], password: &str,
) -> Vec<u8> {
    let source = directory.join(member);
    fs::write(&source, content).unwrap();
    let path = directory.join(name);
    let mut child = Command::new(helper)
        .current_dir(directory)
        .args(["a", "-t7z", "-mhe=on", "-p", "-y"])
        .arg(&path)
        .arg(member)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn().expect("start genuine fixture decoder");
    {
        let mut input = child.stdin.take().unwrap();
        for _ in 0..2 {
            writeln!(input, "{password}").unwrap();
        }
    }
    assert!(child.wait().unwrap().success(), "generate protected archive");
    fs::read(path).unwrap()
}

fn cached_bytes(v: &ArchiveView) -> BTreeMap<PathBuf, Vec<u8>> {
    v.batch.as_ref().expect("verified downloaded batch").files().iter()
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect()
}

#[gpui_kit::test]
#[ignore = "requires pinned real bundled 7zz next to the GPUI test executable (macOS ../Helpers/7zz)"]
fn packaged_decoder_retries_each_protected_group_without_downloading_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let helper = bundled_helper();
    let fixture_dir = data_root().unwrap().join(format!("protected-ui-{}", Uuid::new_v4()));
    fs::create_dir(&fixture_dir).unwrap();

    // Two independent volume groups with distinct passwords, including a
    // non-executable test payload named game.exe. No user files or real games.
    const A: &str = "虚构测试密钥甲：夏日";
    const B: &str = "虚构测试密钥乙：星空";
    let first = protected_archive(&helper, &fixture_dir, "alpha.7z", "game.exe", b"MZfixture only", A);
    let second = protected_archive(&helper, &fixture_dir, "beta.7z", "story.dat", b"test data", B);
    let objects = [("alpha.7z", &first), ("beta.7z", &second)].into_iter().map(|(name, bytes)| {
        archive::RemoteObject {
            provider: Provider::GoogleDrive,
            account: "fixture-account".into(),
            drive: "fixture-drive".into(),
            item: name.into(),
            revision: "1".into(),
            name: name.into(),
            length: bytes.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(bytes))),
            quick_xor: None,
            parent_key: None,
        }
    }).collect();
    let binding = Binding::new(objects).unwrap().with_selected_groups(vec![0, 1], 0).unwrap();
    let source = Arc::new(FixtureSource {
        archives: [("alpha.7z".into(), first), ("beta.7z".into(), second)].into_iter().collect(),
        requests: AtomicUsize::new(0),
    });
    let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
    binding_store().unwrap().save(&key, &binding).unwrap();

    let w = test_app_window(cx);
    w.update(cx, |app, _, cx| {
        assert_eq!(app.open_archive_view_mode(
            "Protected fixture".into(), key, fixture_dir.to_str().unwrap().into(),
            None, true, false, cx,
        ), OpenOutcome::Opened);
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
    w.update(cx, |app, _, cx| {
        app.cloud_archive_view.as_mut().unwrap().foreground_install_intent = true;
        app.enqueue_parallel_download(source.clone(), cx);
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());

    let (first_group, first_name, downloaded) = w.update(cx, |app, _, cx| {
        let view = app.cloud_archive_view.as_ref().unwrap();
        assert!(view.prepared.is_none() && view.committed.is_none());
        let (_, group, name) = view.passwords.waiting.as_ref().expect("password required");
        let waiting = (*group, name.clone(), cached_bytes(view));
        app.accept_archive_password("wrong fixture password".into(), cx);
        waiting
    }).unwrap();
    let request_count = source.requests.load(Ordering::SeqCst);
    assert!(request_count >= 2 && downloaded.len() == 2);
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
    w.update(cx, |app, window, cx| {
        let view = app.cloud_archive_view.as_ref().unwrap();
        let (_, group, name) = view.passwords.waiting.as_ref().expect("retry same group");
        assert_eq!(*group, first_group);
        assert_eq!(*name, first_name);
        assert_eq!(cached_bytes(view), downloaded);
        assert!(view.prepared.is_none() && view.committed.is_none());
        let value = match name.as_str() {
            "alpha.7z" => A,
            "beta.7z" => B,
            _ => panic!("expected one of the fixture archive names"),
        };
        // Opt in only for the first correct submission. Later groups retain
        // the default, and staging (not a field change) is the save boundary.
        app.cloud_archive_view.as_mut().unwrap().passwords.picker.set_remember(true);
        let field = app.archive_password_field(window, cx).expect("real archive password field");
        field.update(cx, |input, cx| input.set_value(value, window, cx));
        super::password_input::submit(app, &field, window, cx);
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
    w.update(cx, |app, window, cx| {
        let view = app.cloud_archive_view.as_ref().unwrap();
        // Correct credentials for one group must carry through its retry, but
        // must not get sent by accident to another independent group.
        let (_, group, name) = view.passwords.waiting.as_ref().expect("password for second group");
        assert_ne!(*group, first_group);
        assert_ne!(*name, first_name);
        assert!(!vault::load().unwrap().iter().any(|entry| matches!(entry.password(), A | B)));

        assert_eq!(cached_bytes(view), downloaded);
        assert!(view.prepared.is_none() && view.committed.is_none());
        let value = match name.as_str() {
            "alpha.7z" => A,
            "beta.7z" => B,
            _ => panic!("expected one of the fixture archive names"),
        };
        let field = app.archive_password_field(window, cx).expect("real archive password field");
        field.update(cx, |input, cx| input.set_value(value, window, cx));
        super::password_input::submit(app, &field, window, cx);
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
    w.update(cx, |app, _, _| {
        let view = app.cloud_archive_view.as_ref().unwrap();
        assert!(view.passwords.waiting.is_none());
        assert_eq!(source.requests.load(Ordering::SeqCst), request_count);
        assert_eq!(cached_bytes(view), downloaded);
        assert!(view.committed.is_none(), "no registration before explicit executable choice");
        assert_eq!(view.durable.as_ref().unwrap().job.phase, Phase::AwaitingReview);
        let stage = view.prepared.as_ref().expect("ready for manual entrypoint choice");
        assert_eq!(stage.entrypoints(), &[PathBuf::from("game.exe")]);
    }).unwrap();
    let (saved, unsaved) = if first_name == "alpha.7z" { (A, B) } else { (B, A) };
    crate::saves::await_save_worker(cx, w, |_| {
        !vault::load().unwrap().iter().any(|entry| entry.password() == saved)
    });
    let entries = vault::load().unwrap();
    let chosen = entries.iter().find(|entry| entry.password() == saved).unwrap();
    assert_eq!(chosen.label, first_name);
    assert!(!entries.iter().any(|entry| entry.password() == unsaved));
    vault::forget(chosen.id).unwrap();
}
