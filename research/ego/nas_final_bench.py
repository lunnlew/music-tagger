"""最终对照实测（NAS 7 万首真实库）。

指标口径修正（v3 的教训）：
- 补标签不能看「有标题数」——NAS 大量文件**本来就没标签**，读完标记成
  UnreadableFormat，标题数不动但活干了。要看**处理过的曲目数**
  （tag 行数 + 不可读标记数）。
- 指纹看 fingerprint 表里 fp 非空的行数。
- 匹配看 scrape_proposal 行数（这次无指纹的曲目也排队了 → 覆盖率修复）。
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
DATA = r"D:\workspace\music-tagger\target\nas-final-" + str(int(time.time()))
BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
PORT = 8655
BASE = f"http://127.0.0.1:{PORT}"
MINUTES = int(os.environ.get("SP_MINUTES", "12"))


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
    src = sqlite3.connect(db, timeout=60)
    dst = sqlite3.connect("/tmp/fin.db")
    src.backup(dst)
    src.close()
    c = dst
    q = lambda s: c.execute(s).fetchone()[0]
    out = {
        # 补标签处理过的曲目：有 tag 行（含无标签标记）或已被标记不可读
        "tags_processed": q("select count(*) from tag"),
        "unreadable": q("select count(*) from tag where coalesce(extras_json,'') like '%UnreadableFormat%'"),
        "fp_done": q("select count(*) from fingerprint where coalesce(fp,'')<>''"),
        "prop_total": q("select count(*) from scrape_proposal"),
        "prop_pending": q("select count(*) from scrape_proposal where status='pending'"),
        "prop_failed": q("select count(*) from scrape_proposal where status='failed'"),
        "prop_noop": q("select count(*) from scrape_proposal where status='noop'"),
    }
    c.close()
    dst.close()
    os.remove("/tmp/fin.db")
    return out


def main():
    shutil.copytree(SRC, DATA)
    db = os.path.join(DATA, "music-shelf.db")
    # 造活：清掉一部分 tag 行，让补标签 worker 有活干（NAS 里有大量无标签文件，
    # 不造活它读到的都是「本来就没标签」的曲目，指标看不出来）
    src = sqlite3.connect(db, timeout=60)
    c = sqlite3.connect("/tmp/wipe.db")
    src.backup(c)
    src.close()
    ids = [r[0] for r in c.execute(
        "select t.id from track t left join tag g on g.track_id=t.id "
        "where g.track_id is null or coalesce(g.extras_json,'') like '%InferredFrom%' limit 3000")]
    if ids:
        c.execute("delete from tag where track_id in (%s)" % ",".join(str(i) for i in ids))
        c.execute("delete from tag_version where track_id in (%s)" % ",".join(str(i) for i in ids))
        c.commit()
    c.close()
    shutil.copy("/tmp/wipe.db", db)
    os.remove("/tmp/wipe.db")
    print(f"已清掉 {len(ids)} 个 tag 行（造活）", flush=True)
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
        time.sleep(60)
        try:
            cur = snapshot(db)
        except Exception as e:
            print("  计数失败:", e, flush=True)
            continue
        el = int(time.time() - t0)
        d_t = cur["tags_processed"] - before["tags_processed"]
        d_f = cur["fp_done"] - before["fp_done"]
        d_p = cur["prop_total"] - before["prop_total"]
        print(f"  {el:4d}s  补标签 +{d_t:5d} ({d_t/max(el,1):5.2f}/s)  "
              f"指纹 +{d_f:5d} ({d_f/max(el,1):5.2f}/s)  "
              f"匹配 +{d_p:5d} ({d_p/max(el,1):5.3f}/s)", flush=True)
    after = snapshot(db)
    el = int(time.time() - t0)
    print()
    print(f"=== {el}s 汇总 ===")
    for key, label, base in (("tags_processed", "补标签", 8.35),
                             ("fp_done", "指纹", 0.7),
                             ("prop_total", "匹配产出", 0.027)):
        d = after[key] - before[key]
        r = d / el
        print(f"  {label}: +{d} → {r:.3f}/s（改前 {base}）×{r/max(base,0.001):.1f}")
    print(f"  建议状态: pending={after['prop_pending']} noop={after['prop_noop']} failed={after['prop_failed']}")
    with open(r"D:\workspace\music-tagger\target\nas-final.json", "w", encoding="utf-8") as f:
        json.dump({"before": before, "after": after, "elapsed_s": el,
                   "data_dir": DATA}, f, ensure_ascii=False, indent=2)
    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
