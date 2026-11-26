"""多目录最终验证（稳定版）：起服务 → 扫描 → 只探 healthz 等待 → 结束时一次性读库。

上一版每次轮询都 sqlite backup 一次，把测量脚本自己搞挂了（表现为「连接被拒」，
而服务端其实一直活着）。这里只在结束时读一次库。
"""
import io
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.request

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
ROOT = r"D:\workspace\music-tagger\target"
WAIT = int(os.environ.get("MW_WAIT", "150"))

DIRS = [
    ("wma（周杰伦 29 张）", r"02.周杰伦 29张 wma 320kbps (转存即听)"),
    ("ape+mp3+flac（凤凰传奇）", r"凤凰传奇"),
    ("mp3+flac（TFBOYS）", r"TFBOYS"),
    ("flac（Z - 周杰伦）", r"Z - 周杰伦（Jay Chou）"),
]


def api(port, path, body=None, method="GET"):
    url = f"http://127.0.0.1:{port}{path}"
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", f"http://127.0.0.1:{port}")
    with urllib.request.urlopen(req, timeout=20) as r:
        raw = r.read().decode()
    return json.loads(raw) if raw.strip().startswith(("{", "[")) else raw


def read_stats(db):
    tmp = os.path.join(ROOT, "_fin.db")
    src = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=60)
    dst = sqlite3.connect(tmp)
    src.backup(dst)
    src.close()
    c = dst
    q = lambda s: c.execute(s).fetchone()[0]
    from collections import Counter
    exts = Counter()
    for (rel,) in c.execute("select rel_path from track"):
        exts[os.path.splitext(rel)[1].lower()] += 1
    reasons = Counter()
    for (extras,) in c.execute(
            "select coalesce(extras_json,'{}') from tag "
            "where coalesce(extras_json,'') like '%UnreadableFormat%'"):
        try:
            reasons[json.loads(extras).get("UnreadableFormat", "?")[:50]] += 1
        except Exception:
            reasons["?"] += 1
    out = {
        "tracks": q("select count(*) from track"),
        "with_duration": q("select count(*) from track where coalesce(duration_sec,0)>0"),
        "unreadable": q("select count(*) from tag where coalesce(extras_json,'') like '%UnreadableFormat%'"),
        "with_title": q("select count(*) from tag where coalesce(title,'')<>''"),
        "with_artist": q("select count(*) from tag where coalesce(artist,'')<>''"),
        "with_album": q("select count(*) from tag where coalesce(album,'')<>''"),
        "formats": dict(exts),
        "unreadable_reasons": dict(reasons),
    }
    dst.close()
    os.remove(tmp)
    return out


def main():
    results = {}
    for i, (label, subdir) in enumerate(DIRS):
        port = 8680 + i
        data = os.path.join(ROOT, f"fin-{port}")
        shutil.rmtree(data, ignore_errors=True)
        os.makedirs(data, exist_ok=True)
        log = open(os.path.join(data, "server.log"), "w", encoding="utf-8")
        proc = subprocess.Popen(
            [BIN, "--bind", f"127.0.0.1:{port}", "--data", data,
             "--music", os.path.join(NAS, subdir), "--read-only",
             "--dist", os.path.join(ROOT, "..", "web", "dist")],
            stdout=log, stderr=subprocess.STDOUT,
            env=dict(os.environ, RUST_LOG="warn"))
        print(f"\n=== {label} ===", flush=True)
        try:
            for _ in range(40):
                time.sleep(1)
                try:
                    api(port, "/healthz")
                    break
                except Exception:
                    continue
            lib = api(port, "/api/libraries", {"name": label, "base_dir": os.path.join(NAS, subdir)}, "POST")
            api(port, "/api/scan", {"library_id": lib["id"]}, "POST")
            t0 = time.time()
            dead = False
            while time.time() - t0 < WAIT:
                time.sleep(10)
                try:
                    api(port, "/healthz")
                except Exception as e:
                    print(f"    {int(time.time()-t0)}s 探测失败: {e}", flush=True)
                    dead = True
                    break
            print(f"    等待 {WAIT}s 结束（进程存活={not dead}）", flush=True)
            results[label] = read_stats(os.path.join(data, "music-shelf.db"))
        except Exception as e:
            results[label] = {"error": str(e)}
        finally:
            proc.terminate()
            log.close()
            time.sleep(1)
        r = results[label]
        print("    " + json.dumps(r, ensure_ascii=False), flush=True)

    with open(os.path.join(ROOT, "nas-multidir-final.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, ensure_ascii=False, indent=2)
    print("\n已写 target/nas-multidir-final.json", flush=True)


if __name__ == "__main__":
    main()
