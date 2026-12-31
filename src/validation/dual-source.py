"""仅在本机模拟 GitHub 断开及慢速。备用端使用真实签名镜像。"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json, os, subprocess, threading, time

build = json.loads(Path("src/local-app/product.json").read_bytes())["build"]
package = Path(f"dist/WBR-Local-D{build}.zip")
if not package.is_file():
    raise FileNotFoundError(package)

class Primary(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/offline":
            self.close_connection = True
            return
        if self.path == "/timeout":
            time.sleep(12)
            return
        assert self.path == "/slow"
        path = package
        self.send_response(200)
        self.send_header("Content-Length", str(path.stat().st_size))
        self.end_headers()
        try:
            with path.open("rb") as src:
                while chunk := src.read(8192):
                    self.wfile.write(chunk)
                    time.sleep(.125)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            pass

with ThreadingHTTPServer(("127.0.0.1",0),Primary) as server:
    threading.Thread(target=server.serve_forever,daemon=True).start()
    subprocess.run(["cargo","test","--release","--locked","-p","wbr-local","mirror::tests::failover",
                    "--","--ignored","--nocapture"],check=True,
                   env=dict(os.environ,WBR_TEST_ORIGIN=f"http://127.0.0.1:{server.server_port}"))
    server.shutdown()
