"""对比建议值与目录真值（真值代理）。

简繁差异**不能**算成不一致：库里的标签大量是繁体，目录名是简体。
直接用 Windows 内核的 LCMapStringEx(LCMAP_SIMPLIFIED_CHINESE) 归一（ctypes 调用，
不走子进程）。另外单独统计「原文不一致、简体后一致」的情况。
"""
import ctypes
import io
import json
import os
import re
import sys

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

REPORT = r"D:\workspace\music-tagger\target\nas-accuracy-fast.json"
PUNCT = re.compile(r"[\s\-_·・．.,，、!！?？'\"“”‘’()（）\[\]【】/\\]+")

LCMAP_SIMPLIFIED_CHINESE = 0x02000000
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.LCMapStringEx.argtypes = [
    ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_wchar_p, ctypes.c_int,
    ctypes.c_wchar_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
]
_k32.LCMapStringEx.restype = ctypes.c_int


def to_simplified(s):
    if not s:
        return s
    n = _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), None, 0,
                           None, None, None)
    if n <= 0:
        return s
    buf = ctypes.create_unicode_buffer(n)
    _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), buf, n,
                       None, None, None)
    return buf[:n]


def norm(s):
    if s is None:
        return ""
    return PUNCT.sub("", str(s)).strip().lower()


def main():
    data = json.load(open(REPORT, encoding="utf-8"))
    pairs = data["pairs"]
    print(f"样本 {len(pairs)} 首（耗时 {data.get('elapsed_s')}s）", flush=True)

    stat = {
        "sampled": len(pairs),
        "with_props": 0, "no_props": 0,
        "artist_compared": 0, "artist_match": 0, "artist_script_only": 0, "artist_miss": 0,
        "album_compared": 0, "album_match": 0, "album_script_only": 0, "album_miss": 0,
        "title_compared": 0, "title_match": 0, "title_miss": 0,
        "sources": {},
        "wrong": [],
    }
    for p in pairs:
        props = {x.get("field"): x for x in (p.get("props") or [])}
        if props:
            stat["with_props"] += 1
        else:
            stat["no_props"] += 1
        for x in p.get("props") or []:
            src = str(x.get("source") or "?")
            stat["sources"][src] = stat["sources"].get(src, 0) + 1
        for field, truth in (("artist", p.get("truth_artist")), ("album", p.get("truth_album"))):
            if not truth:
                continue
            x = props.get(field)
            if not x or not x.get("to"):
                stat[f"{field}_miss"] += 1
                continue
            got = str(x.get("to"))
            stat[f"{field}_compared"] += 1
            raw_eq = norm(got) == norm(truth)
            simp_eq = norm(to_simplified(got)) == norm(to_simplified(truth))
            if raw_eq:
                stat[f"{field}_match"] += 1
            elif simp_eq:
                stat[f"{field}_script_only"] += 1
                stat[f"{field}_match"] += 1
            elif len(stat["wrong"]) < 12:
                stat["wrong"].append({"field": field, "truth": truth, "got": got,
                                      "source": x.get("source"), "score": p.get("score")})
        if "title" in props:
            stat["title_compared"] += 1

    def pct(a, b):
        return f"{a * 100.0 / b:.1f}%" if b else "—"

    print()
    print(f"有建议 {stat['with_props']} / 无建议 {stat['no_props']}"
          f"（无建议 = 在线源没命中或不可用）")
    print()
    print(f"{'字段':6s} {'可对比':>6s} {'一致':>6s} {'一致率':>7s} {'仅简繁不同':>10s} {'未产出':>6s}")
    for f in ("artist", "album"):
        c, m = stat[f"{f}_compared"], stat[f"{f}_match"]
        print(f"{f:6s} {c:6d} {m:6d} {pct(m, c):>7s} {stat[f'{f}_script_only']:10d} {stat[f'{f}_miss']:6d}")
    print()
    print("建议字段来源分布:", stat["sources"])
    if stat["wrong"]:
        print()
        print("不一致样例：")
        for e in stat["wrong"]:
            print(f"  {e['field']:6s} 真值={e['truth']!r:30s} 建议={e['got']!r:30s} "
                  f"来源={e['source']} 分={e['score']}")
    with open(r"D:\workspace\music-tagger\target\nas-accuracy-verdict.json", "w", encoding="utf-8") as f:
        json.dump(stat, f, ensure_ascii=False, indent=2)


if __name__ == "__main__":
    main()
