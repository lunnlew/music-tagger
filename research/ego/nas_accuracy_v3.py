"""NAS 准确率/完整度复测（v3）：修正 v2 的三个问题。

v2 的三个问题：
1. 打印中文时 GBK 崩了，报告没落盘 → 本脚本先写 JSON 再打印，stdout 强制 UTF-8
2. 匹配建议用只读批量接口，**不落库**，所以库里只有 32 条 → 本脚本在内存里统计
3. 「与文件既有标签一致率」把简繁差异算成不一致（0%）→ 按应用自己的 script_only
   标记剔除简繁差异后再比（这正是 docs/09-accuracy.md「正确要允许集合」的要求）

只读约束：NAS 只读，索引读本地；匹配只调只读接口。
"""

import io
import json
import os
import sqlite3
import statistics
import sys
import time
import urllib.request

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
DATA = r"D:\workspace\music-tagger\target\nas-validate"
DB = os.path.join(DATA, "music-shelf.db")
PORT = 8652
BASE = f"http://127.0.0.1:{PORT}"
OUT = r"D:\workspace\music-tagger\target\nas-accuracy-v3.json"
SAMPLE = int(os.environ.get("NAS_SAMPLE", "200"))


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


def norm(s):
    """比较用的轻归一：去空白、统一大小写、全角转半角。"""
    if s is None:
        return ""
    s = str(s).strip().lower()
    out = []
    for ch in s:
        code = ord(ch)
        if code == 0x3000:
            code = 32
        elif 0xFF01 <= code <= 0xFF5E:
            code -= 0xFEE0
        out.append(chr(code))
    return "".join(out).replace(" ", "")


def main():
    report = {"measured_at": time.strftime("%Y-%m-%d %H:%M:%S"), "nas": NAS, "phases": {}}
    cookie = login()

    # ── 样本：分层（按顶层目录铺开），取有标题+艺术家的曲目 ──
    c = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=60)
    q = lambda s: c.execute(s).fetchone()[0]
    rows = list(c.execute("""
        select t.id, t.rel_path, g.title, g.artist, g.album
        from track t join tag g on g.track_id = t.id
        where coalesce(g.title,'')<>'' and coalesce(g.artist,'')<>''
        order by t.id
    """))
    lib_total = q("select count(*) from track")
    tagged_title = q("select count(*) from tag where coalesce(title,'')<>''")
    c.close()
    step = max(1, len(rows) // SAMPLE)
    sample = rows[::step][:SAMPLE]
    print(f"样本: 库 {lib_total} 首 / 有标题 {tagged_title} 首 / 抽样 {len(sample)} 首", flush=True)

    # ── 逐批匹配（只读）──
    got = 0
    no_prop = 0
    scores = []
    reasons = {}
    overwrite = fill = script_only = 0
    agree = {"title": 0, "artist": 0, "album": 0}
    comp = {"title": 0, "artist": 0, "album": 0}
    compared_tracks = 0
    t0 = time.time()
    for i in range(0, len(sample), 10):
        chunk = sample[i:i + 10]
        ids = [r[0] for r in chunk]
        try:
            res = api("/api/scrape/batch", {"track_ids": ids}, "POST", cookie)
        except Exception as e:
            print("  批次失败:", e, flush=True)
            continue
        for item in res.get("items", []):
            tid = item.get("track_id")
            row = next((r for r in chunk if r[0] == tid), None)
            if not item.get("ok"):
                rsn = (item.get("reason") or "未知").strip()[:40]
                reasons[rsn] = reasons.get(rsn, 0) + 1
                continue
            got += 1
            if item.get("score") is not None:
                scores.append(item["score"])
            props = item.get("proposals") or []
            if not props:
                no_prop += 1
                continue
            if row:
                compared_tracks += 1
                old = {"title": row[2], "artist": row[3], "album": row[4]}
                for p in props:
                    f = p.get("field")
                    if p.get("script_only"):
                        # 应用自己判定「只是简繁差异」→ 按规格不算修正，不计入一致率
                        script_only += 1
                        continue
                    if (p.get("from") or "").strip():
                        overwrite += 1
                    else:
                        fill += 1
                    if f in old and old[f] and p.get("to"):
                        comp[f] += 1
                        if norm(old[f]) == norm(p["to"]):
                            agree[f] += 1
        done = i + len(chunk)
        if done % 50 == 0 or done == len(sample):
            print(f"  匹配 {done}/{len(sample)} ({int(time.time()-t0)}s)", flush=True)
        if time.time() - t0 > 2700:
            print("  超时收尾", flush=True)
            break

    n = len(scores) or 1
    report["phases"]["accuracy"] = {
        "sampled": len(sample),
        "library_total": lib_total,
        "matched": got,
        "coverage_pct": round(got * 100.0 / len(sample), 1) if sample else 0,
        "matched_no_proposals": no_prop,
        "elapsed_s": int(time.time() - t0),
        "sec_per_track": round((time.time() - t0) / len(sample), 2) if sample else None,
        "score": {
            "p50": round(statistics.median(scores), 3) if scores else None,
            "min": round(min(scores), 3) if scores else None,
            "max": round(max(scores), 3) if scores else None,
            "ge_060_pct": round(sum(1 for s in scores if s >= 0.60) * 100.0 / n, 1),
            "ge_085_pct": round(sum(1 for s in scores if s >= 0.85) * 100.0 / n, 1),
            "ge_090_pct": round(sum(1 for s in scores if s >= 0.90) * 100.0 / n, 1),
        },
        "proposal_fields": {"overwrite_existing": overwrite, "fill_empty": fill,
                            "script_only": script_only},
        "agreement_excluding_script_only": {
            "tracks_compared": compared_tracks,
            "title": {"agree": agree["title"], "compared": comp["title"],
                      "pct": round(agree["title"] * 100.0 / comp["title"], 1) if comp["title"] else None},
            "artist": {"agree": agree["artist"], "compared": comp["artist"],
                       "pct": round(agree["artist"] * 100.0 / comp["artist"], 1) if comp["artist"] else None},
            "album": {"agree": agree["album"], "compared": comp["album"],
                      "pct": round(agree["album"] * 100.0 / comp["album"], 1) if comp["album"] else None},
        },
        "failure_reasons": reasons,
    }

    # ── 完整度：磁盘文件 vs 索引 ──
    t1 = time.time()
    disk = set()
    audio_ext = (".mp3", ".flac", ".wav", ".wma", ".ape", ".m4a", ".aiff", ".aif", ".alac", ".ogg", ".wv")
    for root, dirs, files in os.walk(NAS):
        for f in files:
            if f.lower().endswith(audio_ext):
                disk.add(os.path.join(root, f).lower())
    walk_s = time.time() - t1
    c = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=60)
    indexed = set()
    for (pk,) in c.execute("select path_key from track"):
        indexed.add(pk)
    c.close()
    # path_key 是相对路径的归一形式；磁盘上是绝对路径 → 按尾部匹配
    tail = {}
    for p in indexed:
        tail[p.replace("\\", "/").lower()] = True
    unmatched = []
    for p in disk:
        rel = p
        idx = p.find("music/")
        if idx >= 0:
            rel = p[idx + 6:]
        if rel.replace("\\", "/").lower() not in tail:
            unmatched.append(p)
    report["phases"]["completeness"] = {
        "audio_files_on_disk": len(disk),
        "indexed_tracks": len(indexed),
        "not_indexed": len(unmatched),
        "not_indexed_pct": round(len(unmatched) * 100.0 / len(disk), 3) if disk else None,
        "walk_seconds": round(walk_s, 1),
        "files_per_sec": round(len(disk) / walk_s, 1) if walk_s else None,
        "not_indexed_samples": [p[len(NAS) + 1:] for p in unmatched[:12]],
    }
    print(f"完整度: 磁盘 {len(disk)} 音频 / 索引 {len(indexed)} / 未索引 {len(unmatched)}", flush=True)

    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(report, f, ensure_ascii=False, indent=2)
    print("报告已写:", OUT, flush=True)
    print(json.dumps(report["phases"], ensure_ascii=False, indent=2), flush=True)


if __name__ == "__main__":
    main()
