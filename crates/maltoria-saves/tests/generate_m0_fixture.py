"""Freeze a synthetic v0 repository using the byte traversal at commit 334b4916.

Run from any directory, then git diff --exit-code to check reproducibility.
No live directory, environment username or random timestamp is required.
"""
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).with_name("fixtures") / "m0"
SHA = hashlib.sha256


def emit(path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(json.dumps(obj, ensure_ascii=False, indent=2).encode())


def generate():
    catalog = []
    for n, container in enumerate(["/fixture/容器一", "/fixture/容器二", "/fixture/removed"]):
        entry = "steam:123"
        key = SHA(container.encode() + b"\0" + entry.encode()).hexdigest()
        repo = ROOT / key
        folders = [container + "/游戏/save", "/fixture/日本語/" + str(n) + "/save"]
        emit(repo / "settings.json", dict(folders=folders, automatic=False))
        timestamp = 1700000000000 + n
        snap = repo / f"snapshot-{timestamp}-00000000-0000-4000-8000-00000000000{n}"
        expected = {}
        digest = SHA()
        for i, paths in enumerate([{"進度.dat": f"slot-{n}\n".encode(), "空.txt": b""},
                                   {"游戏.dat": b"alternate"}]):
            # v0 pushes sorted children onto a stack and therefore visits them in reverse.
            prefix = f"{i + 1:02}-save"
            digest.update(prefix.encode() + b"\0\0")
            for name, data in sorted(paths.items(), reverse=True):
                rel = prefix + "/" + name
                dest = snap / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(data)
                digest.update(rel.encode() + b"\0\1" + SHA(data).digest())
                expected[rel] = data.hex()
        emit(snap / "manifest.json", dict(folders=folders, digest=digest.hexdigest(),
             bytes=sum(len(bytes.fromhex(v)) for v in expected.values()),
             automatic=False, created_ms=timestamp))
        if n == 1:
            corrupt = repo / "snapshot-1700000000008-broken" / "manifest.json"
            corrupt.parent.mkdir(parents=True, exist_ok=True)
            corrupt.write_bytes(b"{")
        catalog.append(dict(title="同一作品", container=container, entry=entry,
                            present=n != 2, repo=key, snapshot=snap.name, bytes_hex=expected))
    emit(ROOT / "expectations.json", catalog)


if __name__ == "__main__":
    generate()
