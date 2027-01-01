"""四维验证（快速 / 正确 / 全面 / 稳定）的只读辅助脚本（#1021 / #1024）。

所有子命令都不写音频文件、不改 NAS 路径；索引/日志/结果只写调用方指定的本地目录。
脚本本身不带任何真实路径，路径/可执行文件都通过参数传入。

子命令：
  walk         遍历音乐根，统计文件/扩展名/音频数，抽样记录 (size, mtime_ns)
  snapshot     只读分析索引库：计数、标签/指纹/刮削状态、格式×覆盖
  probe        用索引库副本起一个禁后台 worker 的只读服务，量冷启动/接口延迟/计数/缺口
  accuracy     250→N 首分层代理抽样：调 /api/scrape/batch，简繁归一后比对目录真值
  accuracy-embedded  有内嵌标签 + chromaprint 子集分层抽样：原始 AcoustID 字段 + 刮削提案
  acoustid-smoke     限定目录前缀：先补指纹再刮削 50–300 首，验证 AcoustID→MB 链路
  verify-write 重新 stat walk 抽样的文件，确认 size/mtime 未变化（零写入举证）

示例（只读）：
  python scripts/verify_4d.py walk --music <NAS_MUSIC> --out walk.json
  python scripts/verify_4d.py snapshot --db <data>/music-shelf.db --out snap.json
  python scripts/verify_4d.py probe --server-bin target/release/mt-server.exe \
      --src-data <data> --work-dir <tmp-data> --music <NAS_MUSIC> --out probe.json
  python scripts/verify_4d.py accuracy --server-bin target/release/mt-server.exe \
      --src-data <data> --work-dir <tmp-data> --n 300 --time-cap 720 --out acc.json
  python scripts/verify_4d.py verify-write --walk-json walk.json --music <NAS_MUSIC>
"""
from __future__ import annotations

import argparse
import ctypes
import json
import os
import random
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor, wait, FIRST_COMPLETED

AUDIO_EXTS = {
    ".mp3", ".flac", ".wav", ".wma", ".ape", ".m4a", ".aiff", ".aif",
    ".alac", ".ogg", ".oga", ".opus", ".spx", ".wv", ".mpc", ".mp4",
    ".aac", ".tak", ".tta", ".dsf", ".dff",
}


def _now():
    return time.strftime("%Y-%m-%d %H:%M:%S")


# --------------------------------------------------------------------------- #
# walk
# --------------------------------------------------------------------------- #
def cmd_walk(args):
    root = os.path.abspath(args.music)
    t0 = time.time()
    total_files = total_dirs = audio_files = 0
    ext_counts = {}
    candidates = []
    errors = []
    try:
        root_mtime = os.stat(root).st_mtime
    except Exception as e:  # noqa: BLE001
        root_mtime = None
        errors.append(f"root stat: {e}")
    for dirpath, _dirnames, filenames in os.walk(root, onerror=lambda e: errors.append(str(e))):
        total_dirs += 1
        total_files += len(filenames)
        for f in filenames:
            ext = os.path.splitext(f)[1].lower()
            ext_counts[ext] = ext_counts.get(ext, 0) + 1
            if ext in AUDIO_EXTS:
                audio_files += 1
            if ext in AUDIO_EXTS:
                candidates.append(os.path.join(dirpath, f))
    elapsed = time.time() - t0
    rnd = random.Random(args.seed)
    sample = sorted(rnd.sample(candidates, min(args.sample, len(candidates))))
    snap = {}
    for p in sample:
        try:
            st = os.stat(p)
            snap[p] = {"size": st.st_size, "mtime_ns": st.st_mtime_ns}
        except Exception as e:  # noqa: BLE001
            snap[p] = {"error": str(e)}
    out = {
        "measured_at": _now(),
        "root_mtime": root_mtime,
        "total_files": total_files,
        "total_dirs": total_dirs,
        "audio_files": audio_files,
        "ext_counts": dict(sorted(ext_counts.items(), key=lambda kv: -kv[1])),
        "elapsed_s": round(elapsed, 1),
        "files_per_sec": round(total_files / elapsed, 1) if elapsed else None,
        "errors": errors[:20],
        "sample_count": len(snap),
        "snapshot": snap,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=2)
    brief = {k: v for k, v in out.items() if k != "snapshot"}
    print(json.dumps(brief, ensure_ascii=False, indent=2))


# --------------------------------------------------------------------------- #
# snapshot
# --------------------------------------------------------------------------- #
def _one(c, sql, args=()):
    return c.execute(sql, args).fetchone()[0]


def cmd_snapshot(args):
    db = args.db
    c = sqlite3.connect(f"file:{db.replace(os.sep, '/')}?mode=ro", uri=True, timeout=30)
    c.row_factory = sqlite3.Row
    res = {"measured_at": _now(), "tables": [r[0] for r in c.execute(
        "select name from sqlite_master where type='table' order by name")]}
    res["track"] = {
        "total": _one(c, "select count(*) from track"),
        "active": _one(c, "select count(*) from track where status='active'"),
        "missing_status": _one(c, "select count(*) from track where status='missing'"),
        "imported_min": _one(c, "select min(imported_at) from track"),
        "imported_max": _one(c, "select max(imported_at) from track"),
        "with_root_id": _one(c, "select count(*) from track where root_id is not null"),
        "with_file_size": _one(c, "select count(*) from track where file_size > 0"),
        "with_duration": _one(c, "select count(*) from track where duration_sec > 0"),
        "fp_status": {r[0] or "(null)": r[1] for r in c.execute(
            "select fp_status, count(*) from track group by fp_status")},
    }
    res["tag"] = {
        "rows": _one(c, "select count(*) from tag"),
        "title": _one(c, "select count(*) from tag where coalesce(title,'')<>''"),
        "artist": _one(c, "select count(*) from tag where coalesce(artist,'')<>''"),
        "album": _one(c, "select count(*) from tag where coalesce(album,'')<>''"),
        "album_artist": _one(c, "select count(*) from tag where coalesce(album_artist,'')<>''"),
        "year": _one(c, "select count(*) from tag where year is not null and year > 0"),
        "genre": _one(c, "select count(*) from tag where coalesce(genre,'')<>''"),
        "track_no": _one(c, "select count(*) from tag where track_no > 0"),
        "disc_no": _one(c, "select count(*) from tag where disc_no > 0"),
        "lyrics": _one(c, "select count(*) from tag where coalesce(lyrics,'')<>''"),
        "real_embedded": _one(c, """select count(*) from tag where extras_json not like '%InferredFrom%'
            and extras_json not like '%NoEmbeddedTags%' and extras_json not like '%UnreadableFormat%'"""),
        "inferred_from": _one(c, "select count(*) from tag where extras_json like '%InferredFrom%'"),
        "no_embedded_tags": _one(c, "select count(*) from tag where extras_json like '%NoEmbeddedTags%'"),
        "unreadable_format": _one(c, "select count(*) from tag where extras_json like '%UnreadableFormat%'"),
        "recheck_requested": _one(c, "select count(*) from tag where extras_json like '%RecheckRequested%'"),
        "without_tag_row": _one(c, """select count(*) from track t left join tag g on g.track_id=t.id
            where g.track_id is null"""),
    }
    res["tag_pending_api_sql"] = _one(c, """
        SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
        WHERE (g.track_id IS NULL
               OR coalesce(g.extras_json,'') LIKE '%InferredFrom%'
               OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')
          AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
          AND (coalesce(g.extras_json,'') NOT LIKE '%NoEmbeddedTags%'
               OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')""")
    if "fingerprint" in res["tables"]:
        res["fingerprint"] = {
            "rows": _one(c, "select count(*) from fingerprint"),
            "by_kind": {r[0]: r[1] for r in c.execute(
                "select kind, count(*) from fingerprint group by kind")},
            "pending": _one(c, "select count(*) from track where fp_status is null or fp_status in ('pending','none')"),
            "claimed": _one(c, "select count(*) from track where fp_status='claimed'"),
        }
    if "scrape_proposal" in res["tables"]:
        res["scrape_proposal"] = {
            "rows": _one(c, "select count(*) from scrape_proposal"),
            "by_status": {r[0]: r[1] for r in c.execute(
                "select status, count(*) from scrape_proposal group by status")},
            "pending_with_props": _one(c, """select count(*) from scrape_proposal
                where status='pending' and payload is not null
                  and json_array_length(payload, '$.proposals') > 0"""),
            "pending_any": _one(c, "select count(*) from scrape_proposal where status='pending'"),
            "failed": _one(c, "select count(*) from scrape_proposal where status='failed'"),
            "noop": _one(c, "select count(*) from scrape_proposal where status='noop'"),
            "updated_min": _one(c, "select min(updated_at) from scrape_proposal"),
            "updated_max": _one(c, "select max(updated_at) from scrape_proposal"),
        }
    res["jobs"] = [dict(r) for r in c.execute(
        "select id,kind,status,progress,total,error,created_at,updated_at,heartbeat_at from job order by id")]
    by_ext = {}
    for r in c.execute("""
        select t.rel_path, t.status, t.fp_status, g.track_id as has_tag,
               coalesce(g.title,'') as title, coalesce(g.artist,'') as artist,
               coalesce(g.album,'') as album, coalesce(g.extras_json,'') as extras,
               t.duration_sec
        from track t left join tag g on g.track_id = t.id"""):
        ext = os.path.splitext(r["rel_path"].replace("\\", "/"))[1].lower()
        e = by_ext.setdefault(ext, {
            "tracks": 0, "tag_rows": 0, "real_embedded": 0, "inferred": 0,
            "no_embedded": 0, "unreadable": 0, "no_tag_row": 0,
            "title": 0, "artist": 0, "album": 0, "duration_gt0": 0})
        e["tracks"] += 1
        if r["duration_sec"] and r["duration_sec"] > 0:
            e["duration_gt0"] += 1
        if r["has_tag"] is None:
            e["no_tag_row"] += 1
            continue
        e["tag_rows"] += 1
        extras = r["extras"]
        if "InferredFrom" in extras:
            e["inferred"] += 1
        elif "NoEmbeddedTags" in extras:
            e["no_embedded"] += 1
        elif "UnreadableFormat" in extras:
            e["unreadable"] += 1
        else:
            e["real_embedded"] += 1
        if r["title"]:
            e["title"] += 1
        if r["artist"]:
            e["artist"] += 1
        if r["album"]:
            e["album"] += 1
    res["by_ext"] = dict(sorted(by_ext.items(), key=lambda kv: -kv[1]["tracks"]))
    res["tag_version"] = {
        "rows": _one(c, "select count(*) from tag_version"),
        "tracks_with_version": _one(c, "select count(distinct track_id) from tag_version"),
    }
    res["commit_log"] = _one(c, "select count(*) from commit_log")
    res["locks"] = _one(c, "select count(*) from lock") if "lock" in res["tables"] else None
    res["trash"] = _one(c, "select count(*) from trash") if "trash" in res["tables"] else None
    if "notification" in res["tables"]:
        res["notifications"] = [dict(r) for r in c.execute(
            "select id,sev,title,body,created_at,read_at from notification order by id desc limit 10")]
    c.close()
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(res, f, ensure_ascii=False, indent=2)
    print(json.dumps({k: res[k] for k in res if k != "by_ext"}, ensure_ascii=False, indent=2)[:6000])


# --------------------------------------------------------------------------- #
# shared server helpers
# --------------------------------------------------------------------------- #
def _copy_db(src_data: str, work: str):
    os.makedirs(work, exist_ok=True)
    for f in os.listdir(work):
        if f.startswith("music-shelf.db"):
            os.remove(os.path.join(work, f))
    src = sqlite3.connect(f"file:{src_data.replace(os.sep, '/')}/music-shelf.db?mode=ro", uri=True, timeout=30)
    dst = sqlite3.connect(os.path.join(work, "music-shelf.db"))
    src.backup(dst)
    src.close()
    dst.close()


def _start_server(bin_path, port, data, music, log_path, env_extra=None, cwd=None):
    env = dict(os.environ, MT_PASSWORD=os.environ.get("MT_PASSWORD", "music"),
               MT_NO_WORKERS="all", MT_SCRAPE="0", RUST_LOG="warn")
    if env_extra:
        env.update(env_extra)
    log = open(log_path, "w", encoding="utf-8")
    proc = subprocess.Popen(
        [bin_path, "--bind", f"127.0.0.1:{port}", "--data", data,
         "--music", music, "--read-only"],
        stdout=log, stderr=subprocess.STDOUT, env=env, cwd=cwd)
    return proc, log


def _copy_env(env_file, work):
    """把 .env 复制到工作目录（只影响本次进程，不提交、不打印值）。"""
    if env_file:
        shutil.copyfile(env_file, os.path.join(work, ".env"))


def _wait_health(base, timeout=60):
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            urllib.request.urlopen(base + "/healthz", timeout=2).read()
            return time.time() - t0
        except Exception:  # noqa: BLE001
            time.sleep(0.05)
    raise RuntimeError("server did not become healthy")


def _login(base):
    req = urllib.request.Request(
        base + "/api/login", data=json.dumps({"password": os.environ.get("MT_PASSWORD", "music")}).encode(),
        method="POST", headers={"Content-Type": "application/json", "Origin": base})
    with urllib.request.urlopen(req, timeout=15) as x:
        return (x.headers.get("Set-Cookie") or "").split(";")[0]


def _req(base, path, cookie, body=None, method="GET", timeout=180):
    r = urllib.request.Request(
        base + path, data=json.dumps(body).encode() if body is not None else None, method=method)
    r.add_header("Content-Type", "application/json")
    r.add_header("Origin", base)
    if cookie:
        r.add_header("Cookie", cookie)
    t = time.time()
    try:
        with urllib.request.urlopen(r, timeout=timeout) as x:
            txt = x.read().decode()
            code = x.status
    except urllib.error.HTTPError as e:
        txt = e.read().decode()
        code = e.code
    ms = int((time.time() - t) * 1000)
    try:
        data = json.loads(txt)
    except Exception:  # noqa: BLE001
        data = txt[:500]
    return data, ms, code


# --------------------------------------------------------------------------- #
# probe
# --------------------------------------------------------------------------- #
def cmd_probe(args):
    work = os.path.abspath(args.work_dir)
    _copy_db(args.src_data, work)
    base = f"http://127.0.0.1:{args.port}"
    t_start = time.time()
    proc, log = _start_server(args.server_bin, args.port, work, os.path.abspath(args.music),
                              os.path.join(work, "server.out"))
    res = {}
    try:
        res["warm_start_ms"] = round(_wait_health(base) * 1000, 1)
        cookie = _login(base)

        def get(path, timeout=180):
            return _req(base, path, cookie, timeout=timeout)

        def timed(path, n=5, timeout=180):
            vals, out = [], None
            for _ in range(n):
                out, ms, _ = get(path, timeout)
                vals.append(ms)
            s = sorted(vals)
            return out, {"samples_ms": vals, "p50_ms": s[len(s) // 2], "min_ms": min(vals), "max_ms": max(vals)}

        d, ms, _ = get("/healthz?deep=1")
        res["healthz_deep"] = {"payload": d, "ms": ms}
        libs, ms, _ = get("/api/libraries")
        lib_id = libs[0]["id"] if isinstance(libs, list) and libs else 1
        res["libraries_ms"] = ms
        res["library_id"] = lib_id
        time.sleep(1.0)
        counts, cms, _ = get(f"/api/libraries/{lib_id}/counts")
        res["counts"] = {"payload": counts, "ms": cms}
        res["counts_repeat"] = timed(f"/api/libraries/{lib_id}/counts", 5)[1]
        gaps, gms, _ = get(f"/api/libraries/{lib_id}/gaps")
        res["gaps"] = {"payload": gaps, "ms": gms}
        for name, path in [("tag_state", "/api/tags/backfill/state"),
                           ("fp_state", "/api/fingerprint/state"),
                           ("scrape_state", "/api/scrape/state")]:
            d, ms, _ = get(path)
            res[name] = {"payload": d, "ms": ms}
        tr, tms = timed(f"/api/tracks?library_id={lib_id}&limit=500", 5)
        res["tracks_500"] = {"ms": tms, "items": len(tr.get("items", [])) if isinstance(tr, dict) else None,
                             "total": tr.get("total") if isinstance(tr, dict) else None}
        tr2, tms2 = timed(f"/api/tracks?library_id={lib_id}&limit=50&offset=60000", 3)
        res["tracks_offset_60000"] = {"ms": tms2, "items": len(tr2.get("items", [])) if isinstance(tr2, dict) else None}
        q = urllib.parse.quote("顾云舟")
        sr, sms = timed(f"/api/tracks?library_id={lib_id}&q={q}&limit=50", 3)
        res["search_zh"] = {"ms": sms, "items": len(sr.get("items", [])) if isinstance(sr, dict) else None}
        for name, path in [("artists", f"/api/artists?library_id={lib_id}&limit=50"),
                           ("albums", f"/api/albums?library_id={lib_id}&limit=50"),
                           ("folders", f"/api/folders?library_id={lib_id}")]:
            d, ms, _ = get(path)
            res[name] = {"ms": ms, "len": len(d) if isinstance(d, list) else (
                len(d.get("items", [])) if isinstance(d, dict) else None)}
        d, ms, _ = get("/api/metrics")
        res["metrics"] = {"ms": ms, "payload": d}
        enc, ems, _ = _req(base, "/api/encoding/scan", cookie, body={"limit": 5000}, method="POST")
        res["encoding_scan"] = {"ms": ems, "scanned": enc.get("scanned") if isinstance(enc, dict) else None,
                                "repair": enc.get("repair") if isinstance(enc, dict) else None,
                                "ambiguous": enc.get("ambiguous") if isinstance(enc, dict) else None}
        d, ms, _ = get("/api/scrape/proposals?limit=10")
        res["proposals_pending"] = {"ms": ms, "total": d.get("total") if isinstance(d, dict) else None}
        d, ms, _ = get("/api/versions?limit=20")
        res["versions"] = {"ms": ms, "items": len(d.get("items", [])) if isinstance(d, dict) else None}
        body, ms, code = _req(base, "/api/organize/apply", cookie, method="POST",
                              body={"library_id": lib_id, "plan": []})
        res["organize_apply_readonly"] = {"status": code, "body": str(body)[:200]}
        res["errors"] = []
    except Exception as e:  # noqa: BLE001
        res["error"] = repr(e)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            proc.kill()
        log.close()
    res["probe_elapsed_s"] = round(time.time() - t_start, 1)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(res, f, ensure_ascii=False, indent=2)
    print(json.dumps(res, ensure_ascii=False, indent=2)[:6000])


# --------------------------------------------------------------------------- #
# accuracy sample
# --------------------------------------------------------------------------- #
PUNCT = re.compile(r"[\s\-_·・．.,，、!！?？'\"“”‘’()（）\[\]【】/\\]+")
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.LCMapStringEx.argtypes = [
    ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_wchar_p, ctypes.c_int,
    ctypes.c_wchar_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
]
_k32.LCMapStringEx.restype = ctypes.c_int
LCMAP_SIMPLIFIED_CHINESE = 0x02000000


def _to_simplified(s):
    if not s:
        return s
    n = _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), None, 0, None, None, None)
    if n <= 0:
        return s
    buf = ctypes.create_unicode_buffer(n)
    _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), buf, n, None, None, None)
    return buf[:n]


def _norm(s):
    return PUNCT.sub("", str(s or "")).strip().lower()


def _eq(a, b):
    if not _norm(a) or not _norm(b):
        return ""
    if _norm(a) == _norm(b):
        return "raw"
    if _norm(_to_simplified(a)) == _norm(_to_simplified(b)):
        return "simp"
    return "miss"


def cmd_accuracy(args):
    work = os.path.abspath(args.work_dir)
    _copy_db(args.src_data, work)
    empty = os.path.join(work, "empty-music")
    os.makedirs(empty, exist_ok=True)
    c = sqlite3.connect(f"file:{os.path.join(work, 'music-shelf.db').replace(os.sep, '/')}?mode=ro",
                        uri=True, timeout=30)
    rows = list(c.execute("""
        select t.id, t.rel_path, g.title, g.artist, g.album
        from track t join tag g on g.track_id = t.id
        where coalesce(g.title,'') <> '' and coalesce(g.artist,'') <> ''"""))
    c.close()
    albums = {}
    for tid, rel, title, artist, album in rows:
        parts = rel.replace("\\", "/").split("/")
        if len(parts) < 3:
            continue
        albums.setdefault((parts[-3], parts[-2]), []).append((tid, parts))
    keys = sorted(albums.keys())
    sample = []
    idx = 0
    while len(sample) < args.n:
        progressed = False
        for k in keys:
            if idx < len(albums[k]):
                sample.append((k, albums[k][idx]))
                progressed = True
                if len(sample) >= args.n:
                    break
        if not progressed:
            break
        idx += 1
    sys.stderr.write(f"frame albums={len(keys)} sampled={len(sample)}\n")

    base = f"http://127.0.0.1:{args.port}"
    proc, log = _start_server(args.server_bin, args.port, work, empty, os.path.join(work, "server.out"))
    stats = {
        "sampled": len(sample), "frame_albums": len(keys),
        "processed": 0, "ok": 0, "failed": 0, "with_props": 0,
        "batch_count": 0, "batch_errors": 0, "elapsed_s": 0,
        "fields": {}, "sources": {}, "field_changes": {},
        "time_capped": False, "raw_items_count": 0,
    }
    raw_items = []
    truth = {tid: {"artist": parts[-3], "album": parts[-2],
                   "title": os.path.splitext(parts[-1])[0]} for _, (tid, parts) in sample}
    try:
        _wait_health(base)
        cookie = _login(base)

        def call_batch(ids):
            t = time.time()
            try:
                res, ms, _ = _req(base, "/api/scrape/batch", cookie, body={"track_ids": ids},
                                  method="POST", timeout=300)
                return res, ms, None
            except Exception as e:  # noqa: BLE001
                return None, int((time.time() - t) * 1000), str(e)[:200]

        chunks = [sample[i:i + 10] for i in range(0, len(sample), 10)]
        t_start = time.time()
        pending = chunks[:]
        done_chunks = []
        with ThreadPoolExecutor(max_workers=args.parallel) as pool:
            futs = {}
            while pending and time.time() - t_start < args.time_cap:
                while pending and len(futs) < args.parallel:
                    ch = pending.pop(0)
                    futs[pool.submit(call_batch, [x[1][0] for x in ch])] = ch
                for f in list(futs.keys()):
                    if f.done():
                        done_chunks.append((futs.pop(f), f.result()))
                if not done_chunks:
                    time.sleep(0.2)
            for f, ch in list(futs.items()):
                try:
                    done_chunks.append((ch, f.result(timeout=max(1, args.time_cap - (time.time() - t_start)))))
                except Exception:  # noqa: BLE001
                    pass
        stats["elapsed_s"] = int(time.time() - t_start)
        stats["time_capped"] = len(done_chunks) < len(chunks)
        for _ch, (res, _ms, err) in done_chunks:
            stats["batch_count"] += 1
            if err or not isinstance(res, dict):
                stats["batch_errors"] += 1
                continue
            for item in res.get("items", []):
                tid = item.get("track_id")
                stats["processed"] += 1
                stats["ok" if item.get("ok") else "failed"] += 1
                props = item.get("proposals") or []
                if props:
                    stats["with_props"] += 1
                for p in props:
                    src = str(p.get("source") or "?")
                    stats["sources"][src] = stats["sources"].get(src, 0) + 1
                raw_items.append({
                    "track_id": tid, "ok": item.get("ok"), "score": item.get("score"),
                    "reason": str(item.get("reason") or "")[:120],
                    "props": [{"field": p.get("field"), "from": p.get("from"),
                               "to": p.get("to"), "source": p.get("source")} for p in props],
                })
                t = truth.get(tid)
                if not t:
                    continue
                by_field = {}
                for p in props:
                    if p.get("field"):
                        by_field[p["field"]] = p.get("to")
                        stats["field_changes"][p["field"]] = stats["field_changes"].get(p["field"], 0) + 1
                for fld in ("artist", "album", "title"):
                    fs = stats["fields"].setdefault(fld, {
                        "truth_nonempty": 0, "proposal_present": 0,
                        "match": 0, "raw": 0, "simp": 0, "miss": 0})
                    if not _norm(t[fld]):
                        continue
                    fs["truth_nonempty"] += 1
                    if fld not in by_field or not str(by_field[fld] or "").strip():
                        continue
                    fs["proposal_present"] += 1
                    kind = _eq(by_field[fld], t[fld])
                    if kind == "raw":
                        fs["raw"] += 1; fs["match"] += 1
                    elif kind == "simp":
                        fs["simp"] += 1; fs["match"] += 1
                    elif kind == "miss":
                        fs["miss"] += 1
        stats["raw_items_count"] = len(raw_items)
    except Exception as e:  # noqa: BLE001
        stats["error"] = repr(e)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            proc.kill()
        log.close()
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump({"stats": stats, "items": raw_items}, f, ensure_ascii=False, indent=2)
    print(json.dumps(stats, ensure_ascii=False, indent=2))


# --------------------------------------------------------------------------- #
# shared batch / stat helpers for acoustid smoke + embedded accuracy
# --------------------------------------------------------------------------- #
def _run_batch(base, cookie, ids, parallel, time_cap):
    """把 track_ids 按 10 首一批并行调 /api/scrape/batch，返回 (done, elapsed, capped, total_chunks)。"""
    chunks = [ids[i:i + 10] for i in range(0, len(ids), 10)]

    def call_batch(chunk):
        t = time.time()
        try:
            res, ms, _ = _req(base, "/api/scrape/batch", cookie, body={"track_ids": chunk},
                              method="POST", timeout=300)
            return res, ms, None
        except Exception as e:  # noqa: BLE001
            return None, int((time.time() - t) * 1000), str(e)[:200]

    t_start = time.time()
    pending = chunks[:]
    done = []
    with ThreadPoolExecutor(max_workers=parallel) as pool:
        futs = {}
        while pending and time.time() - t_start < time_cap:
            while pending and len(futs) < parallel:
                ch = pending.pop(0)
                futs[pool.submit(call_batch, ch)] = ch
            if not futs:
                break
            finished, _ = wait(list(futs), timeout=0.5, return_when=FIRST_COMPLETED)
            for f in finished:
                done.append((futs.pop(f), f.result()))
        for f, ch in list(futs.items()):
            try:
                done.append((ch, f.result(timeout=60)))
            except Exception:  # noqa: BLE001
                pass
    return done, int(time.time() - t_start), len(done) < len(chunks), len(chunks)


def _batch_item_summary(done, truth=None):
    stats = {
        "batch_count": 0, "batch_errors": 0, "processed": 0, "ok": 0, "failed": 0,
        "with_props": 0, "fingerprint_miss_true": 0, "fingerprint_miss_false": 0,
        "fingerprint_miss_none": 0,
        "proposal_fields": {}, "proposal_sources": {}, "proposal_fields_vs_truth": {},
        "reasons": {}, "scores": [],
    }
    items = []
    for _ch, (res, _ms, err) in done:
        stats["batch_count"] += 1
        if err or not isinstance(res, dict):
            stats["batch_errors"] += 1
            continue
        for item in res.get("items", []):
            tid = item.get("track_id")
            props = item.get("proposals") or []
            stats["processed"] += 1
            stats["ok" if item.get("ok") else "failed"] += 1
            if props:
                stats["with_props"] += 1
            fm = item.get("fingerprint_miss")
            if fm is True:
                stats["fingerprint_miss_true"] += 1
            elif fm is False:
                stats["fingerprint_miss_false"] += 1
            else:
                stats["fingerprint_miss_none"] += 1
            reason = str(item.get("reason") or "")
            if "低于阈值" in reason:
                cat = "below_threshold"
            elif "AcoustID 指纹命中" in reason:
                cat = "acoustid_hit"
            elif "AcoustID 无匹配" in reason:
                cat = "acoustid_miss_or_unavailable"
            elif "没有可用候选" in reason:
                cat = "no_candidate"
            elif "太频繁" in reason:
                cat = "rate_limited"
            elif "AcoustID 拒绝请求" in reason:
                cat = "acoustid_rejected"
            else:
                cat = "other"
            stats["reasons"][cat] = stats["reasons"].get(cat, 0) + 1
            if item.get("score") is not None:
                stats["scores"].append(item.get("score"))
            for p in props:
                fld = p.get("field")
                if fld:
                    stats["proposal_fields"][fld] = stats["proposal_fields"].get(fld, 0) + 1
                src = str(p.get("source") or "?")
                stats["proposal_sources"][src] = stats["proposal_sources"].get(src, 0) + 1
                if truth and tid in truth and fld in ("artist", "album", "title"):
                    tval = truth[tid].get(fld)
                    if _norm(tval):
                        pf = stats["proposal_fields_vs_truth"].setdefault(
                            fld, {"total": 0, "match": 0, "raw": 0, "simp": 0, "miss": 0})
                        pf["total"] += 1
                        kind = _eq(p.get("to"), tval)
                        if kind == "raw":
                            pf["raw"] += 1; pf["match"] += 1
                        elif kind == "simp":
                            pf["simp"] += 1; pf["match"] += 1
                        elif kind == "miss":
                            pf["miss"] += 1
            items.append({
                "track_id": tid, "ok": item.get("ok"), "score": item.get("score"),
                "fingerprint_miss": item.get("fingerprint_miss"),
                "reason": reason[:160],
                "props": [{"field": p.get("field"), "to": p.get("to"),
                           "source": p.get("source"), "script_only": p.get("script_only")}
                          for p in props],
            })
    return stats, items


def _score_summary(scores):
    vals = sorted(float(s) for s in scores if s is not None)
    if not vals:
        return {"n": 0}
    return {"n": len(vals), "min": round(vals[0], 4), "p50": round(vals[len(vals) // 2], 4),
            "max": round(vals[-1], 4)}


def _stat_files(music_root, rels):
    snap = {}
    for rel in rels:
        p = os.path.join(music_root, *rel.replace("\\", "/").split("/"))
        try:
            st = os.stat(p)
            snap[rel] = (st.st_size, st.st_mtime_ns)
        except Exception as e:  # noqa: BLE001
            snap[rel] = ("error", str(e)[:120])
    return snap


def _compare_stat(before, after):
    same = changed = missing = errors = 0
    for rel, b in before.items():
        if b[0] == "error":
            errors += 1
            continue
        a = after.get(rel)
        if a is None or a[0] == "error":
            missing += 1
        elif a == b:
            same += 1
        else:
            changed += 1
    return {"checked": len(before), "same": same, "changed": changed,
            "missing": missing, "errors": errors}


# --------------------------------------------------------------------------- #
# acoustid smoke: fingerprint + scrape a scoped subset
# --------------------------------------------------------------------------- #
def _scope_rows(db_path, scope):
    c = sqlite3.connect(f"file:{db_path.replace(os.sep, '/')}?mode=ro", uri=True, timeout=30)
    try:
        return c.execute("SELECT id, fp_status FROM track WHERE rel_path LIKE ? || '%'",
                         (scope,)).fetchall()
    finally:
        c.close()


def _scope_chromaprint_ids(db_path, scope, limit):
    c = sqlite3.connect(f"file:{db_path.replace(os.sep, '/')}?mode=ro", uri=True, timeout=30)
    try:
        sql = """SELECT t.id FROM track t
                 JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
                 WHERE t.rel_path LIKE ? || '%' ORDER BY t.id"""
        if limit and limit > 0:
            sql += f" LIMIT {int(limit)}"
        return [r[0] for r in c.execute(sql, (scope,))]
    finally:
        c.close()


def cmd_acoustid_smoke(args):
    work = os.path.abspath(args.work_dir)
    _copy_db(args.src_data, work)
    _copy_env(args.env_file, work)
    db_path = os.path.join(work, "music-shelf.db")
    # 本地副本里清掉界面的 scope.prefix，让本次环境变量的范围生效
    wc = sqlite3.connect(db_path)
    wc.execute("DELETE FROM preference WHERE key = 'scope.prefix'")
    wc.commit()
    wc.close()
    scope = args.scope_prefix
    rows_before = _scope_rows(db_path, scope)
    pending_before = sum(1 for _id, s in rows_before if s in (None, "", "pending", "none", "claimed"))
    scope_total = len(rows_before)
    base = f"http://127.0.0.1:{args.port}"
    proc, log = _start_server(
        args.server_bin, args.port, work, os.path.abspath(args.music),
        os.path.join(work, "server.out"),
        env_extra={"MT_NO_WORKERS": "", "MT_STAGE": "fp", "MT_SCRAPE": "0",
                   "MT_SCOPE_PREFIX": scope, "MT_FP_THREADS": str(args.fp_threads),
                   "MT_SCRAPE_THREADS": str(args.scrape_threads),
                   "RUST_LOG": "info"},
        cwd=work)
    stats = {
        "acoustid_config": None, "scope_tracks": scope_total,
        "fp_pending_before": pending_before, "fp_pending_after": None,
        "fp_elapsed_s": None, "fp_status_after": {}, "scrape_candidates": 0,
        "scrape_elapsed_s": None, "time_capped": False,
    }
    items = []
    try:
        _wait_health(base)
        cookie = _login(base)
        cfg, _, _ = _req(base, "/api/acoustid/config", cookie)
        if isinstance(cfg, dict):
            stats["acoustid_config"] = {k: cfg.get(k) for k in ("enabled", "has_key", "source")}
        t0 = time.time()
        while time.time() - t0 < args.fp_time_cap:
            rows_now = _scope_rows(db_path, scope)
            pending = sum(1 for _id, s in rows_now if s in (None, "", "pending", "none", "claimed"))
            if pending == 0:
                break
            time.sleep(2)
        rows_after = _scope_rows(db_path, scope)
        pending_after = sum(1 for _id, s in rows_after if s in (None, "", "pending", "none", "claimed"))
        stats["fp_elapsed_s"] = int(time.time() - t0)
        stats["fp_pending_after"] = pending_after
        st = {}
        for _id, s in rows_after:
            key = s or "(null)"
            st[key] = st.get(key, 0) + 1
        stats["fp_status_after"] = st
        ids = _scope_chromaprint_ids(db_path, scope, args.n)
        stats["scrape_candidates"] = len(ids)
        done, elapsed, capped, total_chunks = _run_batch(
            base, cookie, ids, args.parallel, args.time_cap)
        stats["scrape_elapsed_s"] = elapsed
        stats["time_capped"] = capped
        stats["total_chunks"] = total_chunks
        bstats, items = _batch_item_summary(done, truth=None)
        stats.update(bstats)
        stats["score_summary"] = _score_summary(stats.pop("scores"))
    except Exception as e:  # noqa: BLE001
        stats["error"] = repr(e)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            proc.kill()
        log.close()
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump({"stats": stats, "items": items}, f, ensure_ascii=False, indent=2)
    print(json.dumps(stats, ensure_ascii=False, indent=2))


# --------------------------------------------------------------------------- #
# accuracy-embedded: embedded-tag + chromaprint frame
# --------------------------------------------------------------------------- #
def _allocate_strata(counts, n):
    total = sum(counts.values())
    keys = sorted(counts)
    if not keys or total == 0:
        return {}
    min_each = 1 if n >= len(keys) else 0
    alloc = {k: max(min_each, int(counts[k] * n / total)) for k in keys}
    while sum(alloc.values()) > n:
        k = max((k for k in keys if alloc[k] > min_each), key=lambda x: alloc[x])
        alloc[k] -= 1
    while sum(alloc.values()) < n:
        k = max(keys, key=lambda x: counts[x] * n / total - alloc[x])
        alloc[k] += 1
    return alloc


def _has_cjk(s):
    return any("\u4e00" <= ch <= "\u9fff" for ch in str(s or ""))


def cmd_accuracy_embedded(args):
    work = os.path.abspath(args.work_dir)
    _copy_db(args.src_data, work)
    _copy_env(args.env_file, work)
    empty = os.path.join(work, "empty-music")
    os.makedirs(empty, exist_ok=True)
    db_path = os.path.join(work, "music-shelf.db")
    c = sqlite3.connect(f"file:{db_path.replace(os.sep, '/')}?mode=ro", uri=True, timeout=30)
    cache_join = ("JOIN acoustid_cache ac ON ac.track_id = t.id AND ac.status = 'hit'"
                  if args.require_cached_hit else "")
    # 缓存命中子集里允许已有 noop/pending 提案（不写标签），只排除已接受（可能改过库内标签）
    proposal_clause = (
        "AND NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id AND sp.status = 'accepted')"
        if args.require_cached_hit else
        "AND NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id)")
    rows = list(c.execute(f"""
        SELECT t.id, t.rel_path, g.title, g.artist, g.album
        FROM track t
        JOIN tag g ON g.track_id = t.id
        JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
        {cache_join}
        WHERE coalesce(g.extras_json,'') NOT LIKE '%InferredFrom%'
          AND coalesce(g.extras_json,'') NOT LIKE '%NoEmbeddedTags%'
          AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
          AND coalesce(g.title,'') <> '' AND coalesce(g.artist,'') <> ''
          AND coalesce(g.album,'') <> ''
          {proposal_clause}
          AND NOT EXISTS (SELECT 1 FROM tag_field_source s
                          WHERE s.track_id = t.id AND s.source <> 'filename')"""))
    c.close()
    strata = {}
    for r in rows:
        tid, rel, title, artist, album = r
        ext = os.path.splitext(rel.replace("\\", "/"))[1].lower() or "(none)"
        key = f"{ext}|{'cjk' if _has_cjk(title) else 'latin'}"
        strata.setdefault(key, []).append(r)
    counts = {k: len(v) for k, v in strata.items()}
    alloc = _allocate_strata(counts, args.n)
    rnd = random.Random(args.seed)
    sample = []
    for k in sorted(strata):
        if alloc[k] > 0:
            sample.extend(rnd.sample(strata[k], min(alloc[k], len(strata[k]))))
    sample.sort(key=lambda r: r[0])
    truth = {tid: {"rel_path": rel, "title": title, "artist": artist, "album": album}
             for tid, rel, title, artist, album in sample}
    base = f"http://127.0.0.1:{args.port}"
    proc, log = _start_server(args.server_bin, args.port, work, empty,
                              os.path.join(work, "server.out"),
                              env_extra={"MT_NO_WORKERS": "all", "MT_SCRAPE": "0",
                                         "MT_SCRAPE_THREADS": str(args.scrape_threads),
                                         "RUST_LOG": "warn"},
                              cwd=work)
    stats = {
        "frame_tracks": len(rows), "frame_strata": counts, "allocation": alloc,
        "sampled": len(sample), "acoustid_config": None,
        "use_cache": bool(args.use_cache), "require_cached_hit": bool(args.require_cached_hit),
        "lookup": {"ok": 0, "no_match": 0, "error": 0, "ms_p50": None,
                   "score_summary": {}, "recording_id_present": 0,
                   "fields": {}, "failure_reasons": {}},
        "batch": {}, "zero_write": None,
    }
    lookup_items = []
    batch_items = []
    before_stat = None
    if args.music_root:
        before_stat = _stat_files(args.music_root, [v["rel_path"] for v in truth.values()])
    try:
        _wait_health(base)
        cookie = _login(base)
        cfg, _, _ = _req(base, "/api/acoustid/config", cookie)
        if isinstance(cfg, dict):
            stats["acoustid_config"] = {k: cfg.get(k) for k in ("enabled", "has_key", "source")}

        # 1) 原始 AcoustID 查询（force=true 绕过本地缓存，拿到声学链路的原始字段与分数）
        def do_lookup(tid):
            t = time.time()
            try:
                res, ms, code = _req(base, "/api/acoustid/lookup", cookie,
                                     body={"track_id": tid, "force": not args.use_cache},
                                     method="POST", timeout=60)
                return tid, res, ms, code, None
            except Exception as e:  # noqa: BLE001
                return tid, None, int((time.time() - t) * 1000), 0, str(e)[:160]

        lookup_ms = []
        with ThreadPoolExecutor(max_workers=args.parallel) as pool:
            for tid, res, ms, code, err in pool.map(do_lookup, [r[0] for r in sample]):
                lookup_ms.append(ms)
                item = {"track_id": tid, "http": code, "ms": ms}
                lf = stats["lookup"]["fields"]
                if err or not isinstance(res, dict):
                    stats["lookup"]["error"] += 1
                    item["outcome"] = "error"
                    item["error"] = err or "non-json"
                    lookup_items.append(item)
                    continue
                if res.get("ok") and isinstance(res.get("result"), dict):
                    stats["lookup"]["ok"] += 1
                    r = res["result"]
                    item["outcome"] = "ok"
                    item["score"] = r.get("score")
                    item["has_recording_id"] = bool(r.get("recording_id"))
                    if r.get("recording_id"):
                        stats["lookup"]["recording_id_present"] += 1
                    item["score"] = r.get("score")
                    stats["lookup"].setdefault("scores", []).append(r.get("score"))
                    for fld in ("artist", "album", "title"):
                        fs = lf.setdefault(fld, {"truth_nonempty": 0, "source_nonempty": 0,
                                                 "match": 0, "raw": 0, "simp": 0, "miss": 0})
                        tval = truth[tid][fld]
                        if not _norm(tval):
                            continue
                        fs["truth_nonempty"] += 1
                        src = r.get(fld)
                        if not str(src or "").strip():
                            continue
                        fs["source_nonempty"] += 1
                        kind = _eq(src, tval)
                        if kind == "raw":
                            fs["raw"] += 1; fs["match"] += 1
                        elif kind == "simp":
                            fs["simp"] += 1; fs["match"] += 1
                        elif kind == "miss":
                            fs["miss"] += 1
                    item["result_fields"] = {k: r.get(k) for k in ("title", "artist", "album", "year")}
                else:
                    msg = str(res.get("message") or res.get("error") or "")
                    if "没有匹配结果" in msg or res.get("reason") == "acoustid_no_match":
                        stats["lookup"]["no_match"] += 1
                        item["outcome"] = "no_match"
                        cat = "no_match"
                    else:
                        stats["lookup"]["error"] += 1
                        item["outcome"] = "error"
                        if "missing required parameter" in msg:
                            cat = "missing_user_param"
                        elif "invalid user API key" in msg:
                            cat = "invalid_user_key"
                        elif "太频繁" in msg:
                            cat = "rate_limited"
                        elif "没有配置 AcoustID API key" in msg:
                            cat = "not_configured"
                        elif "tls connection init failed" in msg or "请求 AcoustID 失败" in msg:
                            cat = "tls_or_network"
                        else:
                            cat = "other"
                    fr = stats["lookup"]["failure_reasons"]
                    fr[cat] = fr.get(cat, 0) + 1
                    item["message"] = msg[:160]
                lookup_items.append(item)
        if lookup_ms:
            s = sorted(lookup_ms)
            stats["lookup"]["ms_p50"] = s[len(s) // 2]
        stats["lookup"]["score_summary"] = _score_summary(stats["lookup"].pop("scores", []))

        # 2) 刮削提案（同一批 300 首；lookup 已写入缓存，这里复用）
        if args.skip_batch:
            stats["batch"] = {"skipped": True}
        else:
            ids = [r[0] for r in sample]
            done, elapsed, capped, total_chunks = _run_batch(
                base, cookie, ids, args.parallel, args.time_cap)
            bstats, batch_items = _batch_item_summary(done, truth=truth)
            bstats["elapsed_s"] = elapsed
            bstats["time_capped"] = capped
            bstats["total_chunks"] = total_chunks
            bstats["score_summary"] = _score_summary(bstats.pop("scores"))
            stats["batch"] = bstats
    except Exception as e:  # noqa: BLE001
        stats["error"] = repr(e)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            proc.kill()
        log.close()
    if before_stat is not None:
        after_stat = _stat_files(args.music_root, list(before_stat))
        stats["zero_write"] = _compare_stat(before_stat, after_stat)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump({"stats": stats, "lookup_items": lookup_items, "batch_items": batch_items},
                  f, ensure_ascii=False, indent=2)
    print(json.dumps(stats, ensure_ascii=False, indent=2))


# --------------------------------------------------------------------------- #
# verify-write
# --------------------------------------------------------------------------- #
def cmd_verify_write(args):
    snap = json.load(open(args.walk_json, encoding="utf-8"))
    changed = missing = same = errors = 0
    diffs = []
    for path, meta in snap["snapshot"].items():
        if "error" in meta:
            errors += 1
            continue
        try:
            st = os.stat(path)
        except FileNotFoundError:
            missing += 1
            continue
        except Exception:  # noqa: BLE001
            errors += 1
            continue
        if st.st_size == meta["size"] and st.st_mtime_ns == meta["mtime_ns"]:
            same += 1
        else:
            changed += 1
            if len(diffs) < 5:
                diffs.append({"size_before": meta["size"], "size_after": st.st_size,
                              "mtime_changed": st.st_mtime_ns != meta["mtime_ns"]})
    try:
        root_mtime_after = os.stat(os.path.abspath(args.music)).st_mtime
    except Exception:  # noqa: BLE001
        root_mtime_after = None
    out = {
        "checked_at": _now(), "sample": snap["sample_count"],
        "same": same, "changed": changed, "missing": missing, "errors": errors,
        "root_mtime_before": snap.get("root_mtime"), "root_mtime_after": root_mtime_after,
        "root_mtime_unchanged": root_mtime_after == snap.get("root_mtime"),
        "diff_shapes": diffs,
    }
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump(out, f, ensure_ascii=False, indent=2)
    print(json.dumps(out, ensure_ascii=False, indent=2))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("walk")
    p.add_argument("--music", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--sample", type=int, default=300)
    p.add_argument("--seed", type=int, default=20261231)
    p.set_defaults(func=cmd_walk)

    p = sub.add_parser("snapshot")
    p.add_argument("--db", required=True)
    p.add_argument("--out", required=True)
    p.set_defaults(func=cmd_snapshot)

    p = sub.add_parser("probe")
    p.add_argument("--server-bin", required=True)
    p.add_argument("--src-data", required=True)
    p.add_argument("--work-dir", required=True)
    p.add_argument("--music", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--port", type=int, default=18101)
    p.set_defaults(func=cmd_probe)

    p = sub.add_parser("accuracy")
    p.add_argument("--server-bin", required=True)
    p.add_argument("--src-data", required=True)
    p.add_argument("--work-dir", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--n", type=int, default=300)
    p.add_argument("--time-cap", type=int, default=720)
    p.add_argument("--parallel", type=int, default=4)
    p.add_argument("--port", type=int, default=18102)
    p.set_defaults(func=cmd_accuracy)

    p = sub.add_parser("accuracy-embedded")
    p.add_argument("--server-bin", required=True)
    p.add_argument("--src-data", required=True)
    p.add_argument("--work-dir", required=True)
    p.add_argument("--music-root", default="")
    p.add_argument("--env-file", default="")
    p.add_argument("--out", required=True)
    p.add_argument("--n", type=int, default=300)
    p.add_argument("--time-cap", type=int, default=1200)
    p.add_argument("--parallel", type=int, default=4)
    p.add_argument("--scrape-threads", type=int, default=2)
    p.add_argument("--seed", type=int, default=20270102)
    p.add_argument("--use-cache", action="store_true",
                   help="lookup force=false，复用 acoustid_cache（TTL 30 天）")
    p.add_argument("--require-cached-hit", action="store_true",
                   help="抽样框只保留 acoustid_cache.status='hit' 的曲目")
    p.add_argument("--skip-batch", action="store_true",
                   help="只做 AcoustID 原始字段比对，不调 /api/scrape/batch")
    p.add_argument("--port", type=int, default=18103)
    p.set_defaults(func=cmd_accuracy_embedded)

    p = sub.add_parser("acoustid-smoke")
    p.add_argument("--server-bin", required=True)
    p.add_argument("--src-data", required=True)
    p.add_argument("--work-dir", required=True)
    p.add_argument("--music", required=True)
    p.add_argument("--scope-prefix", required=True)
    p.add_argument("--env-file", default="")
    p.add_argument("--out", required=True)
    p.add_argument("--n", type=int, default=300)
    p.add_argument("--time-cap", type=int, default=900)
    p.add_argument("--fp-time-cap", type=int, default=600)
    p.add_argument("--fp-threads", type=int, default=8)
    p.add_argument("--parallel", type=int, default=4)
    p.add_argument("--scrape-threads", type=int, default=2)
    p.add_argument("--port", type=int, default=18104)
    p.set_defaults(func=cmd_acoustid_smoke)

    p = sub.add_parser("verify-write")
    p.add_argument("--walk-json", required=True)
    p.add_argument("--music", required=True)
    p.add_argument("--out", default="")
    p.set_defaults(func=cmd_verify_write)

    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
