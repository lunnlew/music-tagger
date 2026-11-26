"""多目录验证：用修好的工作区 mt-server 对 NAS 上不同格式的目录做「扫描 + 后台补标签」，
然后统计时长/标签/不可读标记。

目的：
1. 回归 wma 那批（修复前：时长 32/434、不可读 434）
2. 覆盖 mp3 / flac / ape（换目录，避免只用单一格式下结论）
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

DIRS = [
    ("wma 回归", r"02.周杰伦 29张 wma 320kbps (转存即听)"),
    ("flac+mp3+ape", r"凤凰传奇"),
    ("mp3+flac", r"TFBOYS"),
]
WAIT_S = int(os.environ.get("MW_WAIT", "180"))


def api(port, path, body=None, method="GET"):
    url = f"http://127.0.0.1:{port}{path}"
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", f"http://127.0.0.1:{port}")
    with urllib.request.urlopen(req, timeout=300) as r:
        raw = r.read().decode()
    return json.loads(raw) if raw.strip().startswith(("{", "[")) else raw


def stats(db):
    tmp = os.path.join(ROOT, "_mw.db")
    src = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=60)
    dst = sqlite3.connect(tmp)
    src.backup(dst)
    src.close()
    c = dst
    out = {
        "tracks": c.execute("select count(*) from track").fetchone()[0],
        "with_duration": c.execute(
            "select count(*) from track where coalesce(duration_sec,0)>0").fetchone()[0],
        "unreadable": c.execute(
            "select count(*) from tag where coalesce(extras_json,'') like '%UnreadableFormat%'").fetchone()[0],
        "with_title": c.execute(
            "select count(*) from tag where coalesce(title,'')<>''").fetchone()[0],
        "with_artist": c.execute(
            "select count(*) from tag where coalesce(artist,'')<>''").fetchone()[0],
        "with_album": c.execute(
            "select count(*) from tag where coalesce(album,'')<>''").fetchone()[0],
        "formats": c.execute(
            "select lower(substr(rel_path, length(rel_path)-3)) f, count(*) "
            "from track group by f").fetchall(),
    }
    dst.close()
    os.remove(tmp)
    return out


def run_one(label, subdir, port):
    data = os.path.join(ROOT, f"mw-{port}")
    shutil.rmtree(data, ignore_errors=True)
    os.makedirs(data, exist_ok=True)
    env = dict(os.environ, MT_PASSWORD="", RUST_LOG="warn")
    log = open(os.path.join(data, "server.log"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{port}", "--data", data,
         "--music", os.path.join(NAS, subdir), "--read-only", "--dist",
         os.path.join(ROOT, "..", "web", "dist")],
        stdout=log, stderr=subprocess.STDOUT, env=env,
    )
    try:
        for _ in range(60):
            time.sleep(1)
            try:
                api(port, "/healthz")
                break
            except Exception:
                continue
        lib = api(port, "/api/libraries", {
            "name": f"验证-{label}", "base_dir": os.path.join(NAS, subdir)}, "POST")
        lib_id = lib["id"]
        job = api(port, "/api/scan", {"library_id": lib_id}, "POST")
        job_id = job.get("job_id")
        t0 = time.time()
        last = None
        while time.time() - t0 < WAIT_S:
            time.sleep(10)
            j = api(port, f"/api/jobs/{job_id}")
            st = stats(os.path.join(data, "music-shelf.db"))
            if last != st:
                print(f"    {int(time.time()-t0):3d}s job={j.get('status')} "
                      f"曲目={st['tracks']} 有时长={st['with_duration']} "
                      f"不可读={st['unreadable']}", flush=True)
                last = st
            # 扫描任务完成 ≠ 补标签完成（补标签在后台 worker 里继续跑），
            # 所以这里要一直等到窗口结束，取最终数字。
        return stats(os.path.join(data, "music-shelf.db"))
    finally:
        proc.terminate()
        log.close()
        time.sleep(1)


def main():
    results = {}
    for i, (label, subdir) in enumerate(DIRS):
        port = 8660 + i
        print(f"\n=== {label}  ({subdir}) ===", flush=True)
        try:
            results[label] = run_one(label, subdir, port)
        except Exception as e:
            print("   失败:", e, flush=True)
            results[label] = {"error": str(e)}
        print("   结果:", json.dumps(results[label], ensure_ascii=False), flush=True)
    with open(os.path.join(ROOT, "nas-multidir.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, ensure_ascii=False, indent=2)
    print("\n已写 target/nas-multidir.json", flush=True)


if __name__ == "__main__":
    main()
