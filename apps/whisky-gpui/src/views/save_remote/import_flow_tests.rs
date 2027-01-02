// Exercise the UI's actual retrieve action using two on-disk repositories and
// a local folder provider. The sole fake is the current game's helper response.
use super::{Destination, Job, Remote, WhiskyApp, PathBuf};
use crate::views::global_saves::Tab;
use crate::state::PreviewPage;
use maltoria_saves::{Repository, Trigger, identity::{self, CatalogEntry, EntryKey, Work}};
use std::fs;
use uuid::Uuid;

#[gpui_kit::test]
fn retrieved_snapshots_follow_only_the_requested_review(cx: &mut gpui_kit::TestAppContext) {
    retrieved_snapshots_follow_only_the_requested_review_scenario(cx);
}

fn retrieved_snapshots_follow_only_the_requested_review_scenario(cx: &mut gpui_kit::TestAppContext) {
    cx.executor().allow_parking();
    let root = std::env::temp_dir().canonicalize().unwrap().join(Uuid::new_v4().to_string());
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    let _temp = Temp(root.clone());
    let live = root.join("bottle");
    let game_dir = live.join("game");
    let save = game_dir.join("save");
    fs::create_dir_all(&save).unwrap();
    fs::write(save.join("slot"), b"archived").unwrap();
    let context = CatalogEntry {
        key: EntryKey { container: live.display().to_string(), entry: "selected".into() },
        work: Work { title: "Fixture".into(), ..Default::default() },
        game_directory: Some(game_dir), backend: "wine".into(), container_name: "Fixture".into(),
        active_prefix: Some(live), scope_path: None, profile_user: None, executable: None, account: None,
    };
    let source = Repository::open(root.join("source")).unwrap();
    let (a, pins) = identity::resolve_current(source.root(), &context, std::slice::from_ref(&save)).unwrap();
    let first = source.lock().unwrap().capture(&a,&pins,Trigger::Manual,false, |_| Ok(())).unwrap().snapshot;
    let mut other = context.clone();
    other.key.entry = "second".into();
    other.work.title = "Another fixture".into();
    let game_b = root.join("bottle/game-b");
    let save_b = game_b.join("save");
    fs::create_dir_all(&save_b).unwrap();
    fs::write(save_b.join("slot"), b"another game").unwrap();
    other.game_directory = Some(game_b);
    let (b, pins_b) = identity::resolve_current(source.root(), &other, std::slice::from_ref(&save_b)).unwrap();
    let second = source.lock().unwrap().capture(&b,&pins_b,Trigger::Manual,false, |_| Ok(())).unwrap().snapshot;
    let cloud = root.join("folder-provider");
    fs::create_dir(&cloud).unwrap();
    let version = Remote::folder(&cloud).unwrap().publish(&source,&Uuid::new_v4().to_string(),
        &[first.id.clone(), second.id.clone()]).unwrap();
    fs::write(save.join("slot"), b"local progress").unwrap();
    let local = Repository::open(root.join("local/repository-v1")).unwrap();
    cx.update(|app| { gpui_kit::init(app); crate::bind_shortcuts(app); });
    let (_tx, rx) = smol::channel::unbounded();
    let key = context.key.clone();
    let bridge = crate::bridge::BridgeSupervisor::for_save_fixture(context);
    let win = cx.add_window(|w, cx| WhiskyApp::new_with_bridge(w,cx,bridge,rx,false));
    let settle = |cx: &mut gpui_kit::TestAppContext| crate::saves::await_save_worker(cx,win,|app|
        app.save_remote_in_flight.is_some() || app.save_restore.busy() || app.global_saves.refreshing());
    win.update(cx, |app,_,cx| {
        app.preview.page = PreviewPage::Saves;
        app.global_saves.use_fixture(local.root().to_owned());
        app.global_saves.open_remote_for_test();
        app.save_remote.destination = Some(Destination::Folder(cloud.clone()));
        app.run_remote(Job::Retrieve(version.clone(),Some(first.id.clone()), false),cx);
    }).unwrap();
    settle(cx);
    assert!(local.read_snapshot(&first.id).is_ok());
    win.update(cx, |app,_,cx| {
        assert!(app.global_saves.remote_tab_active());
        assert!(app.save_restore.reviewed_imports().0.is_empty());
        app.run_remote(Job::Retrieve(version.clone(),None,true),cx);
        // Leave and return before completion: import the bytes, but don't
        // resurrect the old action even though this is now the same tab.
        app.navigate_saves(Tab::Library,cx);
        app.navigate_saves(Tab::Remote,cx);
    }).unwrap();
    settle(cx);
    win.update(cx, |app,_,cx| {
        assert!(app.global_saves.remote_tab_active());
        assert!(app.save_restore.reviewed_imports().0.is_empty());
        app.run_remote(Job::Retrieve(version.clone(),None,true),cx);
    }).unwrap();
    settle(cx);
    win.update(cx, |app,_,cx| {
        let (mut ids, paths) = app.save_restore.reviewed_imports();
        ids.sort();
        let mut expected = vec![first.id.clone(),second.id.clone()];
        expected.sort();
        assert_eq!(ids, expected);
        assert!(paths.is_none(), "a batch opens the list, not an arbitrary game");
        assert!(!app.global_saves.remote_tab_active());
        app.open_global_saves_for_game(&key.container, &key.entry, cx);
        app.navigate_saves(Tab::Remote,cx);
        app.run_remote(Job::Retrieve(version.clone(),Some(first.id.clone()),true),cx);
    }).unwrap();
    settle(cx);
    win.update(cx, |app,_,_| {
        let (ids,paths) = app.save_restore.reviewed_imports();
        assert_eq!(ids, [first.id.clone()]);
        assert_eq!(paths, Some(vec![save.display().to_string()]));
        assert!(!app.global_saves.remote_tab_active());
    }).unwrap();
    assert_eq!(fs::read(save.join("slot")).unwrap(), b"local progress", "preview does not restore");
}
