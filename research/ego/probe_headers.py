"""检查已安装应用的关键响应头：导航请求会不会被当成下载、API 会不会被 SPA 兜底吃掉。"""
import io
import sys
import urllib.request

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

BASE = "http://127.0.0.1:18081"
NAV = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8"

cases = [
    ("/", NAV, "浏览器导航"),
    ("/", "*/*", "非浏览器"),
    ("/library", NAV, "SPA 路由导航"),
    ("/settings", NAV, "SPA 路由导航"),
    ("/api/tracks?limit=1", "*/*", "API"),
    ("/assets/index-DFcqvBfM.js", "*/*", "静态资源"),
]


def probe(path, accept, label):
    req = urllib.request.Request(BASE + path, headers={
        "Accept": accept,
        "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120 Safari/537.36",
    })
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            ct = r.headers.get("Content-Type")
            cd = r.headers.get("Content-Disposition")
            body = r.read(120)
            print(f"[{label}] {path}")
            print(f"    status={r.status}  Content-Type={ct}")
            print(f"    Content-Disposition={cd}")
            print(f"    前 80 字节: {body[:80]!r}")
    except Exception as e:
        print(f"[{label}] {path} => ERR {e}")


for c in cases:
    probe(*c)
    print()
