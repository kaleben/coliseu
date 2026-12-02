import { Pane } from "./pane";
import { icon } from "./icons";
import { t } from "./i18n";
import { esc } from "./labels";
import { api, type Config, type Group, type Proc, type ProcStatus, type ProcSuggestion } from "./transport";

type Field = { key: string; label: string; value: string; type?: string };

export interface RunHost {
  cfg: () => Config;
  setCfg: (c: Config) => void;
  activeGroupId: () => string | undefined;
  form: (title: string, fields: Field[], extra?: string) => Promise<Record<string, string> | "extra" | null>;
  toast: (msg: string) => void;
  visible: () => boolean;
  onChange: () => void;
}

let host: RunHost | undefined;
let root: HTMLElement;
let status: Record<string, ProcStatus> = {};
let groupId: string | undefined;
let picker: "folder" | "commands" | null = null;
let suggestions: ProcSuggestion[] | null = null;
let maximized: string | null = null;
const panes = new Map<string, Pane>();
const tiles = new Map<string, HTMLElement>();
const interrupted = new Set<string>();
const since = new Map<string, number>();

const store = (k: string, v: string) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    return;
  }
};
const read = (k: string) => {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
};

const procs = () => host?.cfg().procs ?? [];
const groupProcs = () => procs().filter((p) => p.groupId === groupId);
const group = () => host?.cfg().groups.find((g) => g.id === groupId);
const columns = () => Number(read("coliseu.run.cols")) || 2;
const heightOf = (id: string) => Number(read(`coliseu.run.h.${id}`)) || 300;
const shortPath = (p: string) => p.replace(/^\/(Users|home)\/[^/]+/, "~");
const folderName = (p: string) => shortPath(p).split("/").filter(Boolean).pop() ?? p;

export const runningCount = () => procs().filter((p) => status[p.id]?.running).length;

export function initRun(h: RunHost) {
  host = h;
  root = document.querySelector<HTMLElement>("#run-view")!;
  root.addEventListener("click", (e) => void onClick(e));
  root.addEventListener("dblclick", (e) => {
    const id = (e.target as HTMLElement).closest<HTMLElement>(".run-title")?.closest<HTMLElement>("[data-proc]")?.dataset.proc;
    const p = procs().find((x) => x.id === id);
    if (p) void rename(p);
  });
  api.onTermExit(({ id, gone }) => {
    if (!id.startsWith("proc-")) return;
    const p = panes.get(id);
    if (gone) {
      disposePane(id);
      void poll();
    } else if (p) {
      p.markDetached();
      setTimeout(() => p.el.isConnected && void p.attach(), 300);
    }
  });
  void poll();
  setInterval(() => void poll(), 2000);
}

async function poll() {
  if (!api.procsStatus || !host) return;
  const next = await api.procsStatus().catch(() => null);
  if (!next) return;
  for (const p of procs()) {
    const before = status[p.id];
    const now = next[p.id]?.running;
    if (now && !since.has(p.id)) since.set(p.id, Date.now());
    if (before?.running && !now) {
      const long = Date.now() - (since.get(p.id) ?? Date.now()) >= 15_000;
      since.delete(p.id);
      if (!interrupted.delete(p.id) && long) api.notify(t("{name}: {command} terminou", { name: p.name, command: before.command }), shortPath(p.cwd), undefined, true);
    }
  }
  status = next;
  host.onChange();
  if (host.visible()) renderRun();
}

function disposePane(id: string) {
  panes.get(id)?.dispose();
  panes.delete(id);
}

function folders(g?: Group) {
  if (!g) return [];
  return [...new Set([g.cwd, ...(g.folders ?? [])])];
}

function groupTabs(groups: Group[]) {
  return groups
    .map((g) => {
      const n = procs().filter((p) => p.groupId === g.id).length;
      return `<button class="run-group ${g.id === groupId ? "on" : ""}" data-group="${esc(g.id)}">
        <span class="proj-dot" style="background:${esc(g.color)}"></span>${esc(g.name)}${n ? `<small>${n}</small>` : ""}</button>`;
    })
    .join("");
}

function pickerPanel() {
  if (picker === "folder") {
    return `<div class="run-picker"><span class="run-picker-label">${t("Abrir janela em")}</span>${folders(group())
      .map((f) => `<button class="proj-pill" data-new-in="${esc(f)}">${icon("folderClosed", 13)}<span>${esc(folderName(f))}</span><small>${esc(shortPath(f))}</small></button>`)
      .join("")}</div>`;
  }
  if (picker === "commands") {
    const body =
      suggestions === null
        ? `<span class="run-hint">${t("Lendo os package.json do projeto…")}</span>`
        : suggestions.length
          ? suggestions
              .map((s, i) => `<button class="proj-pill" data-sug="${i}" title="${esc(s.cwd)}">${icon("play", 12)}<span>${esc(s.cmd)}</span><small>${esc(folderName(s.cwd))}</small></button>`)
              .join("")
          : `<span class="run-hint">${t("Nenhum script <code>dev</code>, <code>start</code> ou <code>docker compose</code> nas pastas deste projeto.")}</span>`;
    return `<div class="run-picker"><span class="run-picker-label">${t("Abrir janela rodando")}</span>${body}</div>`;
  }
  return "";
}

function emptyState() {
  return `<div class="run-empty">${icon("terminal", 24)}
    <h3>${t("Janelas do projeto")}</h3>
    <p>${t("Terminais pequenos para deixar rodando <code>npm run dev</code>, uma migration, um <code>docker compose up</code>… sem ocupar as abas. Cada projeto tem as suas.")}</p>
    <div class="run-empty-actions"><button class="btn" data-act="commands">${icon("sparkles", 14)} ${t("Comandos do projeto")}</button>
    <button class="btn primary" data-act="add">${icon("plus", 14)} ${t("Nova janela")}</button></div></div>`;
}

function tileHead(p: Proc) {
  const st = status[p.id];
  const state = st?.running ? "running" : st?.alive ? "idle" : "off";
  const now = st?.running ? `<span class="run-cmd" title="${t("Rodando agora")}">${esc(st.command)}</span>` : "";
  const port = st?.running && st.port ? `<a class="run-port" data-open="${st.port}" title="${t("Abrir no navegador")}">localhost:${st.port} ${icon("external", 11)}</a>` : "";
  return `<span class="run-dot ${state}"></span>
    <div class="run-title" title="${t("Dois cliques para renomear")}"><b>${esc(p.name)}</b><small>${esc(shortPath(p.cwd))}</small></div>${now}${port}
    <span class="spacer"></span>
    ${st?.running ? `<button class="icon" data-act="interrupt" title="${t("Interromper (Ctrl+C)")}">${icon("stop", 13)}</button>` : ""}
    <button class="icon" data-act="max" title="${maximized === p.id ? t("Restaurar") : t("Maximizar")}">${icon(maximized === p.id ? "minimize" : "maximize", 13)}</button>
    <button class="icon" data-act="close" title="${t("Fechar janela")}">${icon("x", 14)}</button>`;
}

function ensureTile(p: Proc) {
  let tile = tiles.get(p.id);
  if (!tile) {
    tile = document.createElement("section");
    tile.className = "run-tile";
    tile.dataset.proc = p.id;
    tile.innerHTML = `<header class="run-head"></header><div class="run-body"></div>`;
    tile.style.height = `${heightOf(p.id)}px`;
    const el = tile;
    new ResizeObserver(() => {
      if (maximized !== p.id && el.offsetHeight > 0) store(`coliseu.run.h.${p.id}`, String(el.offsetHeight));
    }).observe(el);
    tiles.set(p.id, tile);
  }
  tile.querySelector<HTMLElement>(".run-head")!.innerHTML = tileHead(p);
  tile.classList.toggle("max", maximized === p.id);
  const body = tile.querySelector<HTMLElement>(".run-body")!;
  if (status[p.id]?.alive) {
    let pane = panes.get(p.id);
    if (!pane) {
      pane = new Pane(p.id, () => false, () => {});
      panes.set(p.id, pane);
    }
    if (pane.el.parentElement !== body) {
      body.innerHTML = "";
      body.appendChild(pane.el);
    }
    pane.open();
  } else {
    disposePane(p.id);
    if (!body.querySelector(".run-off")) {
      body.innerHTML = `<div class="run-off"><p>${t("O terminal desta janela foi encerrado.")}</p>
        <button class="btn sm" data-act="reopen">${icon("restart", 12)} ${t("Reabrir")}</button></div>`;
    }
  }
  return tile;
}

export function renderRun() {
  if (!root || !host) return;
  const groups = host.cfg().groups;
  if (!groupId || !groups.some((g) => g.id === groupId)) groupId = host.activeGroupId() ?? groups[0]?.id;
  const list = groupProcs();
  if (!root.querySelector(".run-bar")) {
    root.innerHTML = `<div class="run-bar"></div><div class="run-picker-wrap"></div><div class="run-grid"></div>`;
  }
  root.querySelector<HTMLElement>(".run-bar")!.innerHTML = `<div class="run-groups">${groupTabs(groups)}</div><span class="spacer"></span>
    <div class="seg" title="${t("Colunas")}">${[1, 2, 3].map((n) => `<button class="${columns() === n ? "on" : ""}" data-cols="${n}">${n}</button>`).join("")}</div>
    <button class="btn sm ${picker === "commands" ? "on" : ""}" data-act="commands">${icon("sparkles", 12)} ${t("Comandos")}</button>
    <button class="btn sm primary ${picker === "folder" ? "on" : ""}" data-act="add">${icon("plus", 12)} ${t("Janela")}</button>`;
  root.querySelector<HTMLElement>(".run-picker-wrap")!.innerHTML = pickerPanel();
  const grid = root.querySelector<HTMLElement>(".run-grid")!;
  grid.style.setProperty("--cols", String(columns()));
  grid.classList.toggle("has-max", !!maximized && list.some((p) => p.id === maximized));
  if (!list.length) {
    grid.querySelectorAll(".run-tile").forEach((t) => t.remove());
    if (!grid.querySelector(".run-empty")) grid.innerHTML = emptyState();
  } else {
    grid.querySelector(".run-empty")?.remove();
    const wanted = list.map(ensureTile);
    [...grid.children].forEach((c) => !wanted.includes(c as HTMLElement) && c.remove());
    wanted.forEach((t, i) => {
      if (grid.children[i] !== t) grid.insertBefore(t, grid.children[i] ?? null);
    });
  }
  for (const id of [...tiles.keys()]) {
    if (!procs().some((p) => p.id === id)) {
      disposePane(id);
      tiles.get(id)?.remove();
      tiles.delete(id);
    }
  }
}

export function refitRun() {
  requestAnimationFrame(() => panes.forEach((p) => p.fitNow()));
}

async function openWindow(cwd: string, cmd = "", name?: string) {
  if (!host || !groupId || !api.procUpsert) return;
  const before = new Set(procs().map((p) => p.id));
  const n = groupProcs().length + 1;
  try {
    host.setCfg(await api.procUpsert({ id: "", groupId, name: name ?? `${folderName(cwd)} ${n}`, cmd, cwd }));
    const added = procs().find((p) => !before.has(p.id));
    if (added) await api.procStart!(added.id);
  } catch (e) {
    host.toast(String(e));
  }
  picker = null;
  await poll();
  renderRun();
  setTimeout(() => {
    const list = groupProcs();
    const last = list[list.length - 1];
    if (last) panes.get(last.id)?.focus();
  }, 150);
}

export async function openRunWindow(gid: string, cwd: string, cmd: string, name: string) {
  groupId = gid;
  maximized = null;
  await openWindow(cwd, cmd, name);
}

async function rename(p: Proc) {
  if (!host) return;
  const r = await host.form(t("Renomear janela"), [{ key: "name", label: t("Nome"), value: p.name }]);
  if (!r || typeof r === "string" || !r.name?.trim()) return;
  host.setCfg(await api.procUpsert!({ ...p, name: r.name.trim() }));
  renderRun();
}

async function close(p: Proc) {
  if (!host) return;
  const st = status[p.id];
  if (st?.running && !confirm(t("{name} está rodando {command}. Fechar mesmo assim?", { name: p.name, command: st.command }))) return;
  interrupted.add(p.id);
  if (maximized === p.id) maximized = null;
  host.setCfg(await api.procRemove!(p.id));
  renderRun();
}

async function loadSuggestions() {
  if (!groupId || !api.procSuggest) return;
  const gid = groupId;
  const list = await api.procSuggest(gid).catch(() => []);
  if (gid !== groupId) return;
  suggestions = list;
  renderRun();
}

async function onClick(e: MouseEvent) {
  const el = e.target as HTMLElement;
  const gid = el.closest<HTMLElement>("[data-group]")?.dataset.group;
  if (gid) {
    groupId = gid;
    maximized = null;
    picker = null;
    suggestions = null;
    renderRun();
    return refitRun();
  }
  const cols = el.closest<HTMLElement>("[data-cols]")?.dataset.cols;
  if (cols) {
    store("coliseu.run.cols", cols);
    renderRun();
    return refitRun();
  }
  const port = el.closest<HTMLElement>("[data-open]")?.dataset.open;
  if (port) return api.openUrl(`http://localhost:${port}`);
  const dir = el.closest<HTMLElement>("[data-new-in]")?.dataset.newIn;
  if (dir) return void openWindow(dir);
  const sug = el.closest<HTMLElement>("[data-sug]")?.dataset.sug;
  if (sug) {
    const s = suggestions?.[Number(sug)];
    if (s) return void openWindow(s.cwd, s.cmd, s.name);
  }
  const act = el.closest<HTMLElement>("[data-act]")?.dataset.act;
  const id = el.closest<HTMLElement>("[data-proc]")?.dataset.proc;
  const p = procs().find((x) => x.id === id);
  if (act === "add") {
    const list = folders(group());
    if (list.length <= 1) return void openWindow(list[0] ?? "~/");
    picker = picker === "folder" ? null : "folder";
    return renderRun();
  }
  if (act === "commands") {
    picker = picker === "commands" ? null : "commands";
    if (picker && suggestions === null) void loadSuggestions();
    return renderRun();
  }
  if (!p) return;
  if (act === "interrupt") {
    interrupted.add(p.id);
    api.procStop!(p.id);
    return void setTimeout(() => void poll(), 600);
  }
  if (act === "reopen") {
    await api.procStart!(p.id).catch((err) => host?.toast(String(err)));
    return void poll();
  }
  if (act === "close") return void close(p);
  if (act === "max") {
    maximized = maximized === p.id ? null : p.id;
    renderRun();
    return refitRun();
  }
}
