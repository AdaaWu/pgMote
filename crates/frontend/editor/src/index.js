// pgMote 的 SQL 編輯器橋接：建立、銷毀、取文、設文、插入、取語句、標示位置、設定主題與補全清單
import { EditorState, Compartment } from "@codemirror/state";
import {
  EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter,
  drawSelection, highlightSpecialChars, rectangularSelection, placeholder,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab, toggleComment as toggleLines } from "@codemirror/commands";
import {
  syntaxHighlighting, HighlightStyle, bracketMatching, indentOnInput, ensureSyntaxTree, syntaxTree,
} from "@codemirror/language";
import { sql, PostgreSQL } from "@codemirror/lang-sql";
import { searchKeymap, highlightSelectionMatches, openSearchPanel } from "@codemirror/search";
import { autocompletion, completionKeymap, closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { tags as t } from "@lezer/highlight";

const views = new Map();
let nextId = 1;

// 文字停下來一會兒才回報，離開頁面前把還沒回報的補上
const pending = new Map();
function report(id, onChange) {
  const send = () => {
    pending.delete(id);
    const view = views.get(id);
    if (view) onChange(view.state.doc.toString());
  };
  clearTimeout(pending.get(id)?.timer);
  pending.set(id, { timer: setTimeout(send, 400), send });
}
window.addEventListener("pagehide", () => [...pending.values()].forEach((item) => item.send()));

// 顏色全部取樣式表變數，深淺色主題自動跟著換
const theme = EditorView.theme({
  "&": { height: "100%", color: "var(--text)", backgroundColor: "var(--field)", fontSize: "16px" },
  ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.55" },
  ".cm-content": { caretColor: "var(--accent)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
  "&.cm-focused": { outline: "none" },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, ::selection":
    { backgroundColor: "color-mix(in srgb, var(--accent) 38%, transparent)" },
  ".cm-gutters": { backgroundColor: "var(--field)", color: "var(--muted)", border: "none", borderRight: "1px solid var(--line)" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--surface-2) 45%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--surface-2)", color: "var(--text)" },
  ".cm-matchingBracket": { backgroundColor: "var(--accent-soft)", outline: "1px solid var(--accent)" },
  ".cm-selectionMatch": { backgroundColor: "var(--info-soft)" },
  ".cm-placeholder": { color: "var(--muted)" },
  ".cm-tooltip": { backgroundColor: "var(--surface)", border: "1px solid var(--line)", color: "var(--text)" },
  ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--accent-soft)", color: "var(--text)" },
  ".cm-panels": { backgroundColor: "var(--panel)", color: "var(--text)" },
  ".cm-textfield": { backgroundColor: "var(--field)", border: "1px solid var(--line-strong)", color: "var(--text)" },
  ".cm-button": { backgroundImage: "none", backgroundColor: "var(--surface)", border: "1px solid var(--line)", color: "var(--text)" },
  ".cm-searchMatch": { backgroundColor: "var(--info-soft)", outline: "1px solid var(--info)" },
  ".cm-error-mark": { textDecoration: "underline wavy var(--danger)", backgroundColor: "var(--danger-soft)" },
});

const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.modifier], color: "var(--accent)", fontWeight: "600" },
  { tag: [t.string, t.special(t.string)], color: "var(--info)" },
  { tag: [t.number, t.bool, t.null], color: "var(--warn)" },
  { tag: [t.lineComment, t.blockComment], color: "var(--muted)", fontStyle: "italic" },
  { tag: [t.typeName, t.standard(t.name)], color: "var(--info)" },
  { tag: t.special(t.name), color: "var(--text)" },
  { tag: t.operator, color: "var(--muted)" },
]);

function find(id) {
  const view = views.get(id);
  if (!view) throw new Error("editor not found");
  return view;
}

/** 建立編輯器，回傳識別碼 */
export function create(parent, doc, nonce, hint, onRun, onCancel, onShortcut, onChange) {
  const id = nextId++;
  const dark = new Compartment();
  const language = new Compartment();
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        EditorView.cspNonce.of(nonce),
        lineNumbers(), highlightActiveLineGutter(), highlightSpecialChars(), history(), drawSelection(),
        indentOnInput(), bracketMatching(), closeBrackets(), autocompletion(), rectangularSelection(),
        highlightActiveLine(), highlightSelectionMatches(), placeholder(hint),
        EditorView.updateListener.of((update) => { if (update.docChanged) report(id, onChange); }),
        language.of(sql({ dialect: PostgreSQL })), syntaxHighlighting(highlight), theme, dark.of([]),
        keymap.of([
          // macOS 的 Mod 是 ⌘，Ctrl 也要能用
          ...["Mod", "Ctrl"].flatMap((key) => [
            { key: `${key}-Enter`, run: () => { onRun("statement"); return true; } },
            { key: `Shift-${key}-Enter`, run: () => { onRun("all"); return true; } },
          ]),
          { key: "Escape", run: () => onCancel() === true },
          ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => ({ key: `Alt-${n}`, run: () => onShortcut(n) === true })),
          ...closeBracketsKeymap, ...defaultKeymap, ...searchKeymap, ...historyKeymap, ...completionKeymap, indentWithTab,
        ]),
      ],
    }),
  });
  view.pgmoteDark = dark;
  view.pgmoteLanguage = language;
  views.set(id, view);
  return id;
}

export function destroy(id) {
  const view = views.get(id);
  clearTimeout(pending.get(id)?.timer);
  pending.delete(id);
  if (view) {
    view.destroy();
    views.delete(id);
  }
}

export function getText(id) {
  return find(id).state.doc.toString();
}

export function setText(id, text) {
  const view = find(id);
  view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
}

export function focus(id) {
  find(id).focus();
}

export function setTheme(id, isDark) {
  const view = find(id);
  view.dispatch({ effects: view.pgmoteDark.reconfigure(EditorView.darkTheme.of(isDark)) });
}

/** 有選取就取選取範圍；沒有就取游標所在語句，語句邊界由語法樹判定 */
export function getStatement(id) {
  const view = find(id);
  const { state } = view;
  const range = state.selection.main;
  if (!range.empty) {
    return { text: state.sliceDoc(range.from, range.to), from: range.from };
  }
  const tree = ensureSyntaxTree(state, state.doc.length, 500) || syntaxTree(state);
  const pos = range.head;
  let chosen = null;
  for (let node = tree.topNode.firstChild; node; node = node.nextSibling) {
    if (node.name !== "Statement") continue;
    const text = state.sliceDoc(node.from, node.to);
    if (!text.replace(/;/g, "").trim()) continue;
    if (node.from <= pos && pos <= node.to) { chosen = node; break; }
    if (node.to <= pos) chosen = node;
    else if (!chosen) { chosen = node; break; }
    else break;
  }
  if (!chosen) return { text: state.doc.toString(), from: 0 };
  return { text: state.sliceDoc(chosen.from, chosen.to), from: chosen.from };
}

/** 標示伺服器回報的錯誤位置：position 為送出文字中的字元序號（從 1 起算） */
export function markPosition(id, from, position) {
  const view = find(id);
  const doc = view.state.doc.toString();
  let offset = from;
  let count = 1;
  while (count < position && offset < doc.length) {
    const code = doc.codePointAt(offset);
    offset += code > 0xffff ? 2 : 1;
    count += 1;
  }
  const line = view.state.doc.lineAt(offset);
  const end = Math.min(line.to, offset + Math.max(1, /^\w+/.exec(doc.slice(offset))?.[0].length ?? 1));
  view.dispatch({ selection: { anchor: offset, head: end }, scrollIntoView: true });
  view.focus();
}

/** 在游標處插入文字，有選取就取代選取範圍 */
export function insertText(id, text) {
  const view = find(id);
  view.dispatch(view.state.replaceSelection(text));
  view.focus();
}

/** 選取的文字轉大寫或小寫；沒有選取時不動，避免改到字串內容 */
export function changeCase(id, upper) {
  const view = find(id);
  const { state } = view;
  const convert = (text) => (upper ? text.toUpperCase() : text.toLowerCase());
  const ranges = state.selection.ranges.filter((range) => !range.empty);
  view.dispatch({ changes: ranges.map(({ from, to }) => ({ from, to, insert: convert(state.sliceDoc(from, to)) })) });
  view.focus();
  return ranges.length > 0;
}

/** 所在行切換註解 */
export function toggleComment(id) {
  const view = find(id);
  toggleLines(view);
  view.focus();
}

/** 開啟尋找與取代 */
export function openSearch(id) {
  openSearchPanel(find(id));
}

/** 設定補全用的資料表與欄位：{ schema: { table: [column] } } */
export function setSchema(id, namespace) {
  const view = find(id);
  view.dispatch({
    effects: view.pgmoteLanguage.reconfigure(sql({ dialect: PostgreSQL, schema: namespace, defaultSchema: "public" })),
  });
}
