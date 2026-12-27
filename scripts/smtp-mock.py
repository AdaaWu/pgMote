#!/usr/bin/env python3
"""收信測試用的假郵件伺服器，只聽 127.0.0.1，收到的信印在終端機

  scripts/smtp-mock.py 1025                      不加密，設定檔用 security = "none"
  scripts/smtp-mock.py 1025 starttls 憑證 金鑰    也可以用 tls
"""
import base64
import email
import email.policy
import socketserver
import ssl
import sys
import threading


class Handler(socketserver.StreamRequestHandler):
    def say(self, *lines):
        self.wfile.write("".join(line + "\r\n" for line in lines).encode())

    def hear(self):
        line = self.rfile.readline().decode("utf-8", "replace").rstrip("\r\n")
        self.server.mock.commands.append(line)
        return line

    def secure(self):
        self.connection = self.server.mock.context.wrap_socket(self.connection, server_side=True)
        self.setup_files()

    def setup_files(self):
        self.rfile = self.connection.makefile("rb")
        self.wfile = self.connection.makefile("wb", buffering=0)

    def handle(self):
        try:
            self.talk()
        except (OSError, ValueError) as e:
            self.server.mock.commands.append(f"! {type(e).__name__}")

    def talk(self):
        mock, secured = self.server.mock, False
        if mock.mode == "tls":
            self.secure()
            secured = True
        if mock.fault == "silent":
            self.rfile.readline()
            return
        self.say("554 go away" if mock.fault == "greeting" else "220 mock ESMTP")
        recipients = []
        while True:
            line = self.hear()
            word = line.split(" ")[0].upper()
            if not line or word == "QUIT":
                return
            if word == "EHLO":
                offers = ["mock", "8BITMIME"]
                if mock.mode == "starttls" and not secured and mock.fault != "no-starttls":
                    offers.append("STARTTLS")
                if mock.login and (secured or mock.mode == "none"):
                    offers.append("AUTH " + mock.mechanisms)
                self.say(*[f"250-{offer}" for offer in offers], "250 SIZE 1000000")
            elif word == "STARTTLS" and mock.mode == "starttls" and mock.fault != "no-starttls":
                self.say("220 ready", *(["250 injected"] if mock.fault == "inject" else []))
                self.secure()
                secured = True
            elif word == "AUTH":
                self.auth(line)
            elif word == "MAIL":
                self.say("250 ok")
            elif word == "RCPT":
                refused = mock.fault == "recipient"
                recipients.append(line[8:].strip("<>"))
                self.say("550 no such user" if refused else "250 ok")
            elif word == "DATA":
                self.say("354 go")
                raw = b""
                while not raw.endswith(b"\r\n.\r\n"):
                    raw += self.rfile.readline()
                mock.receive(recipients, raw[:-3])
                self.say("452 disk full" if mock.fault == "data" else "250 queued")
            else:
                self.say("502 unknown command")

    def auth(self, line):
        mock, (_, mechanism, *rest) = self.server.mock, line.split(" ")
        if mechanism == "PLAIN":
            _, user, password = base64.b64decode(rest[0]).decode().split("\0")
        else:
            self.say("334 VXNlcm5hbWU6")
            user = base64.b64decode(self.hear()).decode()
            self.say("334 UGFzc3dvcmQ6")
            password = base64.b64decode(self.hear()).decode()
        self.say("235 ok" if (user, password) == mock.login else "535 bad credentials")


class Mock:
    def __init__(self, port, mode="none", cert=None, key=None, login=None, mechanisms="PLAIN LOGIN"):
        self.mode, self.login, self.mechanisms = mode, login, mechanisms
        self.fault, self.mails, self.commands = None, [], []
        if cert:
            self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.context.load_cert_chain(cert, key)
        socketserver.ThreadingTCPServer.allow_reuse_address = True
        self.server = socketserver.ThreadingTCPServer(("127.0.0.1", port), Handler)
        self.server.daemon_threads = True
        self.server.mock = self

    def start(self):
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def stop(self):
        self.server.shutdown()
        self.server.server_close()

    def receive(self, recipients, raw):
        self.mails.append((recipients, email.message_from_bytes(raw, policy=email.policy.default)))


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    mock = Mock(int(sys.argv[1]), *sys.argv[2:5])
    keep = mock.receive

    def show(recipients, raw):
        keep(recipients, raw)
        letter = mock.mails[-1][1]
        print(f"--- {letter['subject']} → {', '.join(recipients)}\n{letter.get_content()}", flush=True)

    mock.receive = show
    print(f"聽 127.0.0.1:{sys.argv[1]}，按 Ctrl+C 結束", flush=True)
    try:
        mock.server.serve_forever()
    except KeyboardInterrupt:
        pass
