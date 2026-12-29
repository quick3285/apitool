#!/usr/bin/env python3
"""本地 mock HTTP 服务，仅供 examples/demo 端到端测试使用。"""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

PORT = 18765

class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass  # 静默

    def _body(self):
        n = int(self.headers.get("Content-Length", "0") or 0)
        return self.rfile.read(n).decode() if n else ""

    def respond(self, status, obj, extra_headers=None):
        data = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Request-Id", "req-abc123")
        for k, v in (extra_headers or {}).items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        u = urlparse(self.path)
        q = parse_qs(u.query)
        if u.path == "/v1/health":
            self.respond(200, {"code": 0, "msg": "ok", "data": {"count": 3}})
        elif u.path == "/v1/users":
            self.respond(200, {
                "code": 0,
                "data": {"items": [{"id": 1, "name": "张三"}, {"id": 2, "name": "李四"}],
                         "page": int(q.get("page", ["1"])[0])}
            })
        else:
            self.respond(404, {"code": 404, "msg": "not found"})

    def do_POST(self):
        u = urlparse(self.path)
        raw = self._body()
        if u.path == "/v1/auth/login":
            try:
                payload = json.loads(raw) if raw else {}
            except Exception:
                payload = {}
            self.respond(200, {
                "code": 0,
                "msg": "login ok",
                "data": {"token": "TOKEN_FROM_SERVER", "user": payload.get("username", "anon")}
            })
        elif u.path == "/v1/orders":
            self.respond(201, {"code": 0, "data": {"order_id": "OD123456", "echo": raw}})
        else:
            self.respond(404, {"code": 404, "msg": "not found"})

if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
