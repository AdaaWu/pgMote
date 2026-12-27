#!/usr/bin/env python3
"""檢查映像檔裡的備份、還原與終端機能用；發行流程在推送前執行

用法：DB_PASSWORD=… image-check.py <網址> <設定碼> <資料庫主機[:埠]> <資料庫>
"""
import http.cookiejar
import json
import os
import ssl
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

base, setup_code, server, database = sys.argv[1:5]
host, _, port = server.partition(":")
password = os.environ["DB_PASSWORD"]
# 映像檔第一次啟動用自簽憑證，這裡只連本機
trust = ssl.create_default_context()
trust.check_hostname, trust.verify_mode = False, ssl.CERT_NONE
opener = urllib.request.build_opener(
    urllib.request.HTTPSHandler(context=trust), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
)


def call(method, path, body=None):
    data = None if method == "GET" else json.dumps(body or {}).encode()
    headers = {"Origin": base, "Content-Type": "application/json"}
    try:
        with opener.open(urllib.request.Request(f"{base}/api{path}", data, headers, method=method), timeout=60) as reply:
            return json.loads(reply.read() or b"null")
    except urllib.error.HTTPError as error:
        sys.exit(f"{method} {path} 回 {error.code}：{error.read().decode()}")


def finish(job):
    for _ in range(300):
        found = call("GET", f"/jobs/{job['id']}")
        if found["job"]["status"] != "running":
            break
        time.sleep(0.2)
    if found["job"]["status"] != "succeeded":
        sys.exit("\n".join([job["title"], *found["output"]]))
    print("完成：", job["title"])


call("POST", "/auth/setup", {"setup_code": setup_code, "password": os.urandom(16).hex()})
for tool in call("GET", "/tools")["items"]:
    print(tool["name"], tool["version"], tool["path"])
    if not tool["version"] or tool["outdated"]:
        sys.exit(f"{tool['name']} 不能用")

connection = {
    "name": "check", "host": host, "port": int(port or 5432), "database": database, "username": "postgres",
    "password_mode": "stored", "password": password, "passfile_path": None,
    "ssl_mode": "disable", "ssl_root_cert": None, "ssl_client_cert": None, "ssl_client_key": None,
}
link = call("POST", "/links", {"connection_id": call("POST", "/connections", connection)["id"]})["id"]
for kind, options in {"custom": {}, "directory": {"jobs": 2}, "plain": {}}.items():
    before = {item["name"] for item in call("GET", "/backups")["items"]}
    finish(call("POST", f"/links/{link}/backup", {"scope": "database", "database": database, "format": kind, **options}))
    name = next(item["name"] for item in call("GET", "/backups")["items"] if item["name"] not in before)
    target = f"{database}_{kind}"
    finish(call("POST", f"/links/{link}/restore", {"file": f"backups/{name}", "database": target, "single_transaction": True}))

terminal = call("POST", f"/links/{link}/terminals", {"database": database})["id"]
call("POST", f"/terminals/{terminal}/input", {"line": "select 6 * 7 as answer;"})
seen, after = "", 0
for _ in range(50):
    output = call("GET", f"/terminals/{terminal}/output?after={after}")
    seen, after = seen + output["data"], output["next"]
    if "42" in seen:
        break
    time.sleep(0.2)
call("DELETE", f"/terminals/{terminal}")
if "42" not in seen:
    sys.exit(f"終端機沒有回應：{seen}")
print("完成：終端機")
