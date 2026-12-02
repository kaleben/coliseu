import { spawnSync } from "node:child_process";
import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";

const ROOT = new URL("..", import.meta.url).pathname;
const SRC = join(ROOT, "src");
const RUST = join(ROOT, "src-tauri", "src");
const OUT = join(SRC, "locales", "en.json");
const BATCH = 120;
const args = new Set(process.argv.slice(2));

const RUST_CALL = /(?<![\w])trf?\(\s*("(?:[^"\\]|\\.)*")/g;
const CALL = /(?<![\w$.])t\(\s*("(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\$]|\\.|\$(?!\{))*`)/g;

function files(dir, ext) {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) return name === "locales" ? [] : files(p, ext);
    return name.endsWith(ext) && !name.endsWith(".d.ts") ? [p] : [];
  });
}

function unquote(lit) {
  const q = lit[0];
  const body = lit.slice(1, -1);
  if (q === '"') return JSON.parse(lit);
  return body.replace(/\\(.)/gs, (_, c) => ({ n: "\n", t: "\t", r: "\r" })[c] ?? c);
}

function extract() {
  const keys = new Map();
  const scan = (list, re) => {
    for (const f of list) {
      const text = readFileSync(f, "utf8");
      for (const m of text.matchAll(re)) {
        const key = unquote(m[1]);
        if (!keys.has(key)) keys.set(key, relative(ROOT, f));
      }
    }
  };
  scan(files(SRC, ".ts"), CALL);
  scan(files(RUST, ".rs"), RUST_CALL);
  return keys;
}

const tokens = (s) => [...s.matchAll(/\{\w+\}|<\/?[a-z][^>]*>/gi)].map((m) => m[0].replace(/\s.*>$/, ">")).sort().join("|");

function translate(batch) {
  const input = Object.fromEntries(batch.map(([k, file]) => [k, file]));
  const prompt = `You translate the UI of Coliseu, a desktop terminal app for developers that runs Claude Code / Codex in tmux sessions, from Brazilian Portuguese to English.

Input: a JSON object whose keys are Portuguese UI strings and whose values are the source file each string comes from (context only).
Output: ONLY a JSON object mapping each Portuguese key, unchanged, to its English translation. No markdown fences, no comments.

Rules:
- Keep placeholders like {n} or {name} exactly as they are.
- Keep HTML tags, entities, keyboard shortcuts (⌘B, Ctrl+Shift+P), code, paths, commands and product names (Claude, Codex, Docker, tmux, GitHub, Coliseu) unchanged.
- Keep the tone short and plain, like a native English desktop app. Match capitalization style: sentence case for labels and buttons.
- Keep these app terms consistent: "Janelas" = "Windows", "Grupo" = "Group", "Projeto" = "Project", "Conta" = "Account", "Notas" = "Notes", "Tarefa" = "To-do", "Aba" = "Tab", "Configurações" = "Settings".
- Preserve leading/trailing spaces and punctuation.

${JSON.stringify(input, null, 1)}`;
  const r = spawnSync("claude", ["-p", "--output-format", "text"], { input: prompt, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
  if (r.status !== 0) throw new Error(`claude -p falhou: ${r.stderr || r.stdout}`);
  const raw = r.stdout.trim().replace(/^```(?:json)?\s*|\s*```$/g, "");
  return JSON.parse(raw.slice(raw.indexOf("{"), raw.lastIndexOf("}") + 1));
}

const keys = extract();
const current = JSON.parse(readFileSync(OUT, "utf8"));
const missing = [...keys].filter(([k]) => !(k in current));
const unused = Object.keys(current).filter((k) => !keys.has(k));

console.log(`${keys.size} textos no código · ${missing.length} sem tradução · ${unused.length} sem uso`);
if (args.has("--check")) process.exit(missing.length ? 1 : 0);

const write = () => writeFileSync(OUT, JSON.stringify(Object.fromEntries(Object.entries(current).sort(([a], [b]) => a.localeCompare(b))), null, 2) + "\n");

if (args.has("--prune") && unused.length) {
  for (const k of unused) delete current[k];
  write();
}

for (let i = 0; i < missing.length; i += BATCH) {
  const batch = missing.slice(i, i + BATCH);
  process.stdout.write(`traduzindo ${i + 1}–${i + batch.length}… `);
  const out = translate(batch);
  let ok = 0;
  for (const [k] of batch) {
    const v = out[k];
    if (typeof v !== "string" || !v.trim()) continue;
    if (tokens(v) !== tokens(k)) console.warn(`\n  ⚠ placeholders/tags diferentes: ${JSON.stringify(k)} → ${JSON.stringify(v)}`);
    current[k] = v;
    ok++;
  }
  console.log(`${ok}/${batch.length}`);
  write();
}
