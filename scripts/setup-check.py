#!/usr/bin/env python3
"""照設定精靈從頭設定一次，再檢查登入、連線與開機自動執行

  DB_PASSWORD=... setup-check.py --port 5432 pgmote
  DB_PASSWORD=... setup-check.py --host db --wizard-only docker run -it ... pgmote:check

只在全新的環境執行：會設定目前使用者的管理員與開機自動執行，檢查完只關掉自動執行。
"""
import argparse
import http.cookiejar
import json
import os
import pty
import select
import signal
import subprocess
import sys
import time
import urllib.request


class Terminal:
    """在虛擬終端機裡執行指令"""

    def __init__(self, *command):
        self.seen, self.at = "", 0
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvp(command[0], command)

    def read(self, seconds):
        if not select.select([self.fd], [], [], seconds)[0]:
            return False
        try:
            data = os.read(self.fd, 65536)
        except OSError:
            return False
        self.seen += data.decode("utf-8", "replace")
        return bool(data)

    def expect(self, text, seconds=60):
        """等到畫面出現文字"""
        end = time.monotonic() + seconds
        while text not in self.seen[self.at:]:
            if time.monotonic() > end or not (self.read(1) or self.alive()):
                sys.exit(f"沒有等到「{text}」，畫面是：\n{self.seen}")
        self.at = self.seen.index(text, self.at) + len(text)

    def answer(self, prompt, text, seconds=60):
        self.expect(prompt, seconds)
        os.write(self.fd, (text + "\n").encode())

    def alive(self):
        return os.waitid(os.P_PID, self.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is None

    def finish(self):
        while self.read(5):
            pass
        return os.waitstatus_to_exitcode(os.waitpid(self.pid, 0)[1])


def passed(name, ok):
    print(("✓ " if ok else "✗ ") + name)
    if not ok:
        sys.exit(1)


def wait(check, seconds=60):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            if check():
                return True
        except OSError:
            pass
        time.sleep(1)
    return False


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", default="127.0.0.1", help="資料庫主機")
    parser.add_argument("--port", default="5432", help="資料庫埠號")
    parser.add_argument("--url", default="http://127.0.0.1:8432", help="pgMote 的網址")
    parser.add_argument("--wizard-only", action="store_true", help="不支援開機自動執行的環境")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="執行 pgmote 的指令")
    given = parser.parse_args()
    base, command, name = given.url, given.command, f"postgres@{given.host}"
    db_password, admin_password = os.environ.pop("DB_PASSWORD"), "pgMote-" + os.urandom(9).hex()

    wizard = Terminal(*command, "setup")
    wizard.answer("語言 / Language", "1")
    wizard.answer("密碼: ", admin_password)
    wizard.answer("再輸入一次: ", admin_password)
    wizard.answer("主機 [localhost]: ", given.host)
    wizard.answer("埠號 [5432]: ", given.port)
    wizard.answer("資料庫 [postgres]: ", "")
    wizard.answer("使用者 [postgres]: ", "")
    wizard.answer("每次連線再問）: ", db_password)
    wizard.expect("連線成功：PostgreSQL")
    wizard.answer(f"連線名稱 [{name}]: ", "")
    if given.wizard_only:
        wizard.expect("不支援開機自動執行")
    else:
        wizard.answer("要在開機後自動執行 pgMote 嗎？", "")
        wizard.expect("已在背景啟動")
    wizard.expect("設定完成")
    passed("精靈從頭到尾完成", wizard.finish() == 0)
    passed("密碼沒有顯示在畫面上", admin_password not in wizard.seen and db_password not in wizard.seen)
    if given.wizard_only:
        return

    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def call(path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(base + path, data, {"Origin": base, "Content-Type": "application/json"})
        with opener.open(request, timeout=30) as response:
            return json.loads(response.read() or "null")

    with opener.open(base + "/", timeout=30) as page:
        passed("網頁有內容", b"pgmote-frontend" in page.read())
    call("/api/auth/login", {"username": "admin", "password": admin_password})
    connections = call("/api/connections")["items"]
    passed("登入後看得到精靈建立的連線", [c["name"] for c in connections] == [name])
    passed("用存好的密碼連得上", call("/api/connections/test", {"connection_id": connections[0]["id"]})["ok"])

    def pid():
        found = subprocess.run(["pgrep", "-xu", str(os.getuid()), "pgmote"], stdout=subprocess.PIPE, text=True)
        return [int(line) for line in found.stdout.split() if int(line) != os.getpid()]

    before = pid()
    if len(before) == 1:
        os.kill(before[0], signal.SIGKILL)
        passed("被強制結束後自動重新啟動", wait(lambda: pid() not in ([], before) and call("/api/health")))
    else:
        print(f"- 有 {len(before)} 個 pgmote 在執行，略過重新啟動的檢查")

    status = subprocess.run([*command, "autostart", "off"], stdout=subprocess.PIPE, text=True)
    passed("關閉自動執行", status.returncode == 0)

    def stopped():
        try:
            return not call("/api/health")
        except OSError:
            return True

    passed("關閉後停止", wait(stopped))


if __name__ == "__main__":
    main()
