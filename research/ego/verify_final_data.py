"""用修好的服务端验证两件事：
1) 显示数据正确：列表字段（标题/艺术家/专辑/时长）与库里一致、不再有莫名其妙的 0:00
2) 刮削结果正确：建议有来源与置信度，且高风险建议进复核队列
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

BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
ROOT = r"D:\workspace\music-tagger\target"
DATA = os.path.join(ROOT, "verify-final")
MUSIC = (r"\\192.168.3.10\usbshare1\backup-20261121\music"
         r"\02.周杰伦 29张 wma 320kbps (转存即听)")
PORT = 8695
BASE = f"http://127.0.0.1:{PORT}"


def api(path, body=None, method="GET"):
    url = BASE + path
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", BASE)
    with urllib.request.urlopen(req, timeout=60) as r:
        raw = r.read().decode()
    return json.loads(raw) if raw.strip().startswith(("{", "[")) else raw


def db_stats(db):
    tmp = os.path.join(ROOT, "_vf.db")
    src = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=60)
    dst = sqlite3.connect(tmp)
    src.backup(dst)
    src.close()
    c = dst
    q = lambda s: c.execute(s).fetchone()[0]
    out = {
        "曲目": q("select count(*) from track"),
        "有时长": q("select count(*) from track where coalesce(duration_sec,0)>0"),
        "不可读": q("select count(*) from tag where coalesce(extras_json,'') like '%UnreadableFormat%'"),
        "有标题": q("select count(*) from tag where coalesce(title,'')<>''"),
        "有艺术家": q("select count(*) from tag where coalesce(artist,'')<>''"),
        "有专辑": q("select count(*) from tag where coalesce(album,'')<>''"),
        "建议": dict(c.execute("select status, count(*) from scrape_proposal group by status").fetchall()),
        "指纹": q("select count(*) from fingerprint"),
    }
    samples = c.execute(
        "select t.rel_path, coalesce(g.title,''), coalesce(g.artist,''), "
        "coalesce(g.album,''), coalesce(t.duration_sec,0) "
        "from track t left join tag g on g.track_id=t.id "
        "where coalesce(t.duration_sec,0)>0 limit 5").fetchall()
    dst.close()
    os.remove(tmp)
    return out, samples


def main():
    shutil.rmtree(DATA, ignore_errors=True)
    os.makedirs(DATA, exist_ok=True)
    log = open(os.path.join(DATA, "server.log"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", MUSIC,
         "--read-only", "--dist", os.path.join(ROOT, "..", "web", "dist")],
        stdout=log, stderr=subprocess.STDOUT, env=dict(os.environ, RUST_LOG="warn"))
    print("服务已启动，等它就绪…", flush=True)
    for _ in range(40):
        time.sleep(1)
        try:
            api("/healthz")
            break
        except Exception:
            continue

    lib = api("/api/libraries", {"name": "最终验证", "base_dir": MUSIC}, "POST")
    api("/api/scan", {"library_id": lib["id"]}, "POST")
    print("扫描已触发；等后台补标签与刮削推进 150 秒…", flush=True)
    db = os.path.join(DATA, "music-shelf.db")
    for i in range(15):
        time.sleep(10)
        try:
            st, _ = db_stats(db)
        except Exception as e:
            print(f"  {10*(i+1)}s 读库失败: {e}", flush=True)
            continue
        print(f"  {10*(i+1):3d}s 曲目={st['曲目']} 有标题={st['有标题']} "
              f"有时长={st['有时长']} 不可读={st['不可读']} 建议={st['建议']}", flush=True)

    st, samples = db_stats(db)
    print("\n=== 显示数据（库里）===")
    print(json.dumps(st, ensure_ascii=False))
    print("\n=== 样例 5 首（标题/艺术家/专辑/时长）===")
    for r in samples:
        print(f"  时长 {r[4]:>4}s | {r[1][:22]:24s} | {r[2][:10]:12s} | {r[3][:14]:16s} | {r[0][:44]}")

    print("\n=== 接口侧（界面拿到的）===")
    tracks = api(f"/api/tracks?library_id={lib['id']}&limit=3")
    for it in tracks.get("items", []):
        print(f"  id={it['id']} title={it.get('title')!r} artist={it.get('artist')!r} "
              f"album={it.get('album')!r} duration={it.get('duration_sec')}")
    counts = api(f"/api/libraries/{lib['id']}/counts")
    print("  counts:", json.dumps(counts, ensure_ascii=False))
    proposals = api("/api/scrape/proposals?limit=5")
    items = proposals.get("items", []) if isinstance(proposals, dict) else []
    print(f"  候选建议 {len(items)} 条：")
    for p in items[:5]:
        fields = [(x.get("field"), x.get("to"), x.get("source"), x.get("confidence")) for x in
                  (p.get("payload", {}).get("proposals") if isinstance(p.get("payload"), dict) else [])][:3]
        print(f"    track={p.get('track_id')} status={p.get('status')} score={p.get('score')} 字段={fields}")

    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
