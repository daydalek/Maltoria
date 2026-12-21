use super::*;
use crate::{Entry, GameIdentity, Location, Trigger};
use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
fn scratch() -> tempfile::TempDir {
    // Darwin TMPDIR typically begins with the /var -> /private/var alias.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn snapshot(repo: &Repository, game: &GameIdentity, body: &[u8]) -> Snapshot {
    let loc = Location {
        id: id(),
        root: "custom".into(),
        relative: "".into(),
        label: "合成".into(),
    };
    let h = sha(body);
    let s = Snapshot {
        version: 1,
        id: id(),
        game: game.clone(),
        created_ms: 123456,
        trigger: Trigger::Manual,
        locations: vec![loc.clone()],
        entries: vec![
            Entry {
                location_id: loc.id.clone(),
                path: "".into(),
                object: None,
                size: 0,
            },
            Entry {
                location_id: loc.id,
                path: "セーブ.dat".into(),
                object: Some(h.clone()),
                size: body.len() as u64,
            },
        ],
    };
    let g = repo.lock().unwrap();
    g.put_object(body, &h, body.len() as u64).unwrap();
    g.publish_snapshot(&s).unwrap();
    s
}
fn game() -> GameIdentity {
    GameIdentity {
        install_id: id(),
        set_id: id(),
        title: "Fixture".into(),
        source: "native".into(),
        backend: "native".into(),
        ..Default::default()
    }
}
#[test]
fn folder_divergence_corruption_and_opt_in() {
    let t = scratch();
    let dest = t.path().join("external");
    fs::create_dir(&dest).unwrap();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let c = Repository::open(t.path().join("c")).unwrap();
    let g = game();
    let sa = snapshot(&a, &g, b"a");
    let sb = snapshot(&b, &g, b"b");
    let r = Remote::folder(&dest).unwrap();
    assert!(r.versions().unwrap().is_empty());
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    let da = device_id(&a).unwrap();
    assert_eq!(da, device_id(&a).unwrap());
    let db = device_id(&b).unwrap();
    let va = r.publish(&a, &da, std::slice::from_ref(&sa.id)).unwrap();
    let vb = r.publish(&b, &db, std::slice::from_ref(&sb.id)).unwrap();
    assert_eq!(
        r.publish(&a, &da, std::slice::from_ref(&sa.id)).unwrap(),
        va
    );
    assert_eq!(r.versions().unwrap().len(), 2);
    assert_eq!(r.inspect(&vb).unwrap()[0].title, "Fixture");
    for (v, s, expected) in [(&va, &sa, b"a"), (&vb, &sb, b"b")] {
        assert_eq!(r.retrieve(&c, v).unwrap(), vec![s.id.clone()]);
        let p = t.path().join(&s.id);
        c.materialize(&c.read_snapshot(&s.id).unwrap(), &p).unwrap();
        assert_eq!(
            &fs::read(p.join(&s.locations[0].id).join("セーブ.dat")).unwrap()[..],
            expected
        );
    }
    fs::write(dest.join(NS).join("data").join(sha(b"b")), b"x").unwrap();
    let fresh = Repository::open(t.path().join("fresh")).unwrap();
    assert!(r.retrieve(&fresh, &vb).is_err());
    assert!(fresh.read_snapshot(&sb.id).is_err());
    assert!(r.retrieve(&fresh, &va).is_ok());
    let secret = GameIdentity {
        title: "/home/fixture/private".into(),
        ..g
    };
    let bad_s = snapshot(&a, &secret, b"never-upload-this");
    assert!(r.publish(&a, &da, &[bad_s.id]).is_err());
    assert!(
        !dest
            .join(NS)
            .join("data")
            .join(sha(b"never-upload-this"))
            .exists()
    );
}
#[test]
fn external_namespace_rejects_symlink_redirect() {
    let t = scratch();
    let victim = t.path().join("victim");
    let dest = t.path().join("dest");
    fs::create_dir(&victim).unwrap();
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::symlink(&victim, dest.join(NS)).unwrap();
    let r = Remote::folder(&dest).unwrap();
    assert!(r.init().is_err());
    assert_eq!(fs::read_dir(&victim).unwrap().count(), 0);
}
#[test]
fn dav_rejects_cleartext_embedded_credentials_query_fragment_and_header_injection() {
    for u in [
        "http://example.invalid/",
        "http://127.0.0.1:9/",
        "https://user:p@example.invalid/a",
        "https://example.invalid/a?token=x",
        "https://example.invalid/a#x",
        "file:///tmp",
    ] {
        assert!(Remote::webdav(u, None, None).is_err());
    }
    assert!(
        Remote::webdav(
            "https://example.invalid",
            Some(("user".into(), "a\nb".into())),
            None
        )
        .is_err()
    );
}
#[derive(Default)]
struct State {
    calls: usize,
    files: BTreeMap<String, Vec<u8>>,
    puts: BTreeMap<String, usize>,
    fail_history: bool,
    disconnect_digest: Option<String>,
    require_auth: bool,
    not_found_size: usize,
}
struct Server {
    url: String,
    state: Arc<Mutex<State>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/chosen/", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            require_auth: true,
            ..Default::default()
        }));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shared = state.clone();
        let signal = stop.clone();
        let join = thread::spawn(move || {
            for stream in listener.incoming() {
                if signal.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                serve(stream.unwrap(), &mut shared.lock().unwrap());
            }
        });
        Self {
            url,
            state,
            stop,
            join: Some(join),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let u = Url::parse(&self.url).unwrap();
        let _ = TcpStream::connect(("127.0.0.1", u.port().unwrap()));
        let _ = self.join.take().unwrap().join();
    }
}
fn serve(mut stream: TcpStream, state: &mut State) {
    state.calls += 1;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut r = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let mut req = line.split_whitespace();
    let method = req.next().unwrap();
    let path = req.next().unwrap();
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        if h.trim().is_empty() {
            break;
        }
        let (k, v) = h.trim_end().split_once(':').unwrap();
        headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
    }
    let mut data = vec![
        0;
        headers
            .get("content-length")
            .map(|n| n.parse().unwrap())
            .unwrap_or(0)
    ];
    r.read_exact(&mut data).unwrap();
    let (code, out) = if state.require_auth
        && headers.get("authorization").map(String::as_str) != Some("Basic dTpw")
    {
        (401, vec![])
    } else {
        match method {
            "MKCOL" => (201, vec![]),
            "GET" => match state.files.get(path) {
                Some(data) => (200, data.clone()),
                None => (404, vec![b'x'; state.not_found_size]),
            },
            "PUT" => {
                assert!(path.contains("/.staging-"));
                assert_eq!(headers["if-none-match"], "*");
                *state.puts.entry(sha(&data)).or_default() += 1;
                if state.disconnect_digest.as_ref() == Some(&sha(&data)) {
                    state.disconnect_digest = None;
                    return; // close socket before staging or returning status
                }
                state.files.insert(path.into(), data);
                (201, vec![])
            }
            "MOVE" => {
                assert_eq!(headers["overwrite"], "F");
                let u = Url::parse(&headers["destination"]).unwrap();
                let dst = u.path();
                if state.fail_history && dst.contains("/history/") {
                    (503, vec![])
                } else if state.files.contains_key(dst) {
                    (412, vec![])
                } else {
                    let b = state.files.remove(path).unwrap();
                    state.files.insert(dst.into(), b);
                    (201, vec![])
                }
            }
            "PROPFIND" => {
                assert_eq!(headers["depth"], "1");
                let mut x = String::from("<d:multistatus xmlns:d='DAV:'>");
                for key in state.files.keys().filter(|k| k.starts_with(path)) {
                    x.push_str(&format!("<d:response><d:href>{key}</d:href></d:response>"))
                }
                x.push_str("</d:multistatus>");
                (207, x.into_bytes())
            }
            _ => (405, vec![]),
        }
    };
    write!(
        stream,
        "HTTP/1.1 {code} Response\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        out.len()
    )
    .unwrap();
    let written = stream.write_all(&out);
    if code < 400 {
        written.unwrap();
    } // A client may discard an error page without reading the body.
}
#[test]
fn loopback_dav_lost_history_commit_retries_verified_chunks_and_keeps_previous() {
    let srv = Server::start();
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let r = Remote::dav(
        &srv.url,
        Some(("u".into(), "p".into())),
        Some(128 << 20),
        true,
    )
    .unwrap();
    let g = game();
    let old = snapshot(&a, &g, b"old");
    let d = id();
    let first = r.publish(&a, &d, &[old.id.clone()]).unwrap();
    let mut bytes = vec![b'x'; CHUNK + 17];
    bytes[CHUNK] = b'y';
    let new = snapshot(&a, &g, &bytes);
    srv.state.lock().unwrap().fail_history = true;
    assert!(r.publish(&a, &d, std::slice::from_ref(&new.id)).is_err());
    assert_eq!(r.versions().unwrap(), vec![first.clone()]);
    assert_eq!(r.retrieve(&b, &first).unwrap(), vec![old.id.clone()]);
    srv.state.lock().unwrap().fail_history = false;
    let second = r.publish(&a, &d, &[new.id.clone()]).unwrap();
    let uploaded = srv.state.lock().unwrap().puts.clone();
    assert_eq!(uploaded[&sha(&bytes[..CHUNK])], 1);
    assert_eq!(uploaded[&sha(&bytes[CHUNK..])], 1);
    assert_eq!(r.versions().unwrap().len(), 2);
    assert_eq!(r.retrieve(&b, &second).unwrap(), vec![new.id.clone()]);
    b.verify_object(&sha(&bytes), bytes.len() as u64).unwrap();
}

#[test]
fn loopback_small_file_request_cost() {
    let srv = Server::start();
    let t = scratch();
    let repo = Repository::open(t.path().join("a")).unwrap();
    let r = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let s0 = snapshot(&repo, &game(), b"0");
    let mut s = s0.clone();
    s.id = id();
    let guard = repo.lock().unwrap();
    for i in 1..32 {
        let data = i.to_string();
        let h = sha(data.as_bytes());
        guard
            .put_object(data.as_bytes(), &h, data.len() as u64)
            .unwrap();
        s.entries.push(Entry {
            location_id: s.locations[0].id.clone(),
            path: format!("slot-{i}"),
            object: Some(h),
            size: data.len() as u64,
        });
    }
    guard.publish_snapshot(&s).unwrap();
    drop(guard);
    let start = std::time::Instant::now();
    let d = id();
    r.publish(&repo, &d, std::slice::from_ref(&s.id)).unwrap();
    let now = std::time::Instant::now();
    let first = srv.state.lock().unwrap().calls;
    let mut changed = s.clone();
    changed.id = id();
    let g = repo.lock().unwrap();
    let h = sha(b"x");
    g.put_object(&b"x"[..], &h, 1).unwrap();
    changed.entries[1].object = Some(h);
    g.publish_snapshot(&changed).unwrap();
    drop(g);
    r.publish(&repo, &d, &[changed.id.clone()]).unwrap();
    let duration = now.elapsed();
    let next = srv.state.lock().unwrap().calls - first;
    assert_eq!((first, next), (173, 49));
    eprintln!(
        "32 tiny files: first {first} requests/{:?}; one changed: {next}/{duration:?}",
        now.duration_since(start)
    );
}

#[test]
fn historical_batch_preserves_unavailable_items_and_reimports_idempotently() {
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let dst = t.path().join("remote");
    fs::create_dir(&dst).unwrap();
    let r = Remote::folder(&dst).unwrap();
    let g = game();
    let s = snapshot(&a, &g, b"a");
    let b = Batch {
        version: 1,
        id: id(),
        created_ms: 77,
        elapsed_ms: 23,
        items: vec![
            batch::Item {
                game: g.clone(),
                snapshot_id: Some(s.id.clone()),
                snapshot_ms: Some(s.created_ms),
                observed_ms: None,
                status: batch::Status::Previous,
                reason: Some(batch::Reason::Running),
                scanned: 0,
                new_bytes: 0,
            },
            batch::Item {
                game: game(),
                snapshot_id: None,
                snapshot_ms: None,
                observed_ms: None,
                status: batch::Status::Skipped,
                reason: Some(batch::Reason::Offline),
                scanned: 0,
                new_bytes: 0,
            },
        ],
    };
    let dir = a.root().join("library");
    batch::directory(&dir, true).unwrap();
    batch::put_record(&a, &dir.join(format!("{}.json", b.id)), &b, false).unwrap();
    let v = r.publish_batch(&a, &id(), &b.id).unwrap();
    let fresh = Repository::open(t.path().join("fresh")).unwrap();
    for _ in 0..2 {
        assert_eq!(r.retrieve(&fresh, &v).unwrap(), vec![s.id.clone()]);
    }
    let records = batch::list(&fresh).unwrap();
    assert_eq!(records.len(), 1);
    assert!(!records[0].complete());
    assert_eq!(
        serde_json::to_value(&records[0]).unwrap(),
        serde_json::to_value(&b).unwrap()
    );
}

#[test]
fn corrupt_source_object_never_leaks_replacement_to_remote() {
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let s = snapshot(&a, &game(), b"aaa");
    fs::write(a.object_path(&sha(b"aaa")).unwrap(), b"bbb").unwrap();
    let dst = t.path().join("dest");
    fs::create_dir(&dst).unwrap();
    let r = Remote::folder(&dst).unwrap();
    assert!(r.publish(&a, &id(), &[s.id]).is_err());
    // Local validation finishes before the destination is initialized.
    assert!(!dst.join(NS).try_exists().unwrap());
    assert!(r.versions().unwrap().is_empty());
}

#[test]
fn loopback_disconnect_during_second_chunk_does_not_reupload_first() {
    let srv = Server::start();
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let r = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let mut data = vec![b'z'; CHUNK];
    data.extend_from_slice(b"tail");
    let old = snapshot(&a, &game(), b"previous");
    let device = id();
    let v = r.publish(&a, &device, &[old.id]).unwrap();
    let s = snapshot(&a, &old.game, &data);
    srv.state.lock().unwrap().disconnect_digest = Some(sha(b"tail"));
    assert!(r.publish(&a, &device, std::slice::from_ref(&s.id)).is_err());
    assert_eq!(r.versions().unwrap(), vec![v]);
    r.publish(&a, &device, &[s.id]).unwrap();
    let calls = &srv.state.lock().unwrap().puts;
    assert_eq!(calls[&sha(&data[..CHUNK])], 1);
    assert_eq!(calls[&sha(b"tail")], 2);
}

#[test]
fn retrieval_refuses_reused_set_uuid_with_different_owner() {
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let g = game();
    let foreign = GameIdentity {
        install_id: id(),
        ..g.clone()
    };
    snapshot(&b, &foreign, b"local");
    let s = snapshot(&a, &g, b"other");
    let dir = t.path().join("remote");
    fs::create_dir(&dir).unwrap();
    let r = Remote::folder(&dir).unwrap();
    let v = r.publish(&a, &id(), std::slice::from_ref(&s.id)).unwrap();
    assert!(r.retrieve(&b, &v).is_err());
    assert!(b.read_snapshot(&s.id).is_err());
}

#[test]
fn dav_history_accepts_equivalent_paths_and_only_successful_entries() {
    let base = Url::parse("https://example.invalid/%E4%BF%9D%E5%AD%98/history/").unwrap();
    let good = Version {
        created_ms: 31,
        device: id(),
        digest: sha(b"fixture"),
    };
    let missing = Version {
        created_ms: 32,
        ..good.clone()
    };
    let good_name = good.name().unwrap();
    let missing_name = missing.name().unwrap();
    let xml = format!("<d:multistatus xmlns:d='DAV:'>
        <d:response><d:href>/%e4%bf%9d%e5%ad%98/his<!-- split -->tory/{good_name}</d:href>
        <d:propstat><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
        <d:propstat><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
        <d:response><d:href>{missing_name}</d:href><d:propstat><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
        <d:response><d:href>{missing_name}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>
        <d:response><d:href>/elsewhere/{missing_name}</d:href></d:response>
        </d:multistatus>");
    assert_eq!(Dav::history_xml(&base, xml.as_bytes()).unwrap(), vec![good]);
}

#[test]
fn missing_object_can_have_a_large_generic_error_page() {
    let srv = Server::start();
    srv.state.lock().unwrap().not_found_size = 96 * 1024;
    let remote = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let object_key = sha(b"x");
    assert_eq!(remote.get("data", &object_key, 1).unwrap(), None);
    let unauthorized = Remote::dav(&srv.url, None, None, true).unwrap();
    assert!(unauthorized.get("data", &object_key, 1).is_err());
    let Transport::Dav(dav) = &remote.inner else {
        unreachable!()
    };
    let path = dav
        .url(&format!("data/{object_key}"))
        .unwrap()
        .path()
        .to_string();
    srv.state
        .lock()
        .unwrap()
        .files
        .insert(path, b"original".to_vec());
    assert_eq!(
        remote.get("data", &object_key, 8).unwrap().unwrap(),
        b"original"
    );
    assert!(
        remote.get("data", &object_key, 1).is_err(),
        "successful objects remain capped"
    );
}

#[test]
fn external_folder_selection_observes_known_container_identity() {
    use crate::identity::{EntryKey, Installation, Registry};
    let t = scratch();
    let container = t.path().join("container");
    let alias = t.path().join("linked-container");
    let within = container.join("backups");
    let outside = t.path().join("external");
    fs::create_dir_all(&within).unwrap();
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&container, &alias).unwrap();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    Registry::update(repo.root(), |r| {
        r.installations.push(Installation {
            id: id(),
            key: Some(EntryKey {
                container: alias.display().to_string(),
                entry: "fixture".into(),
            }),
            work: Default::default(),
            container_name: "Fixture".into(),
            executable: None,
            sets: vec![],
            legacy_keys: vec![],
            selected_set: None,
        });
        Ok(())
    })
    .unwrap();
    assert!(Remote::folder(&within).unwrap().distinct(&repo).is_err());
    Remote::folder(&outside).unwrap().distinct(&repo).unwrap();
}

#[test]
fn external_folder_selection_rejects_a_replaced_directory() {
    let t = scratch();
    let dest = t.path().join("external");
    fs::create_dir(&dest).unwrap();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let original = Remote::folder(&dest).unwrap();
    original.distinct(&repo).unwrap();

    fs::rename(&dest, t.path().join("moved")).unwrap();
    fs::create_dir(&dest).unwrap();
    assert!(original.distinct(&repo).is_err());
    Remote::folder(&dest).unwrap().distinct(&repo).unwrap();
}

#[test]
fn library_migration_selects_one_save_from_pack_or_remote_without_reading_another() {
    use crate::pack::{
        self,
        library::{Output, Reader},
    };
    let temp = scratch();
    let a = Repository::open(temp.path().join("a")).unwrap();
    let b = Repository::open(temp.path().join("b")).unwrap();
    let c = Repository::open(temp.path().join("c")).unwrap();
    let first = snapshot(&a, &game(), b"chosen");
    let second = snapshot(&a, &game(), b"other");
    let ids = vec![first.id.clone(), second.id.clone()];
    let selections = pack::select(&a, &ids).unwrap();
    let path = temp.path().join("library.maltlib");
    let game_dir = temp.path().join("local");
    let dest = temp.path().join("installed");
    fs::create_dir(&game_dir).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(game_dir.join("game.exe"), b"MZfixture").unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let tree = crate::archive_install::portable::Tree::scan(&game_dir, &stop).unwrap();
    let key = sha(b"local");
    let trees = [(key.as_str(), &tree)];
    let output = Output::review(&path, &a, &ids, &trees, &selections).unwrap();
    output
        .export(&a, &ids, &trees, &selections, &stop, |_| {})
        .unwrap();
    let mut reader = Reader::<Vec<String>>::open(&path).unwrap();
    assert_eq!(reader.saves().len(), 2);
    assert!(b.list_snapshots().unwrap().is_empty());
    let prepared = reader.prepare(&key, &dest, &stop).unwrap();
    let installed = prepared.commit("game", Path::new("game.exe")).unwrap();
    assert_eq!(fs::read(installed.entrypoint()).unwrap(), b"MZfixture");
    assert!(b.list_snapshots().unwrap().is_empty());
    for _ in 0..2 {
        assert_eq!(
            reader.import_saves(&first.game.set_id, &b).unwrap(),
            [first.id.clone()]
        );
    }
    assert_eq!(b.list_snapshots().unwrap(), [first.clone()]);
    let dst = temp.path().join("cloud");
    fs::create_dir(&dst).unwrap();
    let remote = Remote::folder(&dst).unwrap();
    let v = remote.publish(&a, &device_id(&a).unwrap(), &ids).unwrap();
    fs::remove_file(dst.join(NS).join("data").join(sha(b"other"))).unwrap();
    assert!(remote.retrieve_selection(&c, &v, Some(&id())).is_err());
    assert!(c.list_snapshots().unwrap().is_empty());
    assert_eq!(
        remote.retrieve_selection(&c, &v, Some(&first.id)).unwrap(),
        [first.id.clone()]
    );
    assert_eq!(c.list_snapshots().unwrap(), [first]);
    assert!(remote.retrieve(&c, &v).is_err());
}

#[test]
fn publish_releases_repository_lock_before_upload_and_supports_cancellation() {
    let temp = scratch();
    let repo = Repository::open(temp.path().join("repo")).unwrap();
    let snap = snapshot(&repo, &game(), b"synthetic-save-payload");
    let dev = device_id(&repo).unwrap();

    // Verify repository lock is already released during the Uploading stage.
    let dst = temp.path().join("remote-ok");
    fs::create_dir(&dst).unwrap();
    let remote = Remote::folder(&dst).unwrap();
    let cancel = AtomicBool::new(false);
    let mut saw_uploading_unlocked = false;
    let version = remote
        .publish_with_progress(&repo, &dev, &[snap.id.clone()], &cancel, |p| {
            if p.stage == PublishStage::Uploading {
                let guard = repo.lock();
                assert!(guard.is_ok(), "repository lock must not be held during upload");
                saw_uploading_unlocked = true;
            }
        })
        .unwrap();
    assert!(saw_uploading_unlocked);
    assert_eq!(remote.versions().unwrap(), vec![version]);

    // Verify cancellation aborts with Interrupted and publishes no history.
    let dst_cancel = temp.path().join("remote-cancel");
    fs::create_dir(&dst_cancel).unwrap();
    let remote_cancel = Remote::folder(&dst_cancel).unwrap();
    let cancel = AtomicBool::new(false);
    let err = remote_cancel
        .publish_with_progress(&repo, &dev, &[snap.id], &cancel, |p| {
            if p.stage == PublishStage::Uploading {
                cancel.store(true, Ordering::Release);
            }
        })
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert!(remote_cancel.versions().unwrap().is_empty());
}
