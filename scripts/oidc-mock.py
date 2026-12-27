#!/usr/bin/env python3
"""驗收外部登入用的假身分提供者，只監聽本機；簽章用 openssl

  python3 -I scripts/oidc-mock.py <埠號> <放金鑰的資料夾>

設定檔填 issuer = "http://127.0.0.1:<埠號>"、client_id = "pgmote"、用戶端密碼 "mock-client-secret"。
POST /control 決定下一次登入的人與要故意做錯的事：
  {"claims": {"sub": "u1", "name": "Alice", "groups": ["dba"]}, "fault": "expired", "alg": "ES256", "rotate": true}
"""
import base64
import hashlib
import hmac
import json
import pathlib
import re
import secrets
import subprocess
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, KEYS = int(sys.argv[1]), pathlib.Path(sys.argv[2])
ISSUER = f"http://127.0.0.1:{PORT}"
CLIENT, SECRET = "pgmote", "mock-client-secret"
KINDS = {
    "RS256": ["-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"],
    "ES256": ["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256"],
    "ES384": ["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-384"],
    "EdDSA": ["-algorithm", "ED25519"],
}
KEYS.mkdir(parents=True, exist_ok=True)
control = {"claims": {"sub": "u1", "preferred_username": "alice", "name": "Alice"}, "fault": "", "alg": "RS256"}
serial = 1
codes, calls = {}, []


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, capture_output=True, check=True).stdout


def key_file(alg):
    path = KEYS / f"{alg}-{serial}.pem"
    if not path.exists():
        path.write_bytes(openssl("genpkey", *KINDS[alg]))
    return path


def jwk(alg):
    der = openssl("pkey", "-in", str(key_file(alg)), "-pubout", "-outform", "DER")
    base = {"kid": f"{alg}-{serial}", "use": "sig", "alg": alg}
    if alg == "RS256":
        modulus = openssl("rsa", "-in", str(key_file(alg)), "-noout", "-modulus").decode().split("=")[1].strip()
        return base | {"kty": "RSA", "n": b64(bytes.fromhex(modulus)), "e": "AQAB"}
    if alg == "EdDSA":
        return base | {"kty": "OKP", "crv": "Ed25519", "x": b64(der[-32:])}
    size = 32 if alg == "ES256" else 48
    return base | {"kty": "EC", "crv": "P-256" if size == 32 else "P-384", "x": b64(der[-2 * size : -size]), "y": b64(der[-size:])}


def raw_signature(der, size):
    """ECDSA 的 DER 簽章換成固定長度的兩個整數"""
    at, out = 4 if der[1] & 0x80 == 0 else 5, b""
    at -= 2
    for _ in range(2):
        length = der[at + 1]
        out += der[at + 2 : at + 2 + length].lstrip(b"\0").rjust(size, b"\0")
        at += 2 + length
    return out


def sign(alg, message):
    path = str(key_file(alg))
    if alg == "RS256":
        return openssl("dgst", "-sha256", "-sign", path, data=message)
    if alg == "EdDSA":
        temp = KEYS / "message"
        temp.write_bytes(message)
        return openssl("pkeyutl", "-sign", "-rawin", "-inkey", path, "-in", str(temp))
    digest, size = ("-sha256", 32) if alg == "ES256" else ("-sha384", 48)
    return raw_signature(openssl("dgst", digest, "-sign", path, data=message), size)


def id_token(nonce):
    fault, alg = control["fault"], control["alg"]
    now = int(time.time())
    claims = {"iss": ISSUER, "aud": CLIENT, "iat": now, "exp": now + 300, "nonce": nonce} | control["claims"]
    claims |= {
        "issuer": {"iss": "http://127.0.0.1:1"},
        "audience": {"aud": "someone-else"},
        "many": {"aud": [CLIENT, "someone-else"], "azp": "someone-else"},
        "expired": {"exp": now - 61},
        "early": {"nbf": now + 120},
        "nonce": {"nonce": "x" * 43},
    }.get(fault, {})
    header = {"typ": "JWT", "alg": alg, "kid": f"{alg}-{serial}"}
    if fault == "none":
        header["alg"] = "none"
    if fault == "hmac":
        header["alg"] = "HS256"
    if fault == "unknown_key":
        header["kid"] = "nobody"
    message = f"{b64(json.dumps(header).encode())}.{b64(json.dumps(claims).encode())}"
    if fault == "none":
        return message + "."
    if fault == "hmac":
        # 拿公鑰當成 HMAC 的金鑰，是常見的演算法混淆攻擊
        return f"{message}.{b64(hmac.new(jwk('RS256')['n'].encode(), message.encode(), hashlib.sha256).digest())}"
    signature = sign(alg, message.encode())
    if fault == "tampered":
        head, body = message.split(".")
        other = json.loads(base64.urlsafe_b64decode(body + "==")) | {"sub": "admin"}
        message = f"{head}.{b64(json.dumps(other).encode())}"
    return f"{message}.{b64(signature)}"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, status=200, headers=()):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        return self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        calls.append(url.path)
        if url.path == "/calls":
            self.reply(calls)
        elif control["fault"] == "down":
            self.reply({"error": "down"}, 503)
        elif url.path == "/.well-known/openid-configuration":
            methods = ["client_secret_post"] if control["fault"] == "post" else ["client_secret_basic"]
            self.reply({"issuer": ISSUER, "authorization_endpoint": ISSUER + "/authorize", "token_endpoint": ISSUER + "/token",
                        "jwks_uri": ISSUER + "/keys", "token_endpoint_auth_methods_supported": methods})
        elif url.path == "/keys":
            self.reply({"keys": [jwk(alg) for alg in KINDS] + [{"kty": "oct", "k": "AAAA", "kid": "secret"}]})
        elif url.path == "/authorize":
            wanted = {"response_type": "code", "client_id": CLIENT, "code_challenge_method": "S256"}
            wrong = [name for name, value in wanted.items() if query.get(name) != value]
            if wrong or "openid" not in query.get("scope", "").split() or len(query.get("code_challenge", "")) != 43:
                return self.reply({"error": "invalid_request", "wrong": wrong}, 400)
            back = {"state": query["state"], "iss": ISSUER}
            if control["fault"] == "denied":
                back["error"] = "access_denied"
            else:
                code = secrets.token_urlsafe(24)
                codes[code] = query
                back["code"] = code
            self.reply({}, 302, [("Location", query["redirect_uri"] + "?" + urllib.parse.urlencode(back))])
        else:
            self.reply({"error": "not_found"}, 404)

    def do_POST(self):
        global serial
        text = self.body()
        if self.path == "/control":
            change = json.loads(text)
            serial += bool(change.pop("rotate", False))
            control.update({"fault": "", "alg": "RS256"} | change)
            return self.reply(control)
        calls.append(self.path)
        form = dict(urllib.parse.parse_qsl(text))
        basic = base64.b64decode(re.sub("^Basic ", "", self.headers.get("Authorization", ""))).decode()
        given = basic or f"{form.get('client_id')}:{form.get('client_secret')}"
        if given != f"{CLIENT}:{SECRET}" or (control["fault"] == "post" and basic):
            return self.reply({"error": "invalid_client"}, 401)
        query = codes.pop(form.get("code"), None)
        challenge = b64(hashlib.sha256(form.get("code_verifier", "").encode()).digest())
        if not query or query["redirect_uri"] != form.get("redirect_uri") or query["code_challenge"] != challenge:
            return self.reply({"error": "invalid_grant"}, 400)
        self.reply({"access_token": secrets.token_urlsafe(16), "token_type": "Bearer", "id_token": id_token(query["nonce"])})


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
