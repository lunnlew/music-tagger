"""快速准确率验证（零 NAS 依赖，几分钟出结果）。

关键改动：验证准确率**不需要读音频文件**：
- 真值代理来自 `track.rel_path` 的目录结构（<歌手>/<专辑>/<歌名>.mp3），
  目录名是人手工整理的 → 存在本地索引里，不需要碰 NAS；
- 匹配只需要数据库里的现有标签 + 网络数据源（QQ/网易云/MB）→ 不需要读文件；
- 指纹这一步在本地索引里已经算好 32 首，够验证「文本源路径」了。

做法：
1. 复制本地索引（target/nas-validate，7 万首）到临时库；
2. 按专辑分层抽 N 首（默认 300）；
3. 其余 7 万首全部标记为「已处理」，让匹配 worker 只处理这 N 首；
4. 等建议产出 → 与目录真值对比（简繁归一）。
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

SRC = r"<LOCAL_WORK>\music-tagger\target\nas-validate"
DATA = r"<LOCAL_WORK>\music-tagger\target\nas-acc2-" + str(int(time.time()))
BIN = r"<LOCAL_WORK>\music-tagger\target\release\mt-server.exe"
PORT = 8657
BASE = f"http://127.0.0.1:{PORT}"
N = int(os.environ.get("ACC_N", "300"))
WAIT_S = int(os.environ.get("ACC_WAIT", "900"))
# 本地空目录当 music root：验证阶段不读文件，也就不碰 NAS
FAKE_MUSIC = r"<LOCAL_WORK>\music-tagger\target\fake-music"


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
    os.makedirs(FAKE_MUSIC, exist_ok=True)

    # ── 1) 抽样 + 其余标记为已处理 ──
    src = sqlite3.connect(db, timeout=60)
    c = sqlite3.connect("/tmp/prep2.db")
    src.backup(c)
    src.close()
    rows = list(c.execute("select id, rel_path from track order by id"))
    albums = {}
    for tid, rel in rows:
        parts = rel.replace("\\", "/").split("/")
        if len(parts) < 3:
            continue
        albums.setdefault((parts[0], parts[1]), []).append(tid)
    sample = []
    for (a, al), ids in albums.items():
        sample.append((ids[0], a, al))
        if len(sample) >= N:
            break
    ids = [s[0] for s in sample]
    ph = ",".join(str(i) for i in ids)
    # 其余曲目：写一条 noop 提案，表示「已处理过」，worker 就不会再挑它们
    c.execute(
        f"insert or replace into scrape_proposal (track_id, status, score, payload, updated_at) "
        f"select id, 'noop', null, '{{}}', unixepoch() from track where id not in ({ph})")
    # 样本：清掉旧提案，等 worker 重新处理
    c.execute(f"delete from scrape_proposal where track_id in ({ph})")
    # 指纹全部跳过（验证的是文本源路径，不需要重算指纹）
    c.execute("update track set fp_status='skip'")
    c.commit()
    c.close()
    shutil.copy("/tmp/prep2.db", db)
    os.remove("/tmp/prep2.db")
    print(f"抽样 {len(sample)} 首（{len(sample)} 张专辑）；其余 {len(rows)-len(sample)} 首标记为已处理", flush=True)

    # ── 2) 起服务（不碰 NAS）──
    env = dict(os.environ, MT_PASSWORD="music", RUST_LOG="info")
    log = open(os.path.join(DATA, "server.out"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", FAKE_MUSIC,
         "--read-only", "--dist", "web/dist"],
        stdout=log, stderr=subprocess.STDOUT, env=env,
    )
    time.sleep(12)
    cookie = login()

    # ── 3) 等建议 ──
    t0 = time.time()
    last = -1
    while time.time() - t0 < WAIT_S:
        time.sleep(20)
        src = sqlite3.connect(db, timeout=60)
        dst = sqlite3.connect("/tmp/w2.db")
        src.backup(dst)
        src.close()
        n = dst.execute(f"select count(*) from scrape_proposal where track_id in ({ph})").fetchone()[0]
        dst.close()
        os.remove("/tmp/w2.db")
        el = int(time.time() - t0)
        if n != last:
            print(f"  {el:4d}s  建议 {n}/{len(ids)}  ({n/max(el,1):.2f}/s)", flush=True)
            last = n
        if n >= len(ids):
            break

    # ── 4) 取建议 ──
    src = sqlite3.connect(db, timeout=60)
    dst = sqlite3.connect("/tmp/r2.db")
    src.backup(dst)
    src.close()
    out = {"sampled": len(sample), "elapsed_s": int(time.time() - t0), "pairs": []}
    for tid, score, payload in dst.execute(
            f"select track_id, score, payload from scrape_proposal where track_id in ({ph})"):
        try:
            props = json.loads(payload or "{}").get("proposals") or []
        except Exception:
            props = []
        a, al = {s[0]: (s[1], s[2]) for s in sample}[tid]
        out["pairs"].append({"track_id": tid, "truth_artist": a, "truth_album": al,
                             "score": score, "props": props})
    dst.close()
    os.remove("/tmp/r2.db")
    with open(r"<LOCAL_WORK>\music-tagger\target\nas-accuracy-fast.json", "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=2)
    print(f"报告已写：有建议 {len(out['pairs'])}/{len(sample)}", flush=True)
    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
