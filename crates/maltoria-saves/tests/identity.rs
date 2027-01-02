use maltoria_saves::identity::*;
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
fn fixture() -> (TempDir, PathBuf, CatalogEntry) {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let repo = base.join("repository");
    fs::create_dir(&repo).unwrap();
    let bottle = base.join("private-user/bottle");
    fs::create_dir_all(&bottle).unwrap();
    let g = bottle.join("ゲーム");
    fs::create_dir(&g).unwrap();
    let c = CatalogEntry {
        key: EntryKey {
            container: bottle.to_string_lossy().into(),
            entry: "steam:007".into(),
        },
        work: Work {
            title: "Same".into(),
            source: "steam".into(),
            launch_steam_app_id: Some("007".into()),
            bindings: [
                ("steam".into(), "124".into()),
                ("future".into(), "J-0007".into()),
            ]
            .into(),
            ..Default::default()
        },
        container_name: "Bottle A".into(),
        profile_user: None, active_prefix: None, game_directory: Some(g),
        executable: None,
        backend: "wine".into(),
        account: None,
        scope_path: None,
    };
    (tmp, repo, c)
}
fn dir(p: PathBuf) -> PathBuf {
    fs::create_dir_all(&p).unwrap();
    p.canonicalize().unwrap()
}
#[test]
fn presets_rebase_without_copying_paths_or_overriding_manual_choices() {
    let (_a, source, original) = fixture();
    let old = dir(original.game_directory.as_ref().unwrap().join("Save"));
    let (game, roots) = resolve_current(&source, &original, &[old.clone()]).unwrap();
    let preset = presets::Preset {
        game: game.clone(), created_ms: 10,
        locations: roots.into_iter().map(|s| s.location).collect(),
    };
    let (_b, repo, ctx) = fixture();
    let expected = ctx.game_directory.as_ref().unwrap().join("Save");
    assert_eq!(presets::plan(&repo, &ctx, &preset).unwrap(), [expected.clone()]);
    assert!(!expected.exists());
    assert!(current(&repo, &ctx).unwrap().is_none());
    let prepared = presets::prepare(&repo,&ctx,&preset).unwrap();
    prepared.publish(&repo).unwrap();
    let local = prepared.game;
    assert_ne!(local.install_id, game.install_id);
    assert_eq!(current(&repo, &ctx).unwrap().unwrap().1, [expected.clone()]);
    assert!(!expected.exists(), "binding does not create a placeholder");
    fs::create_dir(&expected).unwrap();
    assert_ne!(old, expected);
    resolve_current(&repo, &ctx, &[]).unwrap();
    assert!(presets::prepare(&repo, &ctx, &preset).unwrap().review_binding);
    let shortcuts = presets::shortcuts(&ctx);
    assert_eq!(presets::learned(&repo, &ctx, &shortcuts).unwrap(), [expected]);
}

#[test]
fn rebase_uses_current_prefix_username_container_and_scoped_alias() {
    let (t,repo,mut ctx)=fixture();
    let bottle=PathBuf::from(&ctx.key.container);
    let scope=t.path().join("custom-data/runtime");
    let active=scope.join("wine64-prefix");
    let docs=active.join("drive_c/users/new-name/Documents");
    dir(docs.clone());
    dir(bottle.join("drive_c/users/old-name/Documents"));
    ctx.scope_path=Some(scope);ctx.active_prefix=Some(active.clone());ctx.backend="adv-run-custom".into();
    let loc=|root:&str,relative:&str|maltoria_saves::Location{
        root:root.into(),relative:relative.into(),id:maltoria_saves::new_id(),label:"file".into(),..Default::default()
    };
    let mapped=mapping::map_location(&ctx,&loc("container","drive_c/users/Original/Documents/珍しい会社/記録/slots")).unwrap();
    assert_eq!(mapped.physical, docs.join("珍しい会社/記録/slots"));
    assert!(!mapped.physical.exists());
    assert_eq!(mapping::map_location(&ctx,&loc("container","private-layout/odd-name")).unwrap().physical,active.join("private-layout/odd-name"));
    let actual=dir(docs.join("real"));
    symlink(&actual,docs.join("alias")).unwrap();
    assert_eq!(mapping::map_location(&ctx,&loc("documents","alias/nested/slots")).unwrap().physical, actual.join("nested/slots"));
    symlink(&repo,docs.join("outside")).unwrap();
    assert!(mapping::map_location(&ctx,&loc("documents","outside/nested/file")).is_err());
}

#[test]
fn reinstall_can_reclaim_stale_matching_binding_but_not_a_live_other_game() {
    let (t,repo,old0)=fixture();
    let mut old=old0; old.work.original_title=Some("Original".into());
    old.executable=Some(t.path().join("gone.exe"));
    let save=dir(old.game_directory.as_ref().unwrap().join("UserData"));
    let (prior,_)=resolve_current(&repo,&old,std::slice::from_ref(&save)).unwrap();
    let mut new=old.clone();new.key.entry="replacement".into();new.work.bindings.clear();
    new.executable=Some(t.path().join("new.exe"));fs::write(new.executable.as_ref().unwrap(),b"new").unwrap();
    let (now,_)=resolve_picked(&repo,&new,std::slice::from_ref(&save),std::slice::from_ref(&save),false).unwrap();
    assert_ne!(now.install_id,prior.install_id);
    let r=Registry::read(&repo).unwrap();let historical=r.installations.iter().find(|i|i.id==prior.install_id).unwrap();
    assert!(historical.sets[0].locations.is_empty());assert_eq!(historical.sets[0].retired.len(),1);
    let mut other=new.clone();other.key.entry="unrelated".into();other.work.original_title=Some("Different".into());
    other.work.launch_steam_app_id=Some("999".into());
    assert!(resolve_picked(&repo,&other,std::slice::from_ref(&save),std::slice::from_ref(&save),false).is_err());
}
#[test]
fn container_shortcuts_distinguish_profiles_and_never_guess_a_user() {
    let (_tmp, repo, ctx) = fixture();
    let users = Path::new(&ctx.key.container).join("drive_c/users");
    let docs = dir(users.join("alice/Documents"));
    dir(users.join("alice/Saved Games"));
    for sub in ["Local", "LocalLow", "Roaming"] {
        dir(users.join("alice/AppData").join(sub));
    }
    dir(users.join("Public/Documents"));
    let shortcuts = presets::shortcuts(&ctx);
    assert_eq!(shortcuts.len(), 6);
    assert!(shortcuts.iter().any(|s| s.path == docs && s.profile == "alice"));
    let mut preset = presets::Preset {
        game: maltoria_saves::GameIdentity {
            install_id: maltoria_saves::new_id(), set_id: maltoria_saves::new_id(),
            ..presets::lookup_identity(&ctx)
        },
        locations: vec![maltoria_saves::Location {
            single_file: false,
            id: maltoria_saves::new_id(), root: "documents".into(), relative: "Same".into(), label: "Same".into(),
        }],
        created_ms: 1,
    };
    assert_eq!(presets::plan(&repo, &ctx, &preset).unwrap(), [docs.join("Same")]);
    dir(users.join("bob/Documents"));
    assert!(presets::plan(&repo, &ctx, &preset).is_err());
    for (root, path) in [("game", "../Save"), ("container", "drive_c/windows/system32"), ("documents", "Browser"),
        ("custom", "Save"), ("game", ""), ("game", "/Save")] {
        preset.locations[0].root = root.into();
        preset.locations[0].relative = path.into();
        assert!(presets::plan(&repo, &ctx, &preset).is_err());
    }
    preset.locations[0].root = "game".into();
    preset.locations[0].relative = "Save".into();
    symlink(&docs, ctx.game_directory.as_ref().unwrap().join("Save")).unwrap();
    assert!(presets::prepare(&repo, &ctx, &preset).is_err());
    assert!(current(&repo, &ctx).unwrap().is_none());
}

#[test]
fn same_work_different_installs_rename_and_move_require_explicit_confirmation() {
    let (tmp, repo, mut a) = fixture();
    let path = dir(a.game_directory.as_ref().unwrap().join("save"));
    let (ga, sa) = resolve_current(&repo, &a, std::slice::from_ref(&path)).unwrap();
    let mut b = a.clone();
    b.key.container = dir(tmp.path().join("B")).display().to_string();
    assert!(current(&repo, &b).unwrap().is_none());
    let b_save = dir(Path::new(&b.key.container).join("save"));
    let (gb, sb) = resolve_current(&repo, &b, &[b_save]).unwrap();
    assert_ne!(ga.install_id, gb.install_id);
    assert_ne!(ga.set_id, gb.set_id);
    assert_ne!(sa[0].location.id, sb[0].location.id);
    a.work.title = "renamed".into();
    a.work.bindings.clear();
    let (after, _) = resolve_current(&repo, &a, std::slice::from_ref(&path)).unwrap();
    assert_eq!(after.install_id, ga.install_id);
    assert_eq!(after.set_id, ga.set_id);
    assert!(after.bindings.is_empty());
    assert_eq!(after.steam_app_id.as_deref(), Some("007"));
    let before = fs::read(repo.join("identity-v1.json")).unwrap();
    assert!(Registry::update(&repo, |r| r.rebind(&ga.install_id, b.key.clone())).is_err());
    assert_eq!(before, fs::read(repo.join("identity-v1.json")).unwrap());
    Registry::update(&repo, |r| r.detach(&ga.install_id)).unwrap();
    assert!(current(&repo, &a).unwrap().is_none());
    a.key.container = dir(tmp.path().join("moved")).display().to_string();
    Registry::update(&repo, |r| r.rebind(&ga.install_id, a.key.clone())).unwrap();
    assert!(current(&repo, &a).is_err()); // no partial configuration can be captured
    let target = dir(tmp.path().join("Moved/新"));
    Registry::update(&repo, |r| {
        r.bind_folder(&ga.set_id, &sa[0].location.id, &target, &repo)
    })
    .unwrap();
    let (moved, locs) = resolve_current(&repo, &a, std::slice::from_ref(&target)).unwrap();
    assert_eq!(moved.install_id, ga.install_id);
    assert_eq!(locs[0].location, sa[0].location);
}
#[test]
fn logical_forms_and_portable_privacy_are_independent_of_host_roots() {
    let (tmp, repo, c) = fixture();
    let base = Path::new(&c.key.container);
    for (p, root, relative) in [
        (
            c.game_directory.clone().unwrap().join("存档"),
            "game",
            "存档",
        ),
        (
            base.join("drive_c/users/private-user/Documents/進度"),
            "documents",
            "進度",
        ),
        (
            base.join("drive_c/users/private-user/AppData/LocalLow/x"),
            "local_low",
            "x",
        ),
        (
            base.join("drive_c/users/private-user/AppData/Local/x"),
            "local",
            "x",
        ),
        (
            base.join("drive_c/users/private-user/AppData/Roaming/vn/x"),
            "roaming",
            "vn/x",
        ),
        (
            base.join("drive_c/users/private-user/Saved Games/vn"),
            "saved_games",
            "vn",
        ),
        (base.join("other/profile"), "container", "other/profile"),
        (
            tmp.path().join("external/private-user/session"),
            "custom",
            "",
        ),
    ] {
        let (g, src) = resolve_current(&repo, &c, &[dir(p)]).unwrap();
        let l = &src[0].location;
        assert_eq!((&*l.root, &*l.relative), (root, relative));
        let json = serde_json::to_string(&(&g, l)).unwrap();
        assert!(!json.contains("private-user") && !json.contains(&*base.display().to_string()));
    }
}
#[test]
fn wine64_profile_keeps_the_existing_hitode_scope() {
    let (_tmp, repo, mut c) = fixture();
    let scope = Path::new(&c.key.container).join("AdvRun Data/game");
    c.backend = "adv-run".into();
    c.scope_path = Some(scope.clone());
    let save = dir(scope.join("wine64-prefix/drive_c/users/Player/AppData/Roaming/VN"));
    let (_, sources) = resolve_current(&repo, &c, &[save]).unwrap();
    assert_eq!(sources[0].location.root, "roaming");
    assert_eq!(sources[0].location.relative, "VN");
}
#[test]
fn verified_shared_and_isolated_backends_keep_independent_ownership() {
    let (tmp, repo, mut c) = fixture();
    let b = Path::new(&c.key.container).to_owned();
    let wine = dir(b.join("drive_c/users/local/Documents/vn"));
    let (w, _) = resolve_current(&repo, &c, std::slice::from_ref(&wine)).unwrap();
    let alias = b.join("AdvRun Data/wine/drive_c/users/Player");
    dir(alias.parent().unwrap().into());
    symlink(b.join("drive_c/users/local"), &alias).unwrap();
    let shared = alias.join("Documents/vn");
    c.backend = "adv-run-shared".into();
    c.scope_path = Some(b.join("AdvRun Data/game"));
    let (a, src) = resolve_current(&repo, &c, &[shared.clone(), wine.clone()]).unwrap();
    assert_eq!(src.len(), 1);
    assert_eq!(w.install_id, a.install_id);
    assert_ne!(w.set_id, a.set_id);
    assert_eq!(src[0].location.root, "documents");
    fs::remove_file(&alias).unwrap();
    let new = dir(tmp.path().join("different/Documents/vn"));
    symlink(new.parent().unwrap().parent().unwrap(), &alias).unwrap();
    assert!(resolve_current(&repo, &c, &[shared]).is_err());
    let mut ids = vec![w.set_id, a.set_id];
    for (n, k) in ["adv-run", "adv-run-custom", "adv-run-custom", "native:ons"]
        .iter()
        .enumerate()
    {
        c.backend = (*k).into();
        let scope = dir(tmp.path().join(format!("scope-{n}")));
        c.scope_path = Some(scope.clone());
        let path = dir(scope.join("wine/drive_c/users/Player/AppData/Roaming/VN"));
        let (g, src) = resolve_current(&repo, &c, &[path]).unwrap();
        assert!(!ids.contains(&g.set_id));
        ids.push(g.set_id);
        assert_eq!(src[0].location.root, if k.starts_with("native:") {"custom"} else {"roaming"});
    }
}
#[test]
fn steam_launch_id_is_not_provider_binding_and_accounts_do_not_merge() {
    let (_tmp, repo, c) = fixture();
    let userdata = Path::new(&c.key.container).join("drive_c/Program Files (x86)/Steam/userdata");
    let a = dir(userdata.join("101/007/remote"));
    let b = dir(userdata.join("202/007/remote"));
    let (g, sa) = resolve_current(&repo, &c, std::slice::from_ref(&a)).unwrap();
    assert_eq!(g.account.as_deref(), Some("101"));
    assert_eq!(g.steam_app_id.as_deref(), Some("007"));
    assert_eq!(g.bindings["steam"], "124");
    assert_eq!(g.bindings["future"], "J-0007");
    let (h, sb) = resolve_current(&repo, &c, std::slice::from_ref(&b)).unwrap();
    assert_ne!(g.set_id, h.set_id);
    assert_eq!(sa[0].location.root, "steam_userdata");
    assert_eq!(sb[0].location.relative, "remote");
    assert!(resolve_current(&repo, &c, &[a.clone(), b]).is_err());
    Registry::update(&repo, |r| r.select_set(&g.install_id, &g.set_id)).unwrap();
    assert_eq!(current(&repo, &c).unwrap().unwrap().1, vec![a]);
}
#[test]
fn historical_paths_are_never_touched_or_assumed_to_be_live() {
    let (_tmp, repo, mut c) = fixture();
    let key = c.key.legacy_key();
    let absent = PathBuf::from("/fixture/not/there/空");
    let (a, src) = resolve_legacy(&repo, &key, std::slice::from_ref(&absent)).unwrap();
    assert!(current(&repo, &c).unwrap().is_none());
    assert_eq!(src[0].location.label, "空");
    let (b, other) = resolve_legacy(&repo, &key, &[absent]).unwrap();
    assert_eq!(a, b);
    assert_eq!(src, other);
    c.backend = "unknown".into();
    assert!(resolve_current(&repo, &c, &[]).is_err());
    assert_eq!(Registry::read(&repo).unwrap().installations.len(), 1);
}
#[test]
fn foreign_installations_remain_unbound_and_corrupt_versions_block_writes() {
    let (_tmp, repo, c) = fixture();
    let (g, src) = resolve_current(
        &repo,
        &c,
        &[dir(c.game_directory.clone().unwrap().join("save"))],
    )
    .unwrap();
    let other = tempfile::tempdir().unwrap();
    let l = src[0].location.clone();
    Registry::update(other.path(), |r| {
        r.remember_import(&g, std::slice::from_ref(&l))
    })
    .unwrap();
    let i = &Registry::read(other.path()).unwrap().installations[0];
    assert!(i.key.is_none());
    assert!(i.sets[0].sources().is_err());
    let unknown = br#"{"version":2,"installations":[]}"#;
    fs::write(repo.join("identity-v1.json"), unknown).unwrap();
    assert!(Registry::update(&repo, |_| Ok(())).is_err());
    assert_eq!(fs::read(repo.join("identity-v1.json")).unwrap(), unknown);
}
#[test]
fn identity_mutation_never_touches_unrelated_files() {
    let (tmp, repo, c) = fixture();
    let p = dir(tmp.path().join("外部/save"));
    fs::write(p.join("empty"), b"").unwrap();
    // Sources can go offline after pinning; the catalog still retains the record.
    let (g, src) = resolve_current(&repo, &c, std::slice::from_ref(&p)).unwrap();
    fs::rename(&p, tmp.path().join("offline")).unwrap();
    assert!(current(&repo, &c).unwrap().is_some());
    assert!(
        Registry::read(&repo).unwrap().installations[0].sets[0]
            .sources()
            .is_err()
    );
    assert!(!p.exists());
    assert!(
        Registry::update(&repo, |r| r.bind_folder(
            &g.set_id,
            &src[0].location.id,
            &repo,
            &repo
        ))
        .is_err()
    );
}

#[test]
fn pinning_another_account_does_not_reconfigure_the_first_or_assume_who_exited() {
    let (_tmp, repo, base) = fixture();
    let u = Path::new(&base.key.container).join("Steam/userdata");
    let a = dir(u.join("111/007/remote"));
    let b = dir(u.join("222/007/remote"));
    assert!(account_for_selection(&base, &[a.clone(), b.clone()]).is_err());
    assert_eq!(account_for_selection(&base, &[a.clone(), base.game_directory.clone().unwrap()]).unwrap().as_deref(),Some("111"));
    // The scraper's Steam ID is not the launch ID and cannot acquire its profile.
    assert!(account_for_selection(&base, &[dir(u.join("111/124/remote"))]).is_err());
    let mut ga = None;
    for p in [a.clone(), b.clone()] {
        let mut ctx = base.clone();
        ctx.account = account_for_selection(&ctx, std::slice::from_ref(&p)).unwrap();
        assert!(current(&repo, &ctx).unwrap().is_none());
        let (g, _) = resolve_current(&repo, &ctx, &[p]).unwrap();
        if ga.is_none() {
            ga = Some(g.set_id);
        }
        assert!(!account_ambiguous(&repo, &ctx).unwrap());
    }
    assert!(account_ambiguous(&repo, &base).unwrap());
    let mut ctx = base;
    ctx.account = Some("111".into());
    let (game, folders) = current(&repo, &ctx).unwrap().unwrap();
    assert_eq!(Some(game.set_id), ga);
    assert_eq!(folders, vec![a]);
}

#[test]
fn unbound_new_set_from_same_installation_never_adopts_local_paths() {
    let (_tmp, repo, c) = fixture();
    let p = dir(c.game_directory.clone().unwrap().join("saves"));
    let (g, src) = resolve_current(&repo, &c, std::slice::from_ref(&p)).unwrap();
    let mut foreign = g.clone();
    foreign.set_id = uuid::Uuid::new_v4().to_string();
    let mut l = src[0].location.clone();
    l.id = uuid::Uuid::new_v4().to_string();
    Registry::update(&repo, |r| r.remember_import(&foreign, &[l])).unwrap();
    let r = Registry::read(&repo).unwrap();
    assert_eq!(r.installations.len(), 1);
    assert_eq!(r.installations[0].sets.len(), 2);
    assert!(r.installations[0].sets[1].sources().is_err());
    assert_eq!(current(&repo, &c).unwrap().unwrap().0.set_id, g.set_id);
    assert!(Registry::update(&repo, |r| r.bind_catalog(&foreign.set_id, &c, None)).is_err());
}

#[test]
fn a_new_pin_uses_only_its_own_verified_account() {
    let (t, repo, c) = fixture();
    let owned = dir(Path::new(&c.key.container).join("Steam/userdata/101/007/remote"));
    let unscoped = dir(t.path().join("local-game/save"));
    let (a, _) = resolve_current(&repo, &c, std::slice::from_ref(&owned)).unwrap();
    assert_eq!(current(&repo, &c).unwrap().unwrap().0.set_id, a.set_id);
    // A newly opened picker must not silently reuse the displayed profile.
    assert!(current_for_pin(&repo, &c).unwrap().is_none());
    let (b, _) = resolve_current(&repo, &c, std::slice::from_ref(&unscoped)).unwrap();
    assert_eq!(b.account, None);
    assert_ne!(a.set_id, b.set_id);
    let mut scoped = c.clone();
    scoped.account = a.account;
    assert_eq!(
        current_for_pin(&repo, &scoped).unwrap().unwrap().1,
        vec![owned.clone()]
    );
    let (mixed,sources)=resolve_current(&repo,&c,&[owned,unscoped]).unwrap();
    assert_eq!(mixed.account.as_deref(),Some("101"));assert_eq!(sources.len(),2);
}

#[test]
fn external_shortcut_uses_verified_steam_owner_and_root() {
    let (t, repo, c) = fixture();
    let owned = dir(Path::new(&c.key.container).join("Steam/userdata/222/007/remote"));
    let shortcut = t.path().join("My saves");
    symlink(&owned, &shortcut).unwrap();
    let (g, dirs) = resolve_current(&repo, &c, &[shortcut]).unwrap();
    assert_eq!(g.account.as_deref(), Some("222"));
    assert_eq!(dirs[0].physical, owned);
    assert_eq!(dirs[0].location.root, "steam_userdata");
    assert_eq!(dirs[0].location.relative, "remote");
    let registry = Registry::read(&repo).unwrap();
    let set = &registry.installations[0].sets[0];
    assert!(set.sources_for_app(Some("007")).is_ok());
    assert!(set.sources_for_app(Some("008")).is_err());
}

#[test]
fn the_selected_profile_and_portable_manifest_agree_before_registry_publication() {
    let (t, repo, c) = fixture();
    let save = dir(t.path().join("save"));
    let (game, sources) = resolve_current(&repo, &c, &[save.clone()]).unwrap();
    assert_eq!(sources.len(), 1);
    let before = fs::read(repo.join("identity-v1.json")).unwrap();
    for bad_name in ["CON", "CON .txt", "save."] {
        let folder = dir(t.path().join(bad_name));
        assert!(!maltoria_saves::safe_component(bad_name));
        assert!(resolve_current(&repo, &c, &[folder]).is_err());
        assert_eq!(before, fs::read(repo.join("identity-v1.json")).unwrap());
    }
    let alias_a = t.path().join("A");
    symlink(&save, &alias_a).unwrap();
    let (same, aliased) = resolve_current(&repo, &c, &[save.clone(), alias_a]).unwrap();
    assert_eq!(same.set_id, game.set_id);
    assert_eq!(aliased.len(), 1);
    assert_eq!(aliased[0].location.id, sources[0].location.id);
}

#[test]
fn resolving_prior_selections_does_not_consume_another_locations_binding() {
    let (t, repo, c) = fixture();
    let a = dir(t.path().join("current"));
    let b = dir(t.path().join("previous"));
    let (_, initial) = resolve_current(&repo, &c, &[a.clone(), b.clone()]).unwrap();
    // Simulate a restored local registry with an obsolete recorded physical
    // location. The pin transaction must revalidate *all* retained associations
    // even if another pin already accounts for a target.
    Registry::update(&repo, |reg| {
        let locs = &mut reg.installations[0].sets[0].locations;
        locs[1].physical = Some(a.clone());
        Ok(())
    })
    .unwrap();
    let before = fs::read(repo.join("identity-v1.json")).unwrap();
    assert!(resolve_current(&repo, &c, &[a, b]).is_err());
    assert_eq!(before, fs::read(repo.join("identity-v1.json")).unwrap());
    assert_ne!(initial[0].location.id, initial[1].location.id);
}

#[test]
fn distinct_installs_require_disjoint_active_save_roots() {
    let (tmp, repo, one) = fixture();
    let base = tmp.path().join("save-files");
    let outer = dir(base.join("shared"));
    let inner = dir(outer.join("two"));
    let sibling = dir(base.join("shared-other"));
    let alias = tmp.path().join("alias");
    symlink(&outer, &alias).unwrap();
    let mut two = one.clone();
    two.key.entry = "another game".into();

    resolve_current(&repo, &one, std::slice::from_ref(&outer)).unwrap();
    let prior = fs::read(repo.join("identity-v1.json")).unwrap();
    for candidate in [&outer, &inner, &alias] {
        let error = resolve_current(&repo, &two, std::slice::from_ref(candidate)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(error.get_ref().unwrap().is::<ForeignLocation>());
        assert!(error.to_string().contains("another installation"));
        assert_eq!(fs::read(repo.join("identity-v1.json")).unwrap(), prior);
    }

    let (game, sources) = resolve_current(&repo, &two, &[sibling]).unwrap();
    let loc = &sources[0].location.id;
    let error =
        Registry::update(&repo, |r| r.bind_folder(&game.set_id, loc, &inner, &repo)).unwrap_err();
    assert!(error.to_string().contains("another installation"));

    resolve_current(&repo, &one, &[]).unwrap();
    // A retired path no longer reserves a folder; either selection order
    // protects the remaining active installation.
    Registry::update(&repo, |r| r.bind_folder(&game.set_id, loc, &inner, &repo)).unwrap();
    let error = resolve_current(&repo, &one, &[outer]).unwrap_err();
    assert!(error.to_string().contains("another installation"));
}

#[test]
fn existing_overlaps_remain_readable_and_can_be_removed_without_rewriting_history() {
    let (tmp, repo, one) = fixture();
    let parent = dir(tmp.path().join("save-files"));
    let child = dir(parent.join("child"));
    let separate = dir(tmp.path().join("separate"));
    let other = dir(tmp.path().join("other"));
    let mut two = one.clone();
    two.key.entry = "another game".into();
    let (first, _) = resolve_current(&repo, &one, &[separate.clone(), parent.clone()]).unwrap();
    let (second, _) = resolve_current(&repo, &two, &[other]).unwrap();
    Registry::update(&repo, |r| {
        let loc = &mut r.installations[1].sets[0].locations[0];
        loc.selected = Some(child.clone());
        loc.physical = Some(child.clone());
        Ok(())
    })
    .unwrap();
    let prior = fs::read(repo.join("identity-v1.json")).unwrap();
    let (existing, _) = resolve_current(&repo, &one, &[separate.clone(), parent]).unwrap();
    assert_eq!(existing.set_id, first.set_id);
    assert_eq!(prior, fs::read(repo.join("identity-v1.json")).unwrap());
    resolve_current(&repo, &one, &[separate]).unwrap();
    let (other, locations) = resolve_current(&repo, &two, &[child.clone()]).unwrap();
    assert_eq!(other.set_id, second.set_id);
    assert_eq!(locations[0].physical, child);
}

#[test]
fn a_selected_shortcut_claims_its_verified_root_and_its_current_directory() {
    let (tmp, repo, one) = fixture();
    let original = dir(tmp.path().join("original"));
    let alternate = dir(tmp.path().join("alternate"));
    let alias = tmp.path().join("shortcut");
    symlink(&original, &alias).unwrap();
    let mut two = one.clone();
    two.key.entry = "another game".into();
    resolve_current(&repo, &one, std::slice::from_ref(&alias)).unwrap();

    // A replacement or a user move can invalidate a stored shortcut. Both
    // paths remain unavailable to another game until the operator rebinds.
    fs::remove_file(&alias).unwrap();
    symlink(&alternate, &alias).unwrap();
    let prior = fs::read(repo.join("identity-v1.json")).unwrap();
    for path in [original, alternate] {
        let err = resolve_current(&repo, &two, &[path]).unwrap_err();
        assert!(err.to_string().contains("another installation"));
    }
    assert_eq!(prior, fs::read(repo.join("identity-v1.json")).unwrap());
}

#[test]
fn offline_paths_are_reserved_but_a_broken_selected_shortcut_requires_rebinding() {
    let (tmp, repo, one) = fixture();
    let available = dir(tmp.path().join("available"));
    let away = dir(tmp.path().join("external/away"));
    let anchor = away.parent().unwrap();
    let link = tmp.path().join("shortcut");
    let mut two = one.clone();
    two.key.entry = "another game".into();

    resolve_current(&repo, &one, std::slice::from_ref(&away)).unwrap();
    fs::remove_dir(&away).unwrap();
    assert!(resolve_current(&repo, &two, &[anchor.to_owned()]).is_err());
    assert!(resolve_current(&repo, &two, std::slice::from_ref(&available)).is_ok());
    fs::create_dir(&away).unwrap();
    symlink(&away, &link).unwrap();
    resolve_current(&repo, &one, std::slice::from_ref(&link)).unwrap();
    fs::remove_dir(&away).unwrap();
    let next = dir(tmp.path().join("more-saves"));
    assert!(resolve_current(&repo,&two,std::slice::from_ref(&next)).is_ok());
    resolve_current(&repo, &one, &[]).unwrap();
    assert!(resolve_current(&repo, &two, &[next]).is_ok());
}

#[test]
fn rejected_catalog_move_and_placeholder_folder_leave_the_registry_unchanged() {
    let (t, repo, c) = fixture();
    let owned = dir(Path::new(&c.key.container).join("Steam/userdata/101/007/remote"));
    let (game, sources) = resolve_current(&repo, &c, std::slice::from_ref(&owned)).unwrap();
    let mut reg = Registry::read(&repo).unwrap();
    let before = reg.clone();
    let mut moved = c.clone();
    moved.key.container = dir(t.path().join("second-container")).display().to_string();
    moved.account = Some("102".into());
    assert!(reg.bind_catalog(&game.set_id, &moved, None).is_err());
    assert_eq!(reg, before);
    for backend in ["wine", "legacy"] {
        let mut imported_game = game.clone();
        imported_game.install_id = maltoria_saves::new_id();
        imported_game.set_id = maltoria_saves::new_id();
        imported_game.backend = backend.into();
        imported_game.account = None;
        let mut loc = sources[0].location.clone();
        loc.id = maltoria_saves::new_id();
        reg.remember_import(&imported_game, &[loc.clone()]).unwrap();
        let before = reg.clone();
        let folder = dir(t.path().join("unbound-slot"));
        assert!(
            reg.bind_folder(&imported_game.set_id, &loc.id, &folder, &repo)
                .is_err()
        );
        assert_eq!(reg, before);
    }
}

#[test]
fn two_custom_locations_require_only_initial_explicit_local_destinations() {
    let (tmp,repo,ctx)=fixture();
    let preset=presets::Preset {game:presets::lookup_identity(&ctx),created_ms:1,
        locations:["a","b"].map(|s|maltoria_saves::Location{
            single_file:true,id:maltoria_saves::new_id(),root:"custom".into(),relative:String::new(),label:s.into()
        }).to_vec()};
    let missing=presets::for_review(&repo,&ctx,&preset).unwrap_err();
    assert_eq!(missing.get_ref().unwrap().downcast_ref::<presets::UnboundCustom>().unwrap().0.len(),2);
    let custom=preset.locations.iter().map(|m|(m.id.clone(),tmp.path().join(&m.label))).collect::<std::collections::BTreeMap<_,_>>();
    let reviewed=presets::for_review_with_paths(&repo,&ctx,&preset,&custom).unwrap();
    assert!(!custom.values().any(|p|p.exists()));assert!(current(&repo,&ctx).unwrap().is_none());
    reviewed.publish(&repo).unwrap();
    let restored=presets::for_review(&repo,&ctx,&preset).unwrap();
    for m in restored.locations {assert_eq!(m.physical,custom[&m.source.id]);}
}

#[test]
fn wine_multi_profile_filters_empty_skeletons_and_stays_fail_closed_when_both_active() {
    let (_tmp, _repo, ctx) = fixture();
    let users = Path::new(&ctx.key.container).join("drive_c/users");
    let alice_docs = dir(users.join("alice/Documents"));
    let alice_roaming = dir(users.join("alice/AppData/Roaming"));
    let steam_dir = dir(users.join("steamuser"));
    let loc = |root: &str, relative: &str| maltoria_saves::Location {
        root: root.into(),
        relative: relative.into(),
        id: maltoria_saves::new_id(),
        label: "save".into(),
        ..Default::default()
    };

    // Tier 2: steamuser lacks AppData/Roaming, while alice has it -> resolves alice.
    let mapped = mapping::map_location(&ctx, &loc("roaming", "Vendor/Game")).unwrap();
    assert_eq!(mapped.physical, alice_roaming.join("Vendor/Game"));

    // Tier 3: both have Documents/, but steamuser only has skeleton Temp/.DS_Store while alice has real data.
    let steam_docs = dir(steam_dir.join("Documents"));
    dir(steam_dir.join("AppData/Local/Temp"));
    fs::write(steam_docs.join(".DS_Store"), b"meta").unwrap();
    let alice_other = dir(alice_docs.join("ExistingGame"));
    fs::write(alice_other.join("slot.sav"), b"progress").unwrap();
    let mapped = mapping::map_location(&ctx, &loc("documents", "NewGame")).unwrap();
    assert_eq!(mapped.physical, alice_docs.join("NewGame"));

    // Fail-closed: once steamuser ALSO has real user data, mapping refuses to guess.
    let steam_other = dir(steam_docs.join("OtherGame"));
    fs::write(steam_other.join("slot.sav"), b"other-user").unwrap();
    assert!(mapping::map_location(&ctx, &loc("documents", "NewGame")).is_err());
}

#[test]
fn native_backend_maps_home_confined_saved_games_and_appdata_safely() {
    let (_tmp, _repo, mut ctx) = fixture();
    ctx.backend = "native:ons".into();
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME set in test env"))
        .canonicalize()
        .unwrap();
    let unique = format!("maltoria-native-test-{}", maltoria_saves::new_id());
    let loc = |root: &str, relative: &str| maltoria_saves::Location {
        root: root.into(),
        relative: relative.into(),
        id: maltoria_saves::new_id(),
        label: "save".into(),
        ..Default::default()
    };

    for root in ["documents", "saved_games", "roaming", "local", "local_low"] {
        let mapped = mapping::map_location(&ctx, &loc(root, &unique)).unwrap();
        assert!(
            mapped.physical.starts_with(&home) && mapped.physical.ends_with(&unique),
            "expected {root} target under HOME, got {:?}",
            mapped.physical
        );
    }

    // Protected paths under HOME remain blocked even for native:* backends.
    #[cfg(target_os = "linux")]
    assert!(mapping::map_location(&ctx, &loc("roaming", "systemd/user/evil")).is_err());
    assert!(mapping::map_location(&ctx, &loc("documents", "../.ssh/keys")).is_err());
}

