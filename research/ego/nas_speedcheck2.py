"""提速效果对照实测（NAS 真实库，7 万首）。

对照前（2026-11-26 改前，NAS 实测）：
- 补标签 8.35 首/秒（8 线程）
- 指纹 ≈0.7-1.4 首/秒（积压大时被降到 2 线程；4 线程时 calc_ms 1-5s）
- 匹配 0.027 首/秒（4 分片，但取活 SQL 只挑「有 chromaprint 指纹」的曲目）
- 抽样 200 首匹配：成功 1 首，覆盖率 0.5%（97 首卡在「还没有指纹」）

改动后（本次）：
- fp.threads 4→8（实测 NAS 大文件读 8 线程饱和：49.3MB/s）
- tags.threads 8→16（1MB 小读，32 线程仍在涨）
- auto 模式不再让 fp/tags 轮流（NAS 在高并发下未饱和）
- 匹配 worker 取活改成 LEFT JOIN：无指纹的曲目也排队（有指纹的优先）

为了让「补标签」有活干，先把副本里一部分 tag 行删掉（模拟新扫描的库）。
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
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
SRC = r"D:\workspace\music-tagger\target\nas-validate"
DATA = r"D:\workspace\music-tagger\target\nas-speed-" + str(int(time.time()))
BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
PORT = 8654
BASE = f"http://127.0.0.1:{PORT}"
MINUTES = int(os.environ.get("SP_MINUTES", "10"))
WIPE_TAGS = int(os.environ.get("SP_WIPE_TAGS", "5000"))


def api(path, body=None, method="GET", cookie="", timeout=120):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(BASE + path, data=data, method=method)
    for k, v in [("Content-Type", "application/json"), ("Origin", BASE)]:
        r.add_header(k, v)
    if cookie:
        r.add_header("Cookie", cookie)
    with urllib.request.urlopen(r, timeout=timeout) as x:
        raw = x.read().decode()
    return json.loads(raw) if raw.strip().startswith(("{", "[")) else raw


def login():
    raw = urllib.request.urlopen(
        urllib.request.Request(
            BASE + "/api/login",
            data=json.dumps({"password": "music"}).encode(),
            method="POST",
            headers={"Content-Type": "application/json", "Origin": BASE},
        ),
        timeout=30,
    )
    return (raw.headers.get("Set-Cookie") or "").split(";")[0]


def snapshot(db):
    # 不能直接 copy 文件：WAL 模式下会把库拷坏（实测 "disk image is malformed"）。
    # 用 sqlite 的在线备份 API，它会把 WAL 一并落进目标库。
    src = sqlite3.connect(db, timeout=60)
    dst = sqlite3.connect("/tmp/sp2.db")
    src.backup(dst)
    src.close()
    c = dst
    q = lambda s: c.execute(s).fetchone()[0]
    out = {
        "tags": q("select count(*) from tag"),
        "tag_with_title": q("select count(*) from tag where coalesce(title,'')<>''"),
        "fp_done": q("select count(*) from fingerprint where coalesce(fp,'')<>''"),
        "prop_total": q("select count(*) from scrape_proposal"),
        "prop_pending": q("select count(*) from scrape_proposal where status='pending'"),
        "prop_noop": q("select count(*) from scrape_proposal where status='noop'"),
        "prop_failed": q("select count(*) from scrape_proposal where status='failed'"),
    }
    c.close()
    dst.close()
    os.remove("/tmp/sp2.db")
    return out


def main():
    shutil.rmtree(DATA, ignore_errors=True)
    shutil.copytree(SRC, DATA)
    db = os.path.join(DATA, "music-shelf.db")
    # 造活：删掉一部分 tag 行，让补标签 worker 有活干
    if WIPE_TAGS:
        src = sqlite3.connect(db, timeout=60)
        c = sqlite3.connect("/tmp/wipe.db")
        src.backup(c)
        src.close()
        ids = [r[0] for r in c.execute(
            "select t.id from track t left join tag g on g.track_id=t.id "
            "where g.track_id is null or coalesce(g.extras_json,'') like '%InferredFrom%' limit ?",
            (WIPE_TAGS,))]
        c.execute("delete from tag where track_id in (%s)" % ",".join(str(i) for i in ids))
        c.execute("delete from tag_version where track_id in (%s)" % ",".join(str(i) for i in ids))
        c.commit()
        c.close()
        shutil.copy("/tmp/wipe.db", db)
        os.remove("/tmp/wipe.db")
        print("（造活用的 DB 拷贝已写回）", flush=True)
        print(f"已清掉 {len(ids)} 个 tag 行，让补标签有活干", flush=True)

    env = dict(os.environ, MT_PASSWORD="music", RUST_LOG="info")
    log = open(os.path.join(DATA, "server.out"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", NAS,
         "--read-only", "--dist", "web/dist"],
        stdout=log, stderr=subprocess.STDOUT, env=env,
    )
    time.sleep(15)
    cookie = login()
    before = snapshot(db)
    print(f"起始: {before}", flush=True)

    t0 = time.time()
    while time.time() - t0 < MINUTES * 60:
        time.sleep(45)
        try:
            cur = snapshot(db)
        except Exception as e:
            print("  计数失败:", e, flush=True)
            continue
        el = int(time.time() - t0)
        d_tags = cur["tag_with_title"] - before["tag_with_title"]
        d_fp = cur["fp_done"] - before["fp_done"]
        d_prop = cur["prop_total"] - before["prop_total"]
        print(f"  {el:4d}s  补标签 +{d_tags:5d} ({d_tags/max(el,1):5.2f}/s)  "
              f"指纹 +{d_fp:5d} ({d_fp/max(el,1):5.2f}/s)  "
              f"建议 +{d_prop:5d} ({d_prop/max(el,1):5.2f}/s)", flush=True)

    after = snapshot(db)
    el = int(time.time() - t0)
    print()
    print(f"=== {el}s 汇总（改前 → 改后）===")
    for key, label, base in (
        ("tag_with_title", "补标签", 8.35),
        ("fp_done", "指  纹", 0.7),
        ("prop_total", "匹配产出建议", 0.027),
    ):
        d = after[key] - before[key]
        r = d / el
        print(f"  {label}: +{d} → {r:.2f}/s（改前 {base}）  ×{r/max(base,0.001):.1f}  "
              f"→ 7 万首预计 {70735/max(r,0.001)/3600:.1f} 小时")
    print(f"  建议状态: pending={after['prop_pending']} noop={after['prop_noop']} "
          f"failed={after['prop_failed']}")
    with open(r"D:\workspace\music-tagger\target\nas-speed2.json", "w", encoding="utf-8") as f:
        json.dump({"before": before, "after": after, "elapsed_s": el}, f, ensure_ascii=False, indent=2)
    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
