"""NAS 真实库验证 v2 —— 用评审修复后的新代码量「准确率 / 完整度 / 刮削速度」。

约束（AGENTS.md）：
- NAS **只读**：服务端 --read-only，标签不写回；索引写本地可写目录 target/nas-validate
- 全程只读 NAS：只调只读接口，匹配只产出建议（/api/scrape/batch 不写库）

产出：target/nas-validate-report.json（原始数据）+ docs/verification/ 里的报告
"""

import json
import os
import shutil
import sqlite3
import statistics
import subprocess
import sys
import time
import urllib.request

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
DATA = r"D:\workspace\music-tagger\target\nas-validate"
BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
PORT = 8652
BASE = f"http://127.0.0.1:{PORT}"
OUT = r"D:\workspace\music-tagger\target\nas-validate-report.json"
DB = os.path.join(DATA, "music-shelf.db")

# 准确率样本量：规格要求 300 张专辑的黄金集；这里用**代理样本**量前指标
SAMPLE_TRACKS = int(os.environ.get("NAS_SAMPLE", "200"))


def api(path, body=None, method="GET", cookie="", timeout=900):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(BASE + path, data=data, method=method)
    for k, v in [("Content-Type", "application/json"), ("Origin", BASE)]:
        r.add_header(k, v)
    if cookie:
        r.add_header("Cookie", cookie)
    t = time.time()
    with urllib.request.urlopen(r, timeout=timeout) as x:
        raw = x.read().decode()
    body_out = json.loads(raw) if raw.strip().startswith(("{", "[")) else raw
    return body_out, int((time.time() - t) * 1000)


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


def db():
    return sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=60)


def one(c, sql):
    return c.execute(sql).fetchone()[0]


def wait_job(cookie, kind, deadline_s, quiet=False):
    """等某个 kind 的任务结束，返回 (status, progress, total, elapsed_s)"""
    t0 = time.time()
    last = None
    while time.time() - t0 < deadline_s:
        st, _ = api("/api/jobs?limit=8", cookie=cookie)
        jobs = st.get("items", st) if isinstance(st, dict) else st
        job = next((j for j in jobs if j.get("kind") == kind), None)
        if job:
            cur = (job.get("status"), job.get("progress"), job.get("total"))
            if cur != last and not quiet:
                print(f"  [{kind}] {cur} ({int(time.time()-t0)}s)", flush=True)
                last = cur
            if job.get("status") in ("done", "failed", "cancelled"):
                return cur[0], cur[1], cur[2], int(time.time() - t0)
        time.sleep(5)
    return "timeout", last, None, int(time.time() - t0)


def main():
    report = {"nas": NAS, "data_dir": DATA, "measured_at": time.strftime("%Y-%m-%d %H:%M:%S"),
              "phases": {}}
    shutil.rmtree(DATA, ignore_errors=True)
    os.makedirs(DATA, exist_ok=True)
    env = dict(os.environ, MT_PASSWORD="music", RUST_LOG="info")
    log = open(os.path.join(DATA, "server.out"), "w", encoding="utf-8")
    proc = subprocess.Popen(
        [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", NAS,
         "--read-only", "--dist", "web/dist"],
        stdout=log, stderr=subprocess.STDOUT, env=env,
    )

    # ── A 冷启动 ──
    t0 = time.time()
    cold = None
    while time.time() - t0 < 120:
        try:
            api("/healthz", timeout=5)
            cold = int((time.time() - t0) * 1000)
            break
        except Exception:
            time.sleep(0.5)
    report["phases"]["cold_start_ms"] = cold
    print(f"A 冷启动到 /healthz 可用: {cold} ms（预算 800ms）", flush=True)

    cookie = login()

    # ── B 加库 + 扫描 ──
    libs, ms = api("/api/libraries", cookie=cookie)
    lib_id = libs[0]["id"] if libs else None
    if lib_id is None:
        libs, ms = api("/api/libraries", {"name": "NAS 验证", "base_dir": NAS}, "POST", cookie)
        lib_id = libs["id"]
    print(f"B 库 id={lib_id} 加库 {ms}ms", flush=True)

    t_scan = time.time()
    api("/api/scan", {"library_id": lib_id}, "POST", cookie)
    status, progress, total, elapsed = wait_job(cookie, "scan", 5400)
    report["phases"]["scan"] = {"status": status, "progress": progress, "total": total,
                                "elapsed_s": elapsed}
    rate = (progress / elapsed) if (progress and elapsed) else None
    report["phases"]["scan"]["tracks_per_sec"] = round(rate, 1) if rate else None
    print(f"B 扫描 {status} {progress}/{total} 用时 {elapsed}s → {rate:.1f} 首/秒"
          if rate else f"B 扫描 {status} {progress}/{total} {elapsed}s", flush=True)

    # ── C 完整度快照（扫描后）──
    counts, ms = api(f"/api/libraries/{lib_id}/counts", cookie=cookie)
    report["phases"]["counts_after_scan"] = counts
    report["phases"]["counts_ms"] = ms
    print(f"C counts ({ms}ms): {counts}", flush=True)

    # 目录遍历完整性：磁盘上真实文件数 vs 索引数
    t_walk = time.time()
    n_files = 0
    n_audio = 0
    for root, dirs, files in os.walk(NAS):
        n_files += len(files)
        n_audio += sum(1 for f in files if f.lower().endswith(
            (".mp3", ".flac", ".wav", ".wma", ".ape", ".m4a", ".aiff", ".aif", ".alac", ".ogg", ".wv")))
    walk_s = time.time() - t_walk
    report["phases"]["walk"] = {"files": n_files, "audio_files": n_audio,
                                "elapsed_s": round(walk_s, 1),
                                "files_per_sec": round(n_files / walk_s, 1) if walk_s else None}
    print(f"C 遍历: {n_files} 个文件（{n_audio} 音频）用时 {walk_s:.1f}s "
          f"→ {n_files/walk_s:.0f} 文件/秒", flush=True)

    # ── D 标签补全（后台 worker 读文件标签）──
    print("D 等标签补全…", flush=True)
    time.sleep(20)
    c = db()
    before = one(c, "select count(*) from tag")
    c.close()
    # 补全是后台线程，给它 12 分钟
    deadline = time.time() + 720
    while time.time() < deadline:
        c = db()
        now = one(c, "select count(*) from tag")
        c.close()
        if now == before and now > 0:
            time.sleep(30)
            c = db()
            now2 = one(c, "select count(*) from tag")
            c.close()
            if now2 == now:
                break
        else:
            before = now
        time.sleep(30)
    counts2, ms = api(f"/api/libraries/{lib_id}/counts", cookie=cookie)
    report["phases"]["counts_after_backfill"] = counts2
    print(f"D 标签补全后 counts: {counts2}", flush=True)

    # ── E 指纹状态 ──
    fp, _ = api("/api/fingerprint/state", cookie=cookie)
    report["phases"]["fingerprint"] = fp
    print(f"E 指纹: {fp}", flush=True)

    # ── F 准确率代理样本 ──
    c = db()
    total_tracks = one(c, "select count(*) from track")
    tagged = one(c, "select count(*) from tag where coalesce(title,'')<>''")
    # 分层抽样：按目录（=专辑层）铺开，取有标签的曲目
    rows = list(c.execute("""
        select t.id, t.rel_path, g.title, g.artist, g.album
        from track t join tag g on g.track_id = t.id
        where coalesce(g.title,'')<>'' and coalesce(g.artist,'')<>''
        order by t.id
    """))
    c.close()
    step = max(1, len(rows) // SAMPLE_TRACKS)
    sample = rows[::step][:SAMPLE_TRACKS]
    print(f"F 准确率样本: 库里 {total_tracks} 首 / 有标题 {tagged} 首 / 抽样 {len(sample)} 首",
          flush=True)

    agree = {"title": 0, "artist": 0, "album": 0, "compared": 0}
    scores = []
    reasons = {}
    got = 0
    no_prop = 0
    conflicts = 0          # 建议覆盖了已有非空值（风险最高的类型）
    fills = 0              # 建议只补空
    t_batch = time.time()
    for i in range(0, len(sample), 10):
        chunk = sample[i:i + 10]
        ids = [r[0] for r in chunk]
        try:
            res, ms = api("/api/scrape/batch", {"track_ids": ids}, "POST", cookie)
        except Exception as e:
            print("  批次失败:", e, flush=True)
            continue
        for item in res.get("items", []):
            tid = item.get("track_id")
            row = next((r for r in chunk if r[0] == tid), None)
            if not item.get("ok"):
                rsn = (item.get("reason") or "未知")[:40]
                reasons[rsn] = reasons.get(rsn, 0) + 1
                continue
            got += 1
            if item.get("score") is not None:
                scores.append(item["score"])
            props = item.get("proposals") or []
            if not props:
                no_prop += 1
            if row:
                f_title, f_artist, f_album = row[2], row[3], row[4]
                got_fields = {p["field"]: p.get("to") for p in props}
                agree["compared"] += 1
                for fld, fval in (("title", f_title), ("artist", f_artist), ("album", f_album)):
                    if fld in got_fields and fval:
                        if str(got_fields[fld]).strip().lower() == str(fval).strip().lower():
                            agree[fld] += 1
                # 建议里有多少是「覆盖已有非空值」（风险高）
                for p in props:
                    old = (p.get("from") or "").strip()
                    if old:
                        conflicts += 1
                    else:
                        fills += 1
        done = i + len(chunk)
        print(f"  匹配进度 {done}/{len(sample)} ({int(time.time()-t_batch)}s)", flush=True)
        if time.time() - t_batch > 2400:
            print("  匹配超时，停在当前进度", flush=True)
            break

    report["phases"]["accuracy_sample"] = {
        "sampled": len(sample),
        "library_total": total_tracks,
        "matched": got,
        "coverage_pct": round(got * 100.0 / len(sample), 1) if sample else 0,
        "no_proposals": no_prop,
        "score_p50": round(statistics.median(scores), 3) if scores else None,
        "score_min": round(min(scores), 3) if scores else None,
        "score_max": round(max(scores), 3) if scores else None,
        "score_ge_085_pct": round(sum(1 for s in scores if s >= 0.85) * 100.0 / len(scores), 1) if scores else None,
        "score_ge_090_pct": round(sum(1 for s in scores if s >= 0.90) * 100.0 / len(scores), 1) if scores else None,
        "overwrite_existing": conflicts,
        "fill_empty": fills,
        "agreement_with_file_tags": agree,
        "failure_reasons": reasons,
        "elapsed_s": int(time.time() - t_batch),
    }
    print(f"F 准确率代理指标: {json.dumps(report['phases']['accuracy_sample'], ensure_ascii=False)}",
          flush=True)

    # ── G 收尾：写报告 + 核查 NAS 未被写 ──
    try:
        report["phases"]["nas_root_mtime"] = os.path.getmtime(NAS)
    except Exception as e:
        report["phases"]["nas_root_mtime"] = str(e)
    report["phases"]["db_bytes"] = os.path.getsize(DB) if os.path.exists(DB) else 0
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(report, f, ensure_ascii=False, indent=2)
    print(f"G 报告已写: {OUT}", flush=True)
    proc.terminate()
    log.close()


if __name__ == "__main__":
    main()
