"""快速准确率验证（不等全库指纹跑完）。

思路：
1. **真值代理**：这个库的路径是 <歌手>/<专辑>/<歌名>.mp3，目录名是人手工整理的，
   可以当 artist/album 的真值代理（比任何自动源都可靠）。
2. **抽样**：按专辑分层抽 N 首（默认 300，规格里的黄金集规模）。
3. **只给这 N 首算指纹**：把其余曲目 fp_status 置为 skip，指纹 worker 就只处理这 N 首
   （300 首 × 16MB ÷ 50MB/s ≈ 100 秒拷贝 + fpcalc 约 2 分钟）。
4. **走真实匹配流水线**：指纹到位后，匹配 worker（4 分片）走 AcoustID 快速路径。
5. **对比**：拿建议值和目录真值比，算字段级一致率。

只读约束：NAS 只读；只往本地索引副本写。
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
DATA = r"D:\workspace\music-tagger\target\nas-acc-" + str(int(time.time()))
BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
PORT = 8656
BASE = f"http://127.0.0.1:{PORT}"
N = int(os.environ.get("ACC_N", "300"))
OUT = r"D:\workspace\music-tagger\target\nas-accuracy-fast.json"


def api(path, body=None, method="GET", cookie="", timeout=300):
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


def main():
    shutil.copytree(SRC, DATA)
    db = os.path.join(DATA, "music-shelf.db")

    # ── 1) 造抽样与真值 ──
    src = sqlite3.connect(db, timeout=60)
    c = sqlite3.connect("/tmp/prep.db")
    src.backup(c)
    src.close()
    rows = list(c.execute(
        "select id, rel_path from track order by id"))
    truth = {}
    albums = {}
    for tid, rel in rows:
        parts = rel.replace("\\", "/").split("/")
        if len(parts) < 3:
            continue          # 结构不符（根目录下的文件），不当真值样本
        artist, album = parts[0], parts[1]
        albums.setdefault((artist, album), []).append(tid)
    # 按专辑分层：每张专辑取 1 首，凑够 N 首
    sample = []
    for (a, al), ids in albums.items():
        sample.append((ids[0], a, al))
        if len(sample) >= N:
            break
    ids = [s[0] for s in sample]
    # 其余曲目跳过指纹；这 N 首清掉旧建议、重置状态
    ph = ",".join(str(i) for i in ids)
    c.execute(f"update track set fp_status='skip' where id not in ({ph})")
    c.execute(f"update track set fp_status='pending' where id in ({ph})")
    c.execute(f"delete from scrape_proposal where track_id in ({ph})")
    c.commit()
    c.close()
    shutil.copy("/tmp/prep.db", db)
    os.remove("/tmp/prep.db")
    print(f"抽样 {len(sample)} 首（来自 {len(sample)} 张专辑），其余 {len(rows)-len(sample)} 首跳过指纹", flush=True)

    # ── 2) 起服务 ──
    env = dict(os.environ, MT_PASSWORD="music", RUST_LOG="info")
    log = open(os.path.join(DATA, "server.out"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", NAS,
         "--read-only", "--dist", "web/dist"],
        stdout=log, stderr=subprocess.STDOUT, env=env,
    )
    time.sleep(15)
    cookie = login()

    # ── 3) 等指纹与建议 ──
    t0 = time.time()
    deadline = t0 + 3600
    last_fp = last_prop = -1
    while time.time() < deadline:
        time.sleep(20)
        src = sqlite3.connect(db, timeout=60)
        dst = sqlite3.connect("/tmp/w.db")
        src.backup(dst)
        src.close()
        q = lambda s: dst.execute(s).fetchone()[0]
        fp = q(f"select count(*) from fingerprint where track_id in ({ph}) and coalesce(fp,'')<>''")
        prop = q(f"select count(*) from scrape_proposal where track_id in ({ph})")
        dst.close()
        os.remove("/tmp/w.db")
        el = int(time.time() - t0)
        if fp != last_fp or prop != last_prop:
            print(f"  {el:4d}s  指纹 {fp}/{len(ids)}  建议 {prop}/{len(ids)}", flush=True)
            last_fp, last_prop = fp, prop
        if fp >= len(ids) and prop >= len(ids) * 0.9:
            break
        if el > 1500:
            print("  时间到，停止等待", flush=True)
            break

    # ── 4) 取建议与真值对比 ──
    src = sqlite3.connect(db, timeout=60)
    dst = sqlite3.connect("/tmp/r.db")
    src.backup(dst)
    src.close()
    truth_map = {tid: (a, al) for tid, a, al in sample}
    proposals = {}
    for tid, score, payload in dst.execute(
            f"select track_id, score, payload from scrape_proposal where track_id in ({ph})"):
        try:
            props = json.loads(payload or "{}").get("proposals") or []
        except Exception:
            props = []
        proposals[tid] = (score, props)
    dst.close()
    os.remove("/tmp/r.db")

    out = {"sampled": len(sample), "albums": len(sample),
           "fingerprinted": last_fp, "with_proposals": len(proposals),
           "elapsed_s": int(time.time() - t0),
           "pairs": []}
    for tid, (a, al) in truth_map.items():
        score, props = proposals.get(tid, (None, []))
        out["pairs"].append({
            "track_id": tid,
            "truth_artist": a, "truth_album": al,
            "score": score,
            "props": props,
        })
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=2)
    print(f"报告已写: {OUT}（样本 {len(sample)}，有建议 {len(proposals)}）", flush=True)
    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
