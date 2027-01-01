"""MIME 与 SPA 兜底验证（可指定端口）。"""
import io
import os
import sys
import urllib.error
import urllib.request

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

PORT = sys.argv[1] if len(sys.argv) > 1 else "8690"
BASE = f"http://127.0.0.1:{PORT}"
NAV = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"

# 资源名带内容哈希，别写死：从前端产物目录里自动发现
DIST_ASSETS = r"<LOCAL_WORK>\music-tagger\web\dist\assets"
js = css = None
if os.path.isdir(DIST_ASSETS):
    for name in sorted(os.listdir(DIST_ASSETS)):
        if name.endswith(".js") and js is None:
            js = name
        elif name.endswith(".css") and css is None:
            css = name

cases = ["/", "/library", "/settings", "/gaps", "/organize"]
if js:
    cases.append(f"/assets/{js}")
if css:
    cases.append(f"/assets/{css}")
cases.append("/api/nope")

expect = {
    "/": "text/html",
    "/library": "text/html",
    "/settings": "text/html",
    "/gaps": "text/html",
    "/organize": "text/html",
}
if js:
    expect[f"/assets/{js}"] = "javascript"
if css:
    expect[f"/assets/{css}"] = "text/css"
expect["/api/nope"] = "404json"

print(f"{'path':38s} {'status':>6s}  Content-Type")
print("-" * 82)
bad = []
for path in cases:
    want = expect.get(path, "")
    req = urllib.request.Request(BASE + path, headers={"Accept": NAV})
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            ct = r.headers.get("Content-Type") or ""
            body = r.read(64)
            print(f"{path:38s} {r.status:6d}  {ct}")
            if want == "text/html":
                if not ct.startswith("text/html"):
                    bad.append((path, f"期望 text/html，实际 {ct}"))
                if not body.lstrip().startswith(b"<!DOCTYPE") and not body.lstrip().startswith(b"<html"):
                    bad.append((path, "body 不是 html"))
            elif want == "javascript" and "javascript" not in ct:
                bad.append((path, f"期望 javascript，实际 {ct}"))
            elif want == "text/css" and "text/css" not in ct:
                bad.append((path, f"期望 text/css，实际 {ct}"))
    except urllib.error.HTTPError as e:
        ct = e.headers.get("Content-Type") or ""
        print(f"{path:38s} {e.code:6d}  {ct}")
        if want == "404json":
            if e.code != 404 or "json" not in ct:
                bad.append((path, f"期望 404 + json，实际 {e.code} {ct}"))
        else:
            bad.append((path, f"HTTP {e.code}"))
    except Exception as e:
        print(f"{path:38s} {'ERR':>6s}  {e}")
        bad.append((path, str(e)))

print()
print("结论:", "全部正确" if not bad else f"有问题: {bad}")
sys.exit(0 if not bad else 1)
