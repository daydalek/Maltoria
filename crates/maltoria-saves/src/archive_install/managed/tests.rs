use super::super::StandaloneBudget;
use super::*;
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;
fn group(entry: &Path, parts: &[PathBuf]) -> VerifiedGroup {
    VerifiedGroup {
        entry: entry.file_name().unwrap().to_str().unwrap().into(),
        parts: parts
            .iter()
            .map(|p| {
                let b = fs::read(p).unwrap();
                external::Volume {
                    name: p.file_name().unwrap().to_str().unwrap().into(),
                    reader: File::open(p).unwrap(),
                    len: b.len() as u64,
                    sha256: format!("{:x}", Sha256::digest(b)),
                }
            })
            .collect(),
    }
}
struct Fixture {
    _tmp: TempDir,
    tool: PathBuf,
    src: PathBuf,
    lib: PathBuf,
    base: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let tool =
            std::env::var_os("MALTORIA_TEST_7ZZ").expect("supply absolute verified official CLI");
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let lib = tmp.path().join("library");
        let base = tmp.path().join("private");
        for p in [&src, &lib, &base] {
            fs::create_dir(p).unwrap();
        }
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            tool: tool.into(),
            src,
            lib,
            base,
            _tmp: tmp,
        }
    }
    fn pack(&self, name: &str, item: &str, args: &[&str], secret: Option<&str>) -> Vec<PathBuf> {
        let archive = self._tmp.path().join(name);
        let mut p = Command::new(&self.tool)
            .current_dir(&self.src)
            .arg("a")
            .args(args)
            .arg(&archive)
            .arg(item)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = p.stdin.take().unwrap();
        if let Some(pw) = secret {
            write!(stdin, "{pw}\n{pw}\n").unwrap();
        }
        drop(stdin);
        assert!(p.wait().unwrap().success());
        if archive.is_file() {
            return vec![archive];
        }
        let mut vols: Vec<_> = fs::read_dir(self._tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("{name}."))
            })
            .collect();
        vols.sort();
        assert!(vols.len() > 1);
        vols
    }
    fn prepare(
        &self,
        groups: Vec<VerifiedGroup>,
        passwords: &BTreeMap<usize, SessionSecret>,
    ) -> Result<PreparedInstall, (Option<usize>, ManagedIssue)> {
        let m = fs::metadata(&self.lib).unwrap();
        prepare_groups_with_passwords_at_with_budget(
            groups,
            &self.base,
            &self.lib,
            (m.dev(), m.ino()),
            &self.tool,
            passwords,
            &AtomicBool::new(false),
            || StandaloneBudget,
        )
    }
}
#[test]
fn ordinary_typed_records_and_portable_names() {
    let rows = "Path = 作品\nSize = 0\nAttributes = D drwx------\nEncrypted = -\n\nPath = 作品/game.exe\nSize = 2\nAttributes = A -rw-r--r--\nEncrypted = +\nCRC = 1234ABCD\n\n";
    let e = listing::parse(rows.as_bytes()).unwrap();
    assert!(e[0].directory);
    assert!(e[1].encrypted);
    assert_eq!(e[1].crc, Some(0x1234_abcd));
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ to the pinned official release binary"]
fn official_cli_distinct_passwords_and_split_atomic_install() {
    let f = Fixture::new();
    let src = &f.src;
    fs::create_dir(src.join("作品")).unwrap();
    fs::write(src.join("作品/入口.exe"), b"MZsynthetic, never executed").unwrap();
    fs::write(src.join("作品/episode_01.dat"), b"novel").unwrap();
    fs::write(src.join("作品/empty_file"), []).unwrap();
    fs::create_dir(src.join("作品/empty_dir")).unwrap();
    fs::write(src.join("guide.txt"), b"manual").unwrap();
    let game = f.pack(
        "protected.7z",
        "作品",
        &["-t7z", "-mhe=on", "-p", "-v128b"],
        Some("first secret"),
    );
    let bonus = f.pack(
        "protected.zip",
        "guide.txt",
        &["-tzip", "-mem=AES256", "-p"],
        Some("different secret"),
    );
    let groups = || vec![group(&game[0], &game), group(&bonus[0], &bonus)];
    let mut secrets = BTreeMap::new();
    assert!(matches!(
        f.prepare(groups(), &secrets),
        Err((Some(0), ManagedIssue::PasswordRequired))
    ));
    secrets.insert(0, SessionSecret::new("incorrect".into()).unwrap());
    assert!(matches!(
        f.prepare(groups(), &secrets),
        Err((Some(0), ManagedIssue::PasswordOrDamaged))
    ));
    secrets.insert(0, SessionSecret::new("first secret".into()).unwrap());
    assert!(matches!(
        f.prepare(groups(), &secrets),
        Err((Some(1), ManagedIssue::PasswordRequired))
    ));
    secrets.insert(1, SessionSecret::new("incorrect".into()).unwrap());
    assert!(matches!(
        f.prepare(groups(), &secrets),
        Err((Some(1), ManagedIssue::PasswordOrDamaged))
    ));
    assert_eq!(fs::read_dir(&f.base).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&f.lib).unwrap().count(), 0);
    secrets.insert(1, SessionSecret::new("different secret".into()).unwrap());
    let prepared = f.prepare(groups(), &secrets).unwrap();
    let exe = Path::new("作品/入口.exe");
    assert_eq!(prepared.entrypoints(), &[exe.to_owned()]);
    let installed = prepared.commit("library-title", exe).unwrap();
    for (name, data) in [
        ("作品/入口.exe", &b"MZsynthetic, never executed"[..]),
        ("作品/episode_01.dat", b"novel"),
        ("guide.txt", b"manual"),
        ("作品/empty_file", b""),
    ] {
        assert_eq!(fs::read(installed.directory().join(name)).unwrap(), data);
    }
    assert!(installed.directory().join("作品/empty_dir").is_dir());
    installed.finish_registration().unwrap();
    assert!(game.iter().chain(&bonus).all(|p| p.is_file()));
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ to the pinned official release binary"]
fn official_cli_many_member_solid_verify_all_bytes() {
    let f = Fixture::new();
    let dir = f.src.join("assets");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("game.exe"), b"MZtest").unwrap();
    let mut expected = Vec::new();
    for i in 0..300u32 {
        let name = format!("episode_{:03}.dat", 299 - i);
        let bytes = i.to_le_bytes().repeat((1 + i as usize % 20) * 64);
        fs::write(dir.join(&name), &bytes).unwrap();
        expected.push((name, bytes));
    }
    let g = f.pack("solid.7z", "assets", &["-t7z", "-ms=on", "-mqs=on"], None);
    let start = Instant::now();
    let i = f
        .prepare(vec![group(&g[0], &g)], &BTreeMap::new())
        .unwrap()
        .commit("title", Path::new("assets/game.exe"))
        .unwrap();
    eprintln!("301 solid members: {:?}", start.elapsed());
    for (name, bytes) in expected {
        assert_eq!(
            fs::read(i.directory().join("assets").join(name)).unwrap(),
            bytes
        );
    }
    i.finish_registration().unwrap();
}

// This optional test reads only upstream libarchive's ordinary BSD-licensed
// v3.8.1 stored and 8-volume RAR5 fixtures, never executes their members. No
// proprietary writer, archive bytes, or third-party binary shipped here.
#[test]
#[ignore = "set MALTORIA_TEST_7ZZ and MALTORIA_TEST_RAR5_FIXTURES to the decoded upstream ordinary v3.8.1 samples"]
fn official_cli_rar5_stored_and_eight_volumes() {
    let f = Fixture::new();
    let href = PathBuf::from(std::env::var_os("MALTORIA_TEST_RAR5_FIXTURES").unwrap());
    let stored = href.join("test_read_format_rar5_stored.rar");
    let parts: Vec<_> = (1..=8)
        .map(|i| href.join(format!("test_read_format_rar5_multiarchive.part{i:02}.rar")))
        .collect();
    fs::write(f.src.join("game.exe"), b"MZfixture").unwrap();
    let game = f.pack("game.zip", "game.exe", &["-tzip"], None);
    let install = f
        .prepare(
            vec![
                group(&stored, std::slice::from_ref(&stored)),
                group(&parts[0], &parts),
                group(&game[0], &game),
            ],
            &BTreeMap::new(),
        )
        .unwrap()
        .commit("rar-sample", Path::new("game.exe"))
        .unwrap();
    assert_eq!(
        fs::read(install.directory().join("helloworld.txt")).unwrap(),
        b"hello libarchive test suite!\n"
    );
    let base = install
        .directory()
        .join("home/antek/temp/build/unrar5/libarchive/bin");
    for (name, sz, crc) in [
        ("bsdcat_test", 144608, 0x35277473),
        ("bsdtar_test", 365672, 0xe59665f8),
    ] {
        let bytes = fs::read(base.join(name)).unwrap();
        let mut c = Crc::new();
        c.update(&bytes);
        assert_eq!((bytes.len(), c.sum()), (sz, crc));
    }
    install.finish_registration().unwrap();
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ to the pinned official release binary"]
fn official_cli_visible_headers_wrong_password_can_retry() {
    let f = Fixture::new();
    fs::write(f.src.join("game.exe"), b"MZbenign stored demo").unwrap();
    let g = f.pack(
        "readable-headers.7z",
        "game.exe",
        &["-t7z", "-mx=0", "-mhe=off", "-p"],
        Some("synthetic correct"),
    );
    let mut passwords = BTreeMap::new();
    passwords.insert(0, SessionSecret::new("not the password".into()).unwrap());
    assert!(matches!(
        f.prepare(vec![group(&g[0], &g)], &passwords),
        Err((Some(0), ManagedIssue::PasswordOrDamaged))
    ));
    assert_eq!(fs::read_dir(&f.lib).unwrap().count(), 0);
    assert!(g[0].is_file());
    passwords.insert(0, SessionSecret::new("synthetic correct".into()).unwrap());
    assert!(f.prepare(vec![group(&g[0], &g)], &passwords).is_ok());
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ; classic .z01 acceptance also needs Info-ZIP zip as a fixture writer"]
fn official_cli_byte_split_and_classic_multidisk_zip() {
    let f = Fixture::new();
    let exe = Path::new("game.exe");
    let mut data = b"MZsynthetic".to_vec();
    data.extend((0u32..200_000).map(|n| (n % 197) as u8));
    fs::write(f.src.join(exe), &data).unwrap();
    let raw = f.pack("units.zip", "game.exe", &["-tzip", "-mx=0", "-v64k"], None);
    let end = f._tmp.path().join("classic.zip");
    let status = Command::new("zip")
        .current_dir(&f.src)
        .args(["-0", "-q", "-s", "64k"])
        .arg(&end)
        .arg(exe)
        .status()
        .unwrap();
    assert!(status.success());
    let mut classic: Vec<_> = fs::read_dir(f._tmp.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("classic.z")
        })
        .collect();
    classic.sort();
    assert!(classic.len() > 1);
    for (name, first, parts) in [("byte-split", &raw[0], &raw), ("classic", &end, &classic)] {
        let install = f
            .prepare(vec![group(first, parts)], &BTreeMap::new())
            .unwrap()
            .commit(name, exe)
            .unwrap();
        assert_eq!(fs::read(install.entrypoint()).unwrap(), data);
        install.finish_registration().unwrap();
        assert!(parts.iter().all(|p| p.exists()));
    }
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ to the pinned official release binary"]
fn official_cli_many_independent_members_offers_manual_before_extraction() {
    let f = Fixture::new();
    let dir = f.src.join("assets");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("game.exe"), b"MZtiny").unwrap();
    for i in 0..MAX_COMMANDS {
        fs::write(dir.join(format!("episode{i}.txt")), b"chapter").unwrap();
    }
    let parts = f.pack("bounded.zip", "assets", &["-tzip", "-mx=0"], None);
    assert!(matches!(
        f.prepare(vec![group(&parts[0], &parts)], &BTreeMap::new()),
        Err((_, ManagedIssue::Unsupported))
    ));
    assert_eq!(fs::read_dir(&f.base).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&f.lib).unwrap().count(), 0);
}

#[test]
#[ignore = "set MALTORIA_TEST_7ZZ to the pinned official release binary"]
fn official_cli_no_executable_is_not_a_password_error() {
    let f = Fixture::new();
    fs::write(f.src.join("manual.txt"), b"bonus").unwrap();
    let g = f.pack("bonus.7z", "manual.txt", &["-t7z", "-p"], Some("synthetic"));
    let passwords = BTreeMap::from([(0, SessionSecret::new("synthetic".into()).unwrap())]);
    assert!(matches!(
        f.prepare(vec![group(&g[0], &g)], &passwords),
        Err((None, ManagedIssue::NoEntrypoint))
    ));
    assert!(g[0].is_file());
    assert_eq!(fs::read_dir(&f.lib).unwrap().count(), 0);
}
