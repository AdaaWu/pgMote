#!/usr/bin/env python3
"""檢查每條路由都寫進權限表，也沒有多餘的列；有問題時結束碼為 1

  scripts/perm_check.py          只列問題
  scripts/perm_check.py --list   另外印出每條路由需要的權限
"""
import os
import re
import sys

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "crates/server/src")
METHODS = "GET|POST|PUT|DELETE"
# 不用登入就能呼叫，由登入檢查處理
PUBLIC = {("GET", "/health"), ("GET", "/auth/state"), ("POST", "/auth/setup"), ("POST", "/auth/login"), ("POST", "/auth/mfa"), ("POST", "/auth/mfa/send"),
          ("GET", "/auth/providers"), ("GET", "/auth/oidc/start"), ("GET", "/auth/oidc/callback"), ("POST", "/auth/ldap"),
          ("GET", "/auth/proxy")}


def read(name):
    with open(os.path.join(SRC, name), encoding="utf-8") as f:
        return f.read()


def routes(text):
    found = set()
    for m in re.finditer(r'\.route\(\s*"([^"]+)",', text):
        depth, end = 1, m.end()
        while depth:
            depth += {"(": 1, ")": -1}.get(text[end], 0)
            end += 1
        found |= {(verb.upper(), m[1]) for verb in re.findall(r"\b(get|post|put|delete)\(", text[m.end() : end])}
    return found


def table(text):
    rules = [(m.start(), m[1] or "登入") for m in re.finditer(r"=>\s*\{?\s*(?:Login|Needs\((\w+)\))", text)]
    found = {}
    for m in re.finditer(rf'\(((?:"(?:{METHODS})"(?: \| )?)+), ((?:"/[^"]+"(?: \| )?)+)\)', text):
        rule = next(name for at, name in rules if at > m.start())
        for method in re.findall(r'"(\w+)"', m[1]):
            for path in re.findall(r'"(/[^"]+)"', m[2]):
                found[method, path] = rule
    return found


def main():
    have, listed = routes(read("lib.rs")) - PUBLIC, table(read("permissions.rs"))
    if "--list" in sys.argv:
        for (method, path), rule in sorted(listed.items(), key=lambda item: (item[1], item[0][1])):
            print(f"{rule:18} {method:6} {path}")
    problems = [f"權限表漏列：{m} {p}" for m, p in sorted(have - set(listed))]
    problems += [f"權限表多餘：{m} {p}" for m, p in sorted(set(listed) - have)]
    print("\n".join(problems) or f"通過：{len(have)} 條路由都有權限規則")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
