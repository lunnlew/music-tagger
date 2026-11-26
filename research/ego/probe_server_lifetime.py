"""定位：扫描+补标签过程中服务端进程/端口为何消失。每 5 秒探一次进程与端口。"""
import io
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

BIN = r"D:\workspace\music-tagger\target\release\mt-server.exe"
ROOT = r"D:\workspace\music-tagger\target"
DATA = os.path.join(ROOT, "probe-scan")
MUSIC = r"\\192.168.3.10\usbshare1\backup-20261121\music\TFBOYS"
PORT = 8671


def api(path, body=None, method="GET"):
    url = f"http://127.0.0.1:{PORT}{path}"
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", f"http://127.0.0.1:{PORT}")
    with urllib.request.urlopen(req, timeout=10) as r:
        raw = r.read().decode()
    return json.loads(raw) if raw.strip().startswith(("{", "[")) else raw


shutil.rmtree(DATA, ignore_errors=True)
os.makedirs(DATA, exist_ok=True)
log = open(os.path.join(DATA, "server.log"), "w", encoding="utf-8")
env = dict(os.environ, RUST_LOG="warn")
proc = subprocess.Popen(
    [BIN, "--bind", f"127.0.0.1:{PORT}", "--data", DATA, "--music", MUSIC,
     "--read-only", "--dist", os.path.join(ROOT, "..", "web", "dist")],
    stdout=log, stderr=subprocess.STDOUT, env=env)

time.sleep(6)
lib = api("/api/libraries", {"name": "探针", "base_dir": MUSIC}, "POST")
job = api("/api/scan", {"library_id": lib["id"]}, "POST")
print("扫描已触发 job", job.get("job_id"), flush=True)

t0 = time.time()
while time.time() - t0 < 150:
    time.sleep(5)
    alive = proc.poll() is None
    try:
        h = api("/healthz")
        ok = h.get("ok")
    except Exception as e:
        ok = f"ERR {type(e).__name__}"
    print(f"  {int(time.time()-t0):3d}s 进程存活={alive} healthz={ok}", flush=True)
    if not alive:
        print(f"  进程已退出，退出码 {proc.returncode}", flush=True)
        break

if proc.poll() is None:
    proc.terminate()
log.close()
print("\n=== 日志最后 12 行 ===", flush=True)
with open(os.path.join(DATA, "server.log"), encoding="utf-8", errors="replace") as f:
    for line in f.read().splitlines()[-12:]:
        print(line[:200])
