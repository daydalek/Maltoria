use super::*;
use crate::{Entry, GameIdentity, Location, Trigger};
use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
fn dav_http_date(ms: i64) -> String {
    let secs = (ms / 1000).max(0) as u64;
    let days = secs / 86400;
    let tod = secs % 86400;
    let (hh, mm, ss) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    // Civil date from Unix days; sufficient for fixture timestamps.
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m as usize).saturating_sub(1).min(11)];
    format!("Thu, {d:02} {month} {y} {hh:02}:{mm:02}:{ss:02} GMT")
}
fn age_folder_objects(dest: &std::path::Path) {
    for bucket in ["data", "history"] {
        let dir = dest.join("maltoria-remote-v1").join(bucket);
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
                .unwrap();
        }
    }
}
fn scratch() -> tempfile::TempDir {
    // Darwin TMPDIR typically begins with the /var -> /private/var alias.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn snapshot(repo: &Repository, game: &GameIdentity, body: &[u8]) -> Snapshot {
    let loc = Location {
        single_file: false,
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
fn newer_cross_provider_progress_is_not_hidden_by_an_older_id_match() {
    let t=scratch();let repo=Repository::open(t.path().join("repo")).unwrap();
    let dest=t.path().join("remote");fs::create_dir(&dest).unwrap();let remote=Remote::folder(&dest).unwrap();
    let mut one=game();one.original_title=Some("Ｆorest".into());one.bindings.insert("vndb".into(),"v1".into());
    let mut two=game();two.original_title=Some("forest".into());two.bindings.insert("bangumi".into(),"b1".into());
    let a=snapshot(&repo,&one,b"a");let mut b=snapshot(&repo,&two,b"b");
    b.id=id();b.created_ms=a.created_ms+100;repo.lock().unwrap().publish_snapshot(&b).unwrap();
    remote.publish(&repo,&id(),std::slice::from_ref(&a.id)).unwrap();
    remote.publish(&repo,&id(),std::slice::from_ref(&b.id)).unwrap();
    let next=remote.for_launch(&repo,&id(),&one,a.created_ms).unwrap().unwrap();
    assert_eq!(next.1.id,b.id);
}
#[test]
fn launch_check_distinguishes_empty_history_from_another_work() {
    let t=scratch();
    let repo=Repository::open(t.path().join("repo")).unwrap();
    let path=t.path().join("remote");
    fs::create_dir(&path).unwrap();let remote=Remote::folder(&path).unwrap();
    let g=game();let blank=remote.check_for_launch(&repo,&id(),&g,0).unwrap();
    assert!(blank.0.is_none() && !blank.1);
    let mut other=game();other.title="Different visual novel".into();other.original_title=Some("A different title".into());
    let history=snapshot(&repo,&other,b"other");remote.publish(&repo,&id(),&[history.id]).unwrap();
    let mismatched=remote.check_for_launch(&repo,&id(),&g,0).unwrap();
    assert!(mismatched.0.is_none() && mismatched.1);
}
#[test]
fn guided_backups_reuse_receipts_and_chunks_without_local_payloads() {
    let t = scratch();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let dest = t.path().join("external");
    let live = t.path().join("game");
    fs::create_dir(&dest).unwrap();
    fs::create_dir(&live).unwrap();
    let mut game = game();
    game.steam_app_id = Some("1234".into());
    let target = batch::Target {
        game: game.clone(),
        sources: Ok(vec![crate::Source {
            location: Location { id: id(), root: "custom".into(), ..Default::default() },
            physical: live.clone(),
        }]),
    };
    let remote = Remote::folder(&dest).unwrap();
    let cancel = AtomicBool::new(false);
    let plan = || StagedBackup::prepare(&repo, std::slice::from_ref(&target), &cancel, |_| Ok(()), |_,_,_| {}).unwrap();
    let deliver = |plan: &StagedBackup| plan.deliver(&repo, &remote, "folder-a", &cancel, &mut |_| {});
    let path = live.join("slot");
    let mut bytes = vec![1; CHUNK + 1];
    fs::write(&path, &bytes).unwrap();
    let (first, stats) = deliver(&plan()).unwrap();
    assert!(stats.added < 64 << 10);
    let repeated = plan();
    assert!(repeated.current_at("folder-a"));
    assert!(!repeated.current_at("folder-b"));
    let (again, stats) = deliver(&repeated).unwrap();
    assert_eq!(first, again);
    assert_eq!(stats.added, 0);
    assert_eq!(stats.reused, bytes.len() as u64);
    let data = dest.join(NS).join("data");
    let count = || fs::read_dir(&data).unwrap().count();
    let before = count();
    bytes[CHUNK] = 2;
    fs::write(&path, &bytes).unwrap();
    assert!(deliver(&repeated).is_err());
    let (second, stats) = deliver(&plan()).unwrap();
    assert_eq!(stats.reused, CHUNK as u64);
    assert_eq!(count(), before + 2, "one changed block plus one manifest");
    assert_eq!(remote.versions().unwrap().len(), 2);
    assert!(repo.list_snapshots().unwrap().is_empty());
    assert!(!repo.object_path(&sha(&bytes)).unwrap().exists());
    let mut other = game.clone();
    other.install_id = id();
    other.set_id = id();
    let (latest, snap) = remote.latest_for_game(&id(), &other, 0).unwrap().unwrap();
    assert_eq!(latest, second);
    let catalog = remote.continuations(&id()).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].created_ms, snap.created_ms);
    assert_eq!(catalog[0].locations, snap.locations);
    assert!(catalog[0].matches(&other));
    assert!(remote.continuations(&first.device).unwrap().is_empty());
    assert!(remote.latest_for_game(&first.device, &other, 0).unwrap().is_none());
    other.account = Some("other".into());
    assert!(remote.latest_for_game(&id(), &other, 0).unwrap().is_none());
    let new_device = Repository::open(t.path().join("other")).unwrap();
    remote.retrieve_selection(&new_device, &latest, Some(&snap.id)).unwrap();
    assert_eq!(fs::read(new_device.object_path(&sha(&bytes)).unwrap()).unwrap(), bytes);
}

#[test]
fn guided_single_file_upload_and_retrieve_never_include_siblings() {
    let t = scratch();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let dest = t.path().join("external");
    fs::create_dir(&dest).unwrap();
    let path = t.path().join("bgi.gdb");
    fs::write(&path, b"progress").unwrap();
    fs::write(t.path().join("script.arc"), b"assets").unwrap();
    let target = batch::Target {
        game: game(),
        sources: Ok(vec![crate::Source {
            location: Location { single_file: true, id: id(), root: "game".into(), relative: "bgi.gdb".into(), label: "bgi.gdb".into() },
            physical: path,
        }]),
    };
    let remote = Remote::folder(&dest).unwrap();
    let cancel = AtomicBool::new(false);
    let plan = StagedBackup::prepare(&repo, &[target], &cancel, |_| Ok(()), |_, _, _| {}).unwrap();
    let (version, _) = plan.deliver(&repo, &remote, "folder-a", &cancel, &mut |_| {}).unwrap();
    let receiver = Repository::open(t.path().join("receiver")).unwrap();
    remote.retrieve_selection(&receiver, &version, None).unwrap();
    let snap = receiver.list_snapshots().unwrap().pop().unwrap();
    assert!(snap.locations[0].single_file);
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(fs::read(receiver.object_path(&sha(b"progress")).unwrap()).unwrap(), b"progress");
    assert!(!receiver.object_path(&sha(b"assets")).unwrap().exists());
}

#[test]
fn prefix_insert_reuses_incompressible_tail_and_both_protocols_restore_independently() {
    let tmp = scratch();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let dest = tmp.path().join("external");
    let live = tmp.path().join("live");
    fs::create_dir(&dest).unwrap();
    fs::create_dir(&live).unwrap();
    let remote = Remote::folder(&dest).unwrap();
    let old = snapshot(&repo, &game(), b"legacy");
    let legacy = remote
        .publish_legacy(&repo, &device_id(&repo).unwrap(), &[old.id.clone()])
        .unwrap();
    let target = batch::Target {
        game: game(),
        sources: Ok(vec![crate::Source {
            location: Location { id: id(), root: "custom".into(), ..Default::default() },
            physical: live.clone(),
        }]),
    };
    let cancel = AtomicBool::new(false);
    let deliver = || {
        let plan = StagedBackup::prepare(&repo, std::slice::from_ref(&target), &cancel, |_| Ok(()), |_, _, _| {}).unwrap();
        plan.deliver(&repo, &remote, "folder", &cancel, &mut |_| {}).unwrap()
    };
    // Deterministic high-entropy data: compression cannot hide bad boundaries.
    let mut state = 9173u64;
    let mut data = vec![0; 5 << 20];
    for chunk in data.chunks_exact_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    let slot = live.join("slot");
    fs::write(&slot, &data).unwrap();
    let (first, base) = deliver();
    assert!(base.added >= data.len() as u64);
    data.insert(0, 42);
    fs::write(&slot, &data).unwrap();
    let (second, delta) = deliver();
    assert!(delta.reused >= 3 << 20, "{delta:?}");
    assert!(delta.added < 2 << 20, "{delta:?}");
    eprintln!("prefix insertion: {base:?} -> {delta:?}");
    assert_eq!(remote.versions().unwrap(), [second.clone(), first.clone(), legacy.clone()]);
    assert!(second.name().unwrap().starts_with("v3_"));
    assert!(!legacy.name().unwrap().starts_with("v2_"));
    // No previous receipts or previous snapshots are required by a new device.
    fs::remove_file(dest.join(NS).join("history").join(first.name().unwrap())).unwrap();
    let receiver = Repository::open(tmp.path().join("receiver")).unwrap();
    remote.retrieve(&receiver, &second).unwrap();
    assert_eq!(fs::read(receiver.object_path(&sha(&data)).unwrap()).unwrap(), data);
    remote.retrieve(&receiver, &legacy).unwrap();
    assert_eq!(receiver.read_snapshot(&old.id).unwrap(), old);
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
    mtimes: BTreeMap<String, i64>,
    puts: BTreeMap<String, usize>,
    gets: BTreeMap<String, usize>,
    data_get_bytes: u64,
    corrupt_data_get: bool,
    slow_get: bool,
    fail_history: bool,
    fail_move_conflict: bool,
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
            "GET" => {
                *state.gets.entry(path.into()).or_default() += 1;
                if state.slow_get {
                    thread::sleep(Duration::from_millis(40));
                }
                match state.files.get(path) {
                    Some(data) => {
                        if path.contains("/data/") {
                            state.data_get_bytes += data.len() as u64;
                        }
                        let mut body = data.clone();
                        if state.corrupt_data_get && path.contains("/data/") && !body.is_empty() {
                            body[0] ^= 0xff;
                            state.corrupt_data_get = false;
                        }
                        (200, body)
                    }
                    None => (404, vec![b'x'; state.not_found_size]),
                }
            }
            "PUT" => {
                assert!(path.contains("/.staging-"));
                assert_eq!(headers["if-none-match"], "*");
                *state.puts.entry(sha(&data)).or_default() += 1;
                if state.disconnect_digest.as_ref() == Some(&sha(&data)) {
                    state.disconnect_digest = None;
                    return; // close socket before staging or returning status
                }
                state.mtimes.insert(path.into(), crate::now_ms());
                state.files.insert(path.into(), data);
                (201, vec![])
            }
            "MOVE" => {
                assert_eq!(headers["overwrite"], "F");
                let u = Url::parse(&headers["destination"]).unwrap();
                let dst = u.path();
                if state.fail_history && dst.contains("/history/") {
                    (503, vec![])
                } else if state.fail_move_conflict {
                    if !state.files.contains_key(dst) {
                        if let Some(bytes) = state.files.get(path).cloned() {
                            state.files.insert(dst.into(), bytes);
                        }
                    }
                    (412, vec![])
                } else if state.files.contains_key(dst) {
                    (412, vec![])
                } else {
                    let b = state.files.remove(path).unwrap();
                    let stamp = state.mtimes.remove(path).unwrap_or_else(crate::now_ms);
                    state.files.insert(dst.into(), b);
                    state.mtimes.insert(dst.into(), stamp);
                    (201, vec![])
                }
            }
            "PROPFIND" => {
                assert_eq!(headers["depth"], "1");
                let mut x = String::from("<d:multistatus xmlns:d='DAV:'>");
                for key in state.files.keys().filter(|k| k.starts_with(path)) {
                    let size = state.files[key].len();
                    let stamp = state.mtimes.get(key).copied().unwrap_or(0);
                    let date = dav_http_date(stamp);
                    x.push_str(&format!(
                        "<d:response><d:href>{key}</d:href><d:propstat><d:prop><d:getcontentlength>{size}</d:getcontentlength><d:getlastmodified>{date}</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                    ))
                }
                x.push_str("</d:multistatus>");
                (207, x.into_bytes())
            }
            "DELETE" => {
                if state.files.remove(path).is_some() {
                    state.mtimes.remove(path);
                    (204, vec![])
                } else {
                    (404, vec![])
                }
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
fn guided_dav_retry_only_retransmits_uncommitted_history() {
    let server = Server::start();
    let tmp = scratch();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let live = tmp.path().join("live");
    fs::create_dir(&live).unwrap();
    fs::write(live.join("slot"), vec![b'x'; 512 << 10]).unwrap();
    let target = batch::Target {
        game: game(),
        sources: Ok(vec![crate::Source {
            location: Location { id: id(), root: "custom".into(), ..Default::default() },
            physical: live,
        }]),
    };
    let remote = Remote::dav(&server.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let cancel = AtomicBool::new(false);
    let plan = StagedBackup::prepare(&repo, std::slice::from_ref(&target), &cancel, |_| Ok(()), |_, _, _| {}).unwrap();
    let deliver = || plan.deliver(&repo, &remote, "dav", &cancel, &mut |_| {});
    server.state.lock().unwrap().fail_history = true;
    assert!(deliver().is_err());
    assert!(remote.versions().unwrap().is_empty());
    assert!(repo.last_delivery(&target.game).unwrap().is_none());
    server.state.lock().unwrap().fail_history = false;
    let (version, stats) = deliver().unwrap();
    assert_eq!(stats.reused, 512 << 10);
    let writes = server.state.lock().unwrap().puts.clone();
    for (hash, count) in &writes {
        assert_eq!(*count, if hash == &version.digest { 2 } else { 1 });
    }
    assert_eq!(deliver().unwrap().1.added, 0);
    assert_eq!(server.state.lock().unwrap().puts, writes);
    assert_eq!(remote.versions().unwrap(), [version]);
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
    for (hash, count) in &uploaded {
        if hash != &second.digest {
            assert_eq!(*count, 1, "retry retransmitted committed object {hash}");
        }
    }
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
    assert!(first <= 15, "first publish used {first} requests");
    assert!(next <= 10, "incremental publish used {next} requests");
    eprintln!(
        "32 tiny files: first {first} requests/{:?}; one changed: {next}/{duration:?}",
        now.duration_since(start)
    );
    assert!(
        remote_receipt_is_v3(&r, &d),
        "manual publish must emit a protocol 3 receipt"
    );
}

fn remote_receipt_is_v3(remote: &Remote, device: &str) -> bool {
    remote
        .versions()
        .unwrap()
        .iter()
        .any(|v| v.device == device && v.name().unwrap().starts_with("v3_"))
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
    let v = r.publish_legacy(&a, &device, &[old.id]).unwrap();
    let s = snapshot(&a, &old.game, &data);
    srv.state.lock().unwrap().disconnect_digest = Some(sha(b"tail"));
    assert!(r
        .publish_legacy(&a, &device, std::slice::from_ref(&s.id))
        .is_err());
    assert_eq!(r.versions().unwrap(), vec![v]);
    r.publish_legacy(&a, &device, &[s.id]).unwrap();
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
        format: 1,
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

#[test]
fn dav_successful_move_skips_second_readback_conflict_still_reads() {
    let srv = Server::start();
    let t = scratch();
    let repo = Repository::open(t.path().join("a")).unwrap();
    let r = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let body = b"dav-readback";
    let snap = snapshot(&repo, &game(), body);
    let device = id();
    r.publish(&repo, &device, &[snap.id.clone()]).unwrap();
    let key = sha(body);
    let dest = format!("/chosen/{NS}/data/{key}");
    let dest_gets = srv
        .state
        .lock()
        .unwrap()
        .gets
        .get(&dest)
        .copied()
        .unwrap_or(0);
    assert_eq!(dest_gets, 0, "MOVE 201 must not GET the published object again");

    // A concurrent winner is reported as MOVE 412; the published bytes must
    // still be fetched and compared.
    let other = snapshot(&repo, &game(), b"conflict-bytes");
    let conflict_key = sha(b"conflict-bytes");
    let conflict_dest = format!("/chosen/{NS}/data/{conflict_key}");
    srv.state.lock().unwrap().fail_move_conflict = true;
    r.publish(&repo, &device, &[other.id]).unwrap();
    let conflict_gets = srv
        .state
        .lock()
        .unwrap()
        .gets
        .get(&conflict_dest)
        .copied()
        .unwrap_or(0);
    assert!(
        conflict_gets >= 1,
        "MOVE 412 must still GET the published winner, got {conflict_gets}"
    );
}

fn incompressible(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    let mut data = vec![0; len];
    for chunk in data.chunks_exact_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    data
}

#[test]
fn incremental_retrieve_reuses_local_fastcdc_blocks() {
    let srv = Server::start();
    let t = scratch();
    let source = Repository::open(t.path().join("a")).unwrap();
    let dest_repo = Repository::open(t.path().join("b")).unwrap();
    let live = t.path().join("live");
    fs::create_dir(&live).unwrap();
    let remote = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let mut game = game();
    let target = |game: GameIdentity| batch::Target {
        game,
        sources: Ok(vec![crate::Source {
            location: Location {
                id: id(),
                root: "custom".into(),
                ..Default::default()
            },
            physical: live.clone(),
        }]),
    };
    let cancel = AtomicBool::new(false);
    let mut bytes = incompressible(8 << 20, 9173);
    fs::write(live.join("slot"), &bytes).unwrap();
    let first_target = target(game.clone());
    let plan = StagedBackup::prepare(
        &source,
        std::slice::from_ref(&first_target),
        &cancel,
        |_| Ok(()),
        |_, _, _| {},
    )
    .unwrap();
    let (first, _) = plan
        .deliver(&source, &remote, "dav", &cancel, &mut |_| {})
        .unwrap();
    remote.retrieve(&dest_repo, &first).unwrap();
    bytes[..4096].fill(7);
    fs::write(live.join("slot"), &bytes).unwrap();
    let plan = StagedBackup::prepare(
        &source,
        std::slice::from_ref(&first_target),
        &cancel,
        |_| Ok(()),
        |_, _, _| {},
    )
    .unwrap();
    let (second, _) = plan
        .deliver(&source, &remote, "dav", &cancel, &mut |_| {})
        .unwrap();
    srv.state.lock().unwrap().data_get_bytes = 0;
    remote.retrieve(&dest_repo, &second).unwrap();
    let downloaded = srv.state.lock().unwrap().data_get_bytes;
    assert!(
        downloaded < 1 << 20,
        "incremental retrieve downloaded {downloaded} bytes"
    );
    dest_repo
        .verify_object(&sha(&bytes), bytes.len() as u64)
        .unwrap();
    assert_eq!(
        fs::read(dest_repo.object_path(&sha(&bytes)).unwrap()).unwrap(),
        bytes
    );
    let _ = &mut game;
}

#[test]
fn concurrent_retrieve_rejects_corruption_and_releases_lock() {
    let srv = Server::start();
    let t = scratch();
    let source = Repository::open(t.path().join("a")).unwrap();
    let dest = Repository::open(t.path().join("b")).unwrap();
    let live = t.path().join("live");
    fs::create_dir(&live).unwrap();
    let bytes = incompressible(3 << 20, 4242);
    fs::write(live.join("slot"), &bytes).unwrap();
    let remote = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let target = batch::Target {
        game: game(),
        sources: Ok(vec![crate::Source {
            location: Location {
                id: id(),
                root: "custom".into(),
                ..Default::default()
            },
            physical: live,
        }]),
    };
    let cancel = AtomicBool::new(false);
    let plan = StagedBackup::prepare(
        &source,
        std::slice::from_ref(&target),
        &cancel,
        |_| Ok(()),
        |_, _, _| {},
    )
    .unwrap();
    let (version, _) = plan
        .deliver(&source, &remote, "dav", &cancel, &mut |_| {})
        .unwrap();
    srv.state.lock().unwrap().corrupt_data_get = true;
    assert!(remote.retrieve(&dest, &version).is_err());
    assert!(dest.list_snapshots().unwrap().is_empty());

    srv.state.lock().unwrap().slow_get = true;
    let dest2 = Repository::open(t.path().join("c")).unwrap();
    let remote2 = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let worker = thread::spawn(move || remote2.retrieve(&dest2, &version));
    thread::sleep(Duration::from_millis(30));
    let observer = Repository::open(t.path().join("c")).unwrap();
    let locked = observer.lock();
    assert!(locked.is_ok(), "download must release the repository lock");
    drop(locked);
    worker.join().unwrap().unwrap();
}

#[test]
fn remote_metadata_cache_hits_and_rejects_corruption() {
    let srv = Server::start();
    let t = scratch();
    let repo = Repository::open(t.path().join("a")).unwrap();
    let remote = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let device = id();
    let mut ids = Vec::new();
    let mut games = Vec::new();
    for i in 0..50 {
        let mut g = game();
        g.title = format!("Fixture {i}");
        let snap = snapshot(&repo, &g, format!("save-{i}").as_bytes());
        ids.push(snap.id);
        games.push(g);
    }
    remote.publish(&repo, &device, &ids).unwrap();
    let reader = Repository::open(t.path().join("cache")).unwrap();
    let foreign = id();
    remote
        .continuations_cached(&reader, &foreign)
        .unwrap();
    remote
        .latest_for_game_cached(&reader, &foreign, &games[0], 0)
        .unwrap();
    let history_gets = |state: &State| {
        state
            .gets
            .iter()
            .filter(|(path, _)| path.contains("/history/") || path.contains("/data/"))
            .map(|(_, n)| *n)
            .sum::<usize>()
    };
    let before = history_gets(&srv.state.lock().unwrap());
    remote
        .continuations_cached(&reader, &foreign)
        .unwrap();
    remote
        .latest_for_game_cached(&reader, &foreign, &games[0], 0)
        .unwrap();
    let after = history_gets(&srv.state.lock().unwrap());
    assert_eq!(after, before, "cached metadata must not refetch history or manifests");

    let cache = reader.root().join("remote-cache-v1");
    for kind in ["history", "game"] {
        for entry in fs::read_dir(cache.join(kind)).unwrap() {
            fs::write(entry.unwrap().path(), b"{}").unwrap();
        }
    }
    remote
        .latest_for_game_cached(&reader, &foreign, &games[0], 0)
        .unwrap();
    let recovered = history_gets(&srv.state.lock().unwrap());
    assert!(recovered > after, "tampered cache must fall back to the remote");
}

#[test]
fn folder_gc_keeps_shared_blocks_respects_grace_and_restores_remaining() {
    let t = scratch();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let dest = t.path().join("external");
    fs::create_dir(&dest).unwrap();
    let remote = Remote::folder(&dest).unwrap();
    let g = game();
    let first = snapshot(&repo, &g, b"shared-and-first");
    let v1 = remote.publish(&repo, &id(), std::slice::from_ref(&first.id)).unwrap();
    let second = snapshot(&repo, &g, b"shared-and-second");
    let v2 = remote.publish(&repo, &id(), std::slice::from_ref(&second.id)).unwrap();
    let usage = remote.usage().unwrap();
    assert_eq!(usage.history, 2);
    assert!(usage.data_objects > 0 && usage.data_bytes > 0);

    // Fresh orphans must stay inside the 24h grace window.
    let keep = vec![v2.clone()];
    let remove = vec![v1.clone()];
    let fresh = remote.preview_gc(&keep).unwrap();
    assert!(fresh.reclaim_objects.is_empty());
    assert!(fresh.withheld_recent > 0);

    age_folder_objects(&dest);
    let preview = remote.preview_gc(&keep).unwrap();
    assert!(!preview.reclaim_objects.is_empty());
    remote.apply_gc(&remove, &preview).unwrap();
    assert_eq!(remote.versions().unwrap(), vec![v2.clone()]);
    let after = remote.usage().unwrap();
    assert_eq!(after.history, 1);
    assert!(after.data_bytes < usage.data_bytes);
    let reader = Repository::open(t.path().join("reader")).unwrap();
    assert_eq!(remote.retrieve(&reader, &v2).unwrap(), vec![second.id.clone()]);
    reader
        .verify_object(&sha(b"shared-and-second"), b"shared-and-second".len() as u64)
        .unwrap();
}

#[test]
fn loopback_dav_gc_deletes_aged_orphans_only() {
    let srv = Server::start();
    let t = scratch();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let remote = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let g = game();
    let first = snapshot(&repo, &g, b"dav-first");
    let v1 = remote.publish(&repo, &id(), std::slice::from_ref(&first.id)).unwrap();
    let second = snapshot(&repo, &g, b"dav-second");
    let v2 = remote.publish(&repo, &id(), std::slice::from_ref(&second.id)).unwrap();
    let keep = vec![v2.clone()];
    let recent = remote.preview_gc(&keep).unwrap();
    assert!(recent.reclaim_objects.is_empty());
    {
        let mut state = srv.state.lock().unwrap();
        for stamp in state.mtimes.values_mut() {
            *stamp = 1_000;
        }
    }
    let preview = remote.preview_gc(&keep).unwrap();
    assert!(!preview.reclaim_objects.is_empty());
    remote.apply_gc(&[v1], &preview).unwrap();
    assert_eq!(remote.versions().unwrap(), vec![v2.clone()]);
    let reader = Repository::open(t.path().join("reader")).unwrap();
    remote.retrieve(&reader, &v2).unwrap();
}

#[test]
fn multi_game_shared_small_file_publishes_and_restores_without_panic() {
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let dst = t.path().join("remote");
    fs::create_dir(&dst).unwrap();
    let r = Remote::folder(&dst).unwrap();
    let shared = b"shared-small-save-payload";
    let s1 = snapshot(&a, &game(), shared);
    let s2 = snapshot(&a, &game(), shared);
    let v = r
        .publish(&a, &id(), &[s1.id.clone(), s2.id.clone()])
        .unwrap();
    let imported = r.retrieve(&b, &v).unwrap();
    assert_eq!(imported.len(), 2);
    b.verify_object(&sha(shared), shared.len() as u64).unwrap();
}

#[test]
fn zero_byte_file_with_small_file_publishes_and_restores_cleanly() {
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let dst = t.path().join("remote");
    fs::create_dir(&dst).unwrap();
    let r = Remote::folder(&dst).unwrap();
    let mut s = snapshot(&a, &game(), b"small-non-empty");
    let empty_hash = sha(b"");
    let guard = a.lock().unwrap();
    guard.put_object(&b""[..], &empty_hash, 0).unwrap();
    s.id = id();
    s.entries.push(Entry {
        location_id: s.locations[0].id.clone(),
        path: "empty.flag".into(),
        object: Some(empty_hash.clone()),
        size: 0,
    });
    guard.publish_snapshot(&s).unwrap();
    drop(guard);
    let v = r.publish(&a, &id(), std::slice::from_ref(&s.id)).unwrap();
    assert_eq!(r.retrieve(&b, &v).unwrap(), vec![s.id]);
    b.verify_object(&empty_hash, 0).unwrap();
    b.verify_object(&sha(b"small-non-empty"), b"small-non-empty".len() as u64)
        .unwrap();
}

#[test]
fn packed_small_files_retrieve_fetches_pack_once() {
    let srv = Server::start();
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let b = Repository::open(t.path().join("b")).unwrap();
    let r = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let mut s = snapshot(&a, &game(), b"slot-0");
    s.id = id();
    let guard = a.lock().unwrap();
    for i in 1..12 {
        let payload = format!("packed-small-file-{i}");
        let h = sha(payload.as_bytes());
        guard
            .put_object(payload.as_bytes(), &h, payload.len() as u64)
            .unwrap();
        s.entries.push(Entry {
            location_id: s.locations[0].id.clone(),
            path: format!("slot-{i}.dat"),
            object: Some(h),
            size: payload.len() as u64,
        });
    }
    guard.publish_snapshot(&s).unwrap();
    drop(guard);
    let v = r.publish(&a, &id(), std::slice::from_ref(&s.id)).unwrap();
    srv.state.lock().unwrap().gets.clear();
    r.retrieve(&b, &v).unwrap();
    let data_gets: usize = srv
        .state
        .lock()
        .unwrap()
        .gets
        .iter()
        .filter(|(path, _)| path.contains("/data/"))
        .map(|(_, n)| *n)
        .sum();
    // 1 GET for the game manifest + 1 GET for the shared pack (not 12).
    assert_eq!(data_gets, 2, "expected 1 manifest + 1 pack GET, got {data_gets}");
}

#[test]
fn dav_fresh_session_incremental_publish_deduplicates_existing_blocks() {
    let srv = Server::start();
    let t = scratch();
    let a = Repository::open(t.path().join("a")).unwrap();
    let g = game();
    let payload = incompressible(512 << 10, 7777);
    let s = snapshot(&a, &g, &payload);
    let device = id();
    let first_session = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    first_session
        .publish(&a, &device, std::slice::from_ref(&s.id))
        .unwrap();
    let puts_after_first = srv.state.lock().unwrap().puts.clone();
    // Fresh Remote::dav instance simulates an app restart.
    let second_session = Remote::dav(&srv.url, Some(("u".into(), "p".into())), None, true).unwrap();
    let s2 = snapshot(&a, &g, &payload);
    second_session.publish(&a, &device, &[s2.id]).unwrap();
    let puts_after_second = srv.state.lock().unwrap().puts.clone();
    // All existing data blocks must not be re-uploaded.
    for (hash, count) in &puts_after_first {
        if let Some(after) = puts_after_second.get(hash) {
            assert_eq!(*after, *count, "fresh DAV session re-uploaded existing block {hash}");
        }
    }
}

#[test]
fn parse_rfc3339_ms_supports_timezone_offsets() {
    let utc = parse_rfc3339_ms("2026-01-01T00:00:00Z").unwrap();
    assert_eq!(parse_rfc3339_ms("2026-01-01T00:00:00z"), Some(utc));
    assert_eq!(parse_rfc3339_ms("2026-01-01T08:00:00+08:00"), Some(utc));
    assert_eq!(parse_rfc3339_ms("2025-12-31T19:00:00-05:00"), Some(utc));
    assert_eq!(parse_rfc3339_ms("2026-01-01T00:00:00.250+00:00"), Some(utc + 250));
    assert!(parse_rfc3339_ms("2026-01-01T00:00:00+25:00").is_none());
}

#[test]
fn same_device_reinstall_and_empty_folder_restore_cloud_backup() {
    let t = scratch();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let dest = t.path().join("remote");
    let bottle = t.path().join("bottle");
    let save_dir = bottle.join("drive_c/users/alice/Documents/Forest");
    fs::create_dir_all(&dest).unwrap();
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("slot1.sav"), b"chapter-5").unwrap();

    let ctx = crate::identity::CatalogEntry {
        key: crate::identity::EntryKey {
            container: bottle.display().to_string(),
            entry: "forest".into(),
        },
        work: crate::identity::Work {
            title: "Forest".into(),
            original_title: Some("Forest".into()),
            bindings: [("vndb".into(), "v123".into())].into(),
            ..Default::default()
        },
        container_name: "Default".into(),
        executable: None,
        game_directory: Some(bottle.join("game")),
        profile_user: Some("alice".into()),
        active_prefix: Some(bottle.clone()),
        backend: "wine".into(),
        scope_path: None,
        account: None,
    };
    let (bound_game, sources) =
        crate::identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&save_dir))
            .unwrap();
    let snap = repo
        .lock()
        .unwrap()
        .capture(&bound_game, &sources, Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot;
    let remote = Remote::folder(&dest).unwrap();
    let dev = device_id(&repo).unwrap();
    let version = remote
        .publish(&repo, &dev, std::slice::from_ref(&snap.id))
        .unwrap();

    // Legacy other-device-only API stays unchanged.
    assert!(remote.continuations(&dev).unwrap().is_empty());
    assert!(remote.latest_for_game(&dev, &bound_game, 0).unwrap().is_none());

    // While live local saves exist on disk, continuations_cached and for_launch (with since > 0) skip same-device.
    assert!(remote.continuations_cached(&repo, &dev).unwrap().is_empty());
    assert!(
        remote
            .for_launch(&repo, &dev, &bound_game, snap.created_ms)
            .unwrap()
            .is_none()
    );

    // continuations_all and for_launch_all_devices always include this device's cloud history.
    let all = remote.continuations_all(Some(&repo)).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].game.title, "Forest");
    let direct = remote
        .for_launch_all_devices(&repo, &bound_game, 0)
        .unwrap()
        .unwrap();
    assert_eq!(direct.0, version);
    assert_eq!(direct.1.id, snap.id);

    // Case 1: Fresh install / recreated bottle on the SAME device (since == 0, fresh lookup identity).
    let fresh_lookup = crate::identity::presets::lookup_identity(&ctx);
    let reinstall = remote
        .for_launch(&repo, &dev, &fresh_lookup, 0)
        .unwrap()
        .unwrap();
    assert_eq!(reinstall.1.id, snap.id);

    // Case 2: Local save folder wiped/emptied on the SAME device even when `since > 0`.
    fs::remove_file(save_dir.join("slot1.sav")).unwrap();
    let wiped = remote
        .for_launch(&repo, &dev, &bound_game, snap.created_ms)
        .unwrap()
        .unwrap();
    assert_eq!(wiped.1.id, snap.id);
    // continuations_cached also surfaces the game now that no live local saves exist.
    let cached = remote.continuations_cached(&repo, &dev).unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].game.title, "Forest");
}

