"""Independent v1 encoder, interoperability fixtures and synthetic benchmark.

python3 reference.py --write  # regenerate fixtures
python3 reference.py --bench  # compare indexed vs grouped gzip
"""
import argparse, gzip, hashlib, json, random, struct, time, zlib
from pathlib import Path
HERE = Path(__file__).parent


def sha(data):
    return hashlib.sha256(data).hexdigest()


def wire(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(',', ':')).encode()


def uid(n):
    return f'01234567-1234-4abc-9abc-{n:012x}'


def pack(path, games, mutate=None, required=None):
    data = bytearray(b'MALTSAV1' if len(games) == 1 else b'MALTBAK1')
    index = []
    for i, payload in enumerate(games):
        h = sha(payload)
        identity = dict(install_id=uid(1+i*10), set_id=uid(2+i*10), title='同名 / 同作',
                        original_title='日文', developer=None, bindings={'unknown': '001'},
                        backend='wine', account=None, source='custom', steam_app_id=None, container_label='容器')
        lid = uid(3+i*10)
        sid = uid(4+i*10)
        snap = dict(version=1, id=sid, game=identity, created_ms=111,
                    trigger='legacy-exit', locations=[dict(id=lid,root='custom',relative='',label='保存')],
                    entries=[dict(location_id=lid, path='', object=None, size=0),
                             dict(location_id=lid,path='記録.sav', object=h, size=len(payload))])
        inner = dict(version=1,required=[],snapshots=[snap])
        if mutate is not None:
            mutate(inner)
        man = wire(inner)
        raw = struct.pack('<Q',len(man))+man+payload
        zipped = gzip.compress(raw, compresslevel=3, mtime=0)
        index.append(dict(game_id=identity['set_id'], title=identity['title'], identity=identity,
                          versions=[dict(snapshot_id=sid,created_at=111,reason='legacy-exit')],
                          offset=len(data), compressed_bytes=len(zipped), raw_bytes=len(raw),sha256=sha(zipped)))
        data.extend(zipped)
    trailer=wire(dict(version=1,required=required or [],games=index))
    path.write_bytes(data+trailer+struct.pack('<Q',len(trailer))+hashlib.sha256(trailer).digest()+b'MALTIDX1')


def measure():
    # A deliberately cross-game-redundant 16 KiB prefix plus unique suffix.
    # Grouped gzip can reuse the prefix, illustrating the real tradeoff.
    rng=random.Random(42)
    shared=rng.randbytes(16000)
    games=[shared+rng.randbytes(4000) for _ in range(100)]
    separate=[gzip.compress(g,compresslevel=3,mtime=0) for g in games]
    grouped=gzip.compress(b''.join(games),compresslevel=3,mtime=0)
    print('games/raw bytes',len(games),sum(map(len,games)))
    for name, compressed, selected in [('independent',b''.join(separate),separate[-1]),('grouped',grouped,grouped)]:
        t=time.perf_counter()
        for _ in range(100):
            raw=zlib.decompress(selected,16+zlib.MAX_WBITS)
            assert raw[-len(games[-1]):]==games[-1]
        print(name,'stored/last-game-read/last-game-inflated bytes',len(compressed),len(selected),len(raw),
              'mean decode ms',round((time.perf_counter()-t)*10,3))

if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('--write',action='store_true')
    p.add_argument('--bench',action='store_true')
    args=p.parse_args()
    if args.write:
        pack(HERE/'v1.maltsave',[b'first\n'])
        pack(HERE/'v1.maltbackup',[b'first\n', b'second\n'])
    if args.bench:
        measure()
