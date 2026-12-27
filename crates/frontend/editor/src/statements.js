// 語法樹只看分號；本體裡有分號的語句在這裡合併回一段

const MASKED = new Set(["String", "LineComment", "BlockComment", "QuotedIdentifier"]);
const TOP = /^(?:CREATE|ALTER|DROP|GRANT|REVOKE|COMMENT|EXEC)\b/i;
const CREATE = /^CREATE\s+(?:OR\s+REPLACE\s+)?(FUNCTION|PROCEDURE|PACKAGE|TRIGGER)\b/i;
const NAMED = /\b(?:PACKAGE(?:\s+BODY)?|TRIGGER)\s+(?:(?:"(?:[^"]|"")+"|[\w$]+)\s*\.\s*)?("(?:[^"]|"")+"|[\w$]+)/i;
const TRANSACTION = /^BEGIN\s*(?:;|$|(?:WORK|TRANSACTION|ISOLATION|READ|NOT|DEFERRABLE)\b)/i;
const ATOMIC_WORDS = /\b(?:BEGIN\s+ATOMIC|CASE|END)\b/gi;
const BLOCK_WORDS = /\bEND\s+(?:IF|LOOP|CASE)\b|\b(?:BEGIN|IF|LOOP|CASE|END)\b/gi;

/** 把字串、註解與加引號的名稱遮掉，長度不變 */
function masked(state, tree, { from, to }) {
  let text = state.sliceDoc(from, to);
  tree.iterate({
    from,
    to,
    enter(node) {
      if (!MASKED.has(node.name)) return;
      const [start, end] = [Math.max(node.from, from) - from, Math.min(node.to, to) - from];
      text = text.slice(0, start) + (node.name.endsWith("Comment") ? " " : "'").repeat(end - start) + text.slice(end);
    },
  });
  return text;
}

/** 開頭與 END 配對到齊的那一段；配不齊就不合併 */
function closing(texts, at, words) {
  let depth = 0;
  for (let index = at; index < texts.length; index += 1) {
    for (const [word] of texts.text(index).matchAll(words)) {
      if (/^END/i.test(word)) {
        if (depth === 0) return at;
        depth -= 1;
        if (depth === 0) return index;
      } else depth += 1;
    }
  }
  return at;
}

/** 到「END 名稱」或下一個最外層語句為止 */
function named(state, pieces, texts, at) {
  const name = NAMED.exec(state.sliceDoc(pieces[at].from, pieces[at].to))?.[1];
  const end = name && new RegExp(`\\bEND\\s+${name.replace(/[$.*+?^{}()|[\]\\]/g, "\\$&")}\\s*;?\\s*$`, "i");
  for (let index = at; index < pieces.length; index += 1) {
    if (index > at && TOP.test(texts.text(index))) return index - 1;
    if (end?.test(state.sliceDoc(pieces[index].from, pieces[index].to))) return index;
  }
  return pieces.length - 1;
}

function last(state, pieces, texts, at) {
  const raw = state.sliceDoc(pieces[at].from, pieces[at].to);
  if (!/^(?:CREATE|BEGIN|DECLARE)\b/i.test(raw)) return at;
  const text = texts.text(at);
  const kind = CREATE.exec(text)?.[1].toUpperCase();
  if (kind === "PACKAGE" || (kind === "TRIGGER" && /\bCOMPOUND\s+TRIGGER\b/i.test(text))) return named(state, pieces, texts, at);
  if (kind === "FUNCTION" || kind === "PROCEDURE") {
    if (/\bBEGIN\s+ATOMIC\b/i.test(text)) return closing(texts, at, ATOMIC_WORDS);
    // EDB 的寫法：本體不放在字串裡
    const spl = /\b(?:AS|IS)\b/i.test(text) && !/\b(?:AS|IS)\s*'|\bRETURNS\b/i.test(text);
    return spl ? closing(texts, at, BLOCK_WORDS) : at;
  }
  const block = /^BEGIN\b/i.test(text) ? !TRANSACTION.test(text) : /^DECLARE\b/i.test(text) && !/\bCURSOR\b[^;]*\bFOR\b/i.test(text);
  return block ? closing(texts, at, BLOCK_WORDS) : at;
}

/** 全文的語句範圍，依序排列，不含空的語句 */
export function statements(state, tree) {
  const pieces = [];
  for (let node = tree.topNode.firstChild; node; node = node.nextSibling) {
    if (node.name !== "Statement") continue;
    if (!state.sliceDoc(node.from, node.to).replace(/;/g, "").trim()) continue;
    pieces.push({ from: node.from, to: node.to });
  }
  const known = new Map();
  const texts = {
    length: pieces.length,
    text(index) {
      if (!known.has(index)) known.set(index, masked(state, tree, pieces[index]));
      return known.get(index);
    },
  };
  const found = [];
  for (let at = 0; at < pieces.length; at += 1) {
    const end = last(state, pieces, texts, at);
    found.push({ from: pieces[at].from, to: pieces[end].to });
    at = end;
  }
  return found;
}
