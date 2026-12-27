// 打包成單一同源腳本，寫出版本與 sha256 清單
import { build } from "esbuild";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";

const out = "../assets/editor.js";
await build({
  entryPoints: ["src/index.js"],
  bundle: true,
  minify: true,
  format: "iife",
  globalName: "pgmoteEditor",
  target: "es2020",
  legalComments: "eof",
  outfile: out,
});
const lock = JSON.parse(readFileSync("package-lock.json", "utf8"));
const versions = Object.fromEntries(
  Object.entries(lock.packages)
    .filter(([path]) => path.startsWith("node_modules/"))
    .map(([path, info]) => [path.slice("node_modules/".length), info.version]),
);
const sha256 = createHash("sha256").update(readFileSync(out)).digest("hex");
writeFileSync("../assets/editor.manifest.json", JSON.stringify({ file: "editor.js", sha256, packages: versions }, null, 2) + "\n");

// 打包進去的套件的授權，發行時併進第三方授權聲明
const bundled = Object.keys(versions).filter((name) => !name.includes("esbuild"));
const rule = "=".repeat(78);
const notices = bundled.map((name) => {
  const text = readFileSync(`node_modules/${name}/LICENSE`, "utf8").trim();
  return `${rule}\n${name} ${versions[name]}\n${rule}\n\n${text}\n`;
});
writeFileSync("../assets/editor.licenses.txt", notices.join("\n"));
console.log(`editor.js sha256 ${sha256}`);
