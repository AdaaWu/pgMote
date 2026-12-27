#!/usr/bin/env python3
"""假的 AI 服務，給本機驗收用：把收到的請求寫進檔案，依問題回固定內容

用法：scripts/ai-mock.py <埠> <紀錄檔>，再把設定檔的 [ai] base_url 設成 http://127.0.0.1:<埠>
模型名稱帶 mock-401、mock-402、mock-404、mock-429、mock-529、mock-302、mock-text、mock-refusal、mock-max、
mock-schema、mock-slow、mock-big、mock-echo 時模擬對應的情況
"""

import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = sys.argv[2]
SQL = "SELECT schemaname, count(*) AS tables FROM pg_catalog.pg_tables GROUP BY schemaname ORDER BY 1"


def answer(system, question):
    if "write PostgreSQL queries" in system:
        if "刪" in question:
            return {"sql": None, "explanation": "這個問題要求改資料，只能產生查詢。"}
        return {"sql": SQL, "explanation": "依 schema 計算資料表數。<script>window.hacked = 1</script>"}
    return {
        "summary": "整體狀況尚可，有兩項需要處理。<img src=x onerror='window.hacked = 1'>",
        "findings": [
            {"severity": "low", "title": "統計資料較舊", "detail": "上次 ANALYZE 距今較久。", "sql": None},
            {"severity": "high", "title": "缺少索引", "detail": "訂單表的外鍵沒有索引，每次都整張掃過。",
             "sql": "CREATE INDEX CONCURRENTLY ON shop.orders (customer_id)"},
        ],
    }


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def send(self, status, body, **headers):
        data = body if isinstance(body, bytes) else json.dumps(body, ensure_ascii=False).encode()
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, value)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["content-length"]))
        body = json.loads(raw)
        with open(LOG, "a", encoding="utf-8") as log:
            log.write(json.dumps({"path": self.path, "headers": dict(self.headers), "body": body}, ensure_ascii=False) + "\n")
        model, key = body["model"], self.headers.get("x-api-key", "")
        case = model.partition("mock-")[2]
        if case.isdigit() and case.startswith(("4", "5")):
            error = {"type": "mock_error", "message": f"mock failure for key {key}"}
            return self.send(int(case), {"type": "error", "error": error})
        if case == "302":
            return self.send(302, b"", location="http://127.0.0.1:1/stolen")
        if case == "text":
            return self.send(200, b"<html>not json</html>")
        if case == "big":
            return self.send(200, b" " * (2 << 20))
        if case == "slow":
            time.sleep(200)
        reply = answer(body["system"], body["messages"][0]["content"][1]["text"])
        text = json.dumps(reply, ensure_ascii=False)
        stop = {"refusal": "refusal", "max": "max_tokens", "schema": "schema_enforcement_failed"}.get(case, "end_turn")
        content = [{"type": "thinking", "thinking": "", "signature": "x"}, {"type": "text", "text": text}]
        self.send(200, {"id": "msg_mock", "type": "message", "role": "assistant", "model": model, "content": content,
                        "stop_reason": stop, "usage": {"input_tokens": 1, "output_tokens": 1}})


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
