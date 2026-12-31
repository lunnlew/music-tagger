"""四维验证（快速 / 正确 / 全面 / 稳定）的只读辅助脚本（#1021 / #1024）。

所有子命令都不写音频文件、不改 NAS 路径；索引/日志/结果只写调用方指定的本地目录。
脚本本身不带任何真实路径，路径/可执行文件都通过参数传入。

子命令：
  walk         遍历音乐根，统计文件/扩展名/音频数，抽样记录 (size, mtime_ns)
  snapshot     只读分析索引库：计数、标签/指纹/刮削状态、格式×覆盖
  probe        用索引库副本起一个禁后台 worker 的只读服务，量冷启动/接口延迟/计数/缺口
  accuracy     250→N 首分层代理抽样：调 /api/scrape/batch，简繁归一后比对目录真值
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
from concurrent.futures import ThreadPoolExecutor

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


def _start_server(bin_path, port, data, music, log_path, env_extra=None):
    env = dict(os.environ, MT_PASSWORD=os.environ.get("MT_PASSWORD", "music"),
               MT_NO_WORKERS="all", MT_SCRAPE="0", RUST_LOG="warn")
    if env_extra:
        env.update(env_extra)
    log = open(log_path, "w", encoding="utf-8")
    proc = subprocess.Popen(
        [bin_path, "--bind", f"127.0.0.1:{port}", "--data", data,
         "--music", music, "--read-only"],
        stdout=log, stderr=subprocess.STDOUT, env=env)
    return proc, log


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
        q = urllib.parse.quote("周杰伦")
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

    p = sub.add_parser("verify-write")
    p.add_argument("--walk-json", required=True)
    p.add_argument("--music", required=True)
    p.add_argument("--out", default="")
    p.set_defaults(func=cmd_verify_write)

    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
