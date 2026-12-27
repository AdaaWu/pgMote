#!/usr/bin/env python3
"""多國語系檔的同步與檢查，鍵是程式裡的繁體中文原文

  scripts/i18n.py sync     依程式碼重排各語系檔：補上 zh-TW 的新鍵、移除沒用到的鍵
  scripts/i18n.py check    列出沒翻的鍵、佔位符不符、前端沒包 t 的字串；有問題時結束碼為 1
  scripts/i18n.py missing en   把缺的鍵印成 JSON，翻好值後用 merge 併回去
  scripts/i18n.py merge en 檔案.json
"""
import glob
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOCALES = f"{ROOT}/crates/frontend/i18n"
SOURCE = "zh-TW"
CJK = re.compile(r"[\u3001-\u303f\u4e00-\u9fff\uff00-\uffef]")
SLOT = re.compile(r"\{(\d+)\}")
# 只印在主機終端機、日誌或信裡的檔案
CLI_ONLY = {"main.rs", "lib.rs", "config.rs", "network.rs", "smtp.rs", "mail.rs", "storage.rs"}
ESCAPES = {"n": "\n", "t": "\t", '"': '"', "\\": "\\", "0": "\0", "r": "\r", "'": "'"}


def scan(text):
    """回傳字串字面值的範圍，以及把註解與字串內容遮掉的副本"""
    i, spans, mask = 0, [], list(text)

    def hide(a, b):
        for k in range(a, b):
            mask[k] = " " if text[k] != "\n" else "\n"

    while i < len(text):
        raw = re.compile(r'b?r(#*)"').match(text, i) if i == 0 or not re.match(r"\w", text[i - 1]) else None
        char = re.compile(r"'(\\u\{[0-9a-fA-F]+\}|\\.|[^\\'])'").match(text, i)
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = len(text) if j < 0 else j
            hide(i, j)
        elif raw:
            end = '"' + raw.group(1)
            j = text.index(end, raw.end()) + len(end)
            spans.append((i, j, text[raw.end() : j - len(end)], True))
            hide(i, j)
        elif text[i] == '"':
            j = i + 1
            while text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            j += 1
            spans.append((i, j, unescape(text[i + 1 : j - 1]), False))
            hide(i, j)
        elif char:
            j = char.end()
            hide(i, j)
        else:
            j = i + 1
        i = j
    return spans, "".join(mask)


def unescape(body):
    body = re.sub(r"\\\n\s*", "", body)
    body = re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m.group(1), 16)), body)
    return re.sub(r"\\(.)", lambda m: ESCAPES.get(m.group(1), m.group(1)), body)


def constants(mask):
    """const 與 static 的範圍；裡面的文字在顯示時才翻"""
    found = []
    for m in re.finditer(r"(?m)^\s*(?:pub(?:\([a-z]+\))? )?(?:const|static) [A-Z_0-9]+\s*:", mask):
        depth, i = 0, m.end()
        while not (mask[i] == ";" and depth == 0):
            depth += (mask[i] in "([{") - (mask[i] in ")]}")
            i += 1
        found.append((m.start(), i))
    return found


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def frontend(keys, loose):
    root = f"{ROOT}/crates/frontend/src"
    for path in sorted(glob.glob(f"{root}/**/*.rs", recursive=True)):
        name = os.path.relpath(path, root)
        if name in ("i18n.rs", "proto.rs"):
            continue
        text = read(path)
        spans, mask = scan(text)
        consts = constants(mask)
        for a, _, body, _ in spans:
            if not CJK.search(body):
                continue
            before = mask[:a]
            if re.search(r"(?<!\w)tf?\(\s*$", before) or any(x <= a < y for x, y in consts):
                keys.setdefault(body)
            elif not re.search(r"(?<!\w)expect\($", before):
                loose.append(f"{name}:{text.count(chr(10), 0, a) + 1} {body[:60]}")


def numbered(body):
    """把 format! 的佔位符換成 {0}、{1}"""
    order = {}

    def slot(m):
        if m.group(0) in ("{{", "}}"):
            return m.group(0)[0]
        name = m.group(1) or f"#{len(order)}"
        return "{%d}" % order.setdefault(name, len(order))

    return re.sub(r"\{\{|\}\}|\{([^{}]*)\}", slot, body)


def backend(keys):
    paths = [p for crate in ("shared", "server", "pg-core", "pg-ops") for p in glob.glob(f"{ROOT}/crates/{crate}/src/**/*.rs", recursive=True)]
    for path in sorted(paths):
        if "/server/" in path and os.path.basename(path) in CLI_ONLY:
            continue
        text = read(path)
        spans, mask = scan(text)
        for a, _, body, _ in spans:
            if not CJK.search(body) or re.search(r"(?:expect|e?println!|panic!|unreachable!)\($", mask[:a].rstrip()):
                continue
            body = numbered(body) if re.search(r"(?:format|write)!\([^()]*$", mask[:a]) else body
            if re.search(r"\b(SELECT|CASE)\b", body):
                # 查詢裡的狀態文字，畫面上用間隔點接在一起
                pieces = [p for q in re.findall(r"'([^']*)'", body) for p in q.split(" · ")]
            elif re.search(r"(?m)^-- ", body):
                pieces = [line for line in body.split("\n") if line.startswith("--")]
            else:
                pieces = [body]
            for piece in pieces:
                piece = piece.strip() if piece is not body else piece
                if CJK.search(piece):
                    keys.setdefault(piece)


def collect():
    keys, loose = {}, []
    frontend(keys, loose)
    backend(keys)
    return list(keys), loose


def codes():
    return [item["code"] for item in json.loads(read(f"{LOCALES}/index.json"))]


def load(code):
    path = f"{LOCALES}/{code}.json"
    return json.loads(read(path)) if os.path.exists(path) else {}


def save(code, texts):
    with open(f"{LOCALES}/{code}.json", "w", encoding="utf-8") as f:
        json.dump(texts, f, ensure_ascii=False, indent=2)
        f.write("\n")


def sync(keys):
    for code in codes():
        old = load(code)
        texts = {k: old.get(k, k if code == SOURCE else None) for k in keys}
        save(code, {k: v for k, v in texts.items() if v is not None})
        print(f"{code}: {sum(v is not None for v in texts.values())} / {len(keys)}")


def check(keys, loose):
    problems = [f"沒包 t：{item}" for item in loose]
    for code in codes():
        texts = load(code)
        problems += [f"{code} 沒翻：{k[:60]!r}" for k in keys if k not in texts]
        problems += [f"{code} 多餘：{k[:60]!r}" for k in texts if k not in set(keys)]
        problems += [f"{code} 佔位符不符：{k[:60]!r}" for k, v in texts.items() if set(SLOT.findall(k)) != set(SLOT.findall(v))]
    print("\n".join(problems[:200]) or f"通過：{len(keys)} 個鍵，{len(codes())} 個語系")
    if len(problems) > 200:
        print(f"…共 {len(problems)} 個問題")
    return 1 if problems else 0


def main():
    command, *rest = sys.argv[1:] or ["check"]
    keys, loose = collect()
    if command == "sync":
        sync(keys)
    elif command == "missing":
        texts = load(rest[0])
        print(json.dumps({k: "" for k in keys if k not in texts}, ensure_ascii=False, indent=2))
    elif command == "merge":
        texts = {**load(rest[0]), **{k: v for k, v in json.loads(read(rest[1])).items() if v}}
        save(rest[0], {k: texts[k] for k in keys if k in texts})
    elif command == "check":
        return check(keys, loose)
    else:
        print(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
