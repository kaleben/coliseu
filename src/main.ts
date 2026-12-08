import "./styles.css";
import { api, type Account, type Config, type FileDrop, type Group, type TermStatus } from "./transport";
import { Pane, setClaudeCheck, setInputFilter, setLook } from "./pane";
import { ChatView } from "./chat";
import type { ChatState } from "./transport";
import { claudeMark, icon, openaiMark, type IconName } from "./icons";
import { applyTheme, fontCss, TERM_THEMES } from "./themes";
import "@fontsource-variable/inter";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/500.css";
import "@fontsource/jetbrains-mono/700.css";
import { loadSettings, openSettings, settings } from "./settings";
import { openOnboarding, setupTerms, shouldOnboard } from "./onboarding";
import { initUpdates } from "./update";
import { accountById, accounts, initAccounts, rerenderFooter, setProjects, setTermAccount, setUsageListener, shortName } from "./accounts";
import { bindPrsView, initPrs, prsConfigChanged, recursoPrs, render as renderPrs, setPrGroups } from "./prs";
import type { Terminal } from "./transport";
import { contextLevel, esc, fmtTokens, SHELLS, WAITING_LABEL } from "./labels";
import { addTab, currentScreen, goHome, initApp, openConvo, refresh as appRefresh, setConvoBar, type AppHost } from "./mobile/shell";
import { initPush } from "./mobile/push";
import { initInstall } from "./mobile/install";
import { homeTab } from "./mobile/home";
import { createConvoBar } from "./mobile/convo";
import { accountsTab, prsTab } from "./mobile/pages";
import { initFiles, recursoArquivos, renderFiles } from "./files";
import { initNotes, recursoNotas, renderNotes } from "./notes";
import { initRun, openRunWindow, recursoJanelas, renderRun } from "./run";
import { initDocker, recursoDocker } from "./docker";
import { initViewer, openFile } from "./viewer";
import { recursoCodex } from "./accounts";
import { carregarPlugins } from "./plugins";
import { initGravacao, recursoGravar } from "./gravacao-ui";
import { ativo, ativos, atalhoDe, iniciarRecursos, ligado, MOBILE, registrar, type Host, type Recurso } from "./recursos";
import { previousTerm, touchRecent } from "./recent";
import { recursoVoz } from "./voz-ui";
import { escolher } from "./dialogos";
import { currentLang, localized, onLangChange, t } from "./i18n";
import { applyStaticTexts } from "./static-texts";

applyStaticTexts();
api.setLang?.(currentLang());
onLangChange((lang) => {
  api.setLang?.(lang);
  applyStaticTexts();
  render();
  renderNav();
  renderPrs();
  if (view === "run") renderRun();
  rerenderFooter();
});

// ---------- Estado ----------

interface Tab {
  id: string;
  groupId: string;
  panes: string[];
  dir: "row" | "col";
  sizes?: number[];
}
interface Layout {
  tabs: Tab[];
  activeGroup?: string;
  activeTab: Record<string, string>; // groupId -> tabId
  activePane: Record<string, string>; // tabId -> termId
  collapsed: Record<string, boolean>; // groupId -> sidebar recolhida
  sidebarWidth?: number;
}

let cfg: Config = { groups: [], terminals: [], layout: null, settings: null };
let layout: Layout = { tabs: [], activeTab: {}, activePane: {}, collapsed: {} };
let status: Record<string, TermStatus> = {};
/** Terminais focados, o mais recente por último (Ctrl+Tab num grupo de uma aba só). */
let recentTerms: string[] = [];
const panes = new Map<string, Pane>();
const tabEls = new Map<string, HTMLDivElement>();

const $ = <T extends HTMLElement>(sel: string) => document.querySelector(sel) as T;
const uid = () => Math.random().toString(36).slice(2, 10);

const term = (id: string) => cfg.terminals.find((t) => t.id === id);
const group = (id?: string) => cfg.groups.find((g) => g.id === id);
const tabsOf = (gid: string) => layout.tabs.filter((t) => t.groupId === gid);
const activeGroupId = () => layout.activeGroup ?? cfg.groups[0]?.id;
const activeTab = () => {
  const gid = activeGroupId();
  if (!gid) return undefined;
  return layout.tabs.find((t) => t.id === layout.activeTab[gid]) ?? tabsOf(gid)[0];
};
const activePaneId = () => {
  const t = activeTab();
  if (!t) return undefined;
  const p = layout.activePane[t.id];
  return p && t.panes.includes(p) ? p : t.panes[0];
};
const tabOfTerm = (tid: string) => layout.tabs.find((t) => t.panes.includes(tid));

function saveLayout() {
  api.layoutSave(layout);
}

/** Garante que layout e terminais existentes estão coerentes. */
function normalize() {
  const ids = new Set(cfg.terminals.map((t) => t.id));
  for (const tab of layout.tabs) {
    tab.panes = tab.panes.filter((p) => ids.has(p));
    if (tab.sizes && tab.sizes.length !== tab.panes.length) tab.sizes = undefined;
    const first = term(tab.panes[0] ?? "");
    if (first) tab.groupId = first.groupId;
  }
  layout.tabs = layout.tabs.filter((t) => t.panes.length > 0);
  for (const t of cfg.terminals) {
    if (!tabOfTerm(t.id) && !setupTerms.has(t.id)) layout.tabs.push({ id: uid(), groupId: t.groupId, panes: [t.id], dir: "row" });
  }
  if (!group(layout.activeGroup)) layout.activeGroup = cfg.groups[0]?.id;
  // Remove painéis cujo terminal sumiu.
  for (const [id, p] of panes) {
    if (!ids.has(id)) {
      p.dispose();
      panes.delete(id);
    }
  }
  for (const [id, el] of tabEls) {
    if (!layout.tabs.some((t) => t.id === id)) {
      el.remove();
      tabEls.delete(id);
    }
  }
}

// ---------- Ações ----------

/** Cria e posiciona um terminal; devolve o id (ou nada, se falhou: o aviso já foi mostrado). */
async function newTerminal(groupId = activeGroupId(), split?: "row" | "col"): Promise<string | undefined> {
  if (!groupId) return;
  try {
    const t = await api.termCreate(groupId, { cwd: cwdOfGroup(groupId), start: true });
    placeTerminal(t, groupId, split);
    return t.id;
  } catch (e) {
    toast(t("Erro ao criar terminal: {error}", { error: String(e) }));
  }
}

/** Pasta atual do terminal ativo do grupo: a aba nova abre no mesmo lugar (sem ele, vale a pasta do grupo). */
function cwdOfGroup(groupId: string): string | undefined {
  const tab = layout.tabs.find((t) => t.id === layout.activeTab[groupId] && t.groupId === groupId);
  const tid = tab && (layout.activePane[tab.id] ?? tab.panes[0]);
  if (!tid) return;
  return status[tid]?.path || cfg.terminals.find((t) => t.id === tid)?.cwd || undefined;
}

/** Coloca um terminal recém-criado no layout (nova aba ou split) e foca nele. */
function placeTerminal(t: Terminal, groupId: string, split?: "row" | "col") {
  {
    cfg.terminals.push(t);
    const cur = activeTab();
    if (split && cur && cur.groupId === groupId) {
      if (cur.panes.length === 1) cur.dir = split;
      const at = cur.panes.indexOf(activePaneId() ?? "") + 1 || cur.panes.length;
      cur.panes.splice(at, 0, t.id);
      cur.sizes = undefined;
      layout.activePane[cur.id] = t.id;
    } else {
      const tab: Tab = { id: uid(), groupId, panes: [t.id], dir: "row" };
      layout.tabs.push(tab);
      layout.activeTab[groupId] = tab.id;
      layout.activePane[tab.id] = t.id;
    }
    layout.activeGroup = groupId;
    saveLayout();
    render();
    focusActive();
  }
}


async function closeTerminal(tid: string, ask = true) {
  const st = status[tid];
  if (ask && st && !SHELLS.has(st.command)) {
    const ok = await confirmDialog(t("“{title}” está rodando <b>{command}</b>. Encerrar mesmo assim?", { title: String(term(tid)?.title), command: esc(st.command) }));
    if (!ok) return;
  }
  cfg = await api.termKill(tid);
  removePane(tid);
}

function removePane(tid: string) {
  const tab = tabOfTerm(tid);
  if (tab) {
    tab.panes = tab.panes.filter((p) => p !== tid);
    tab.sizes = undefined;
  }
  cfg.terminals = cfg.terminals.filter((t) => t.id !== tid);
  normalize();
  saveLayout();
  render();
  focusActive();
}

function activateTerminal(tid: string) {
  const tab = tabOfTerm(tid);
  if (!tab) return;
  setView("terms");
  unseen.delete(tid);
  layout.activeGroup = tab.groupId;
  layout.activeTab[tab.groupId] = tab.id;
  layout.activePane[tab.id] = tid;
  saveLayout();
  render();
  focusActive();
  maybeAutoChat(true);
}

function activateTab(tabId: string) {
  const tab = layout.tabs.find((t) => t.id === tabId);
  if (!tab) return;
  layout.activeGroup = tab.groupId;
  layout.activeTab[tab.groupId] = tab.id;
  saveLayout();
  render();
  focusActive();
  maybeAutoChat(true);
}

function cycleTab(delta: number) {
  const gid = activeGroupId();
  if (!gid) return;
  const tabs = tabsOf(gid);
  const i = tabs.findIndex((t) => t.id === activeTab()?.id);
  if (tabs.length) activateTab(tabs[(i + delta + tabs.length) % tabs.length].id);
}

/**
 * Ctrl+Tab / Ctrl+Shift+Tab: alterna as abas do grupo. Com uma aba só (ou nenhuma),
 * não há para onde ir no grupo, então volta ao terminal usado antes, mesmo de outro grupo.
 * @param delta 1 para a próxima aba, -1 para a anterior
 */
function switchTab(delta: number) {
  const gid = activeGroupId();
  if (gid && tabsOf(gid).length > 1) return cycleTab(delta);
  const prev = previousTerm(recentTerms, activePaneId(), (id) => !!tabOfTerm(id));
  if (prev) activateTerminal(prev);
}

function cyclePane(delta: number) {
  const tab = activeTab();
  if (!tab || tab.panes.length < 2) return;
  const i = tab.panes.indexOf(activePaneId() ?? "");
  activateTerminal(tab.panes[(i + delta + tab.panes.length) % tab.panes.length]);
}

function focusActive() {
  if (isAppHome()) return; // terminal fora da tela: não abre o teclado do celular
  if (document.querySelector(".onboarding")) return; // primeiros passos abertos: o foco é deles
  const id = activePaneId();
  if (!id) return;
  recentTerms = touchRecent(recentTerms, id);
  requestAnimationFrame(() => {
    const chat = chatViews.get(id);
    // No celular não foca a caixa do chat sozinho (abriria o teclado).
    if (chat) {
      if (!MOBILE) chat.focus();
    } else panes.get(id)?.focus();
  });
}

async function renameTerminal(tid: string) {
  const tm = term(tid);
  if (!tm) return;
  const r = await formDialog(t("Renomear terminal"), [{ key: "title", label: t("Nome"), value: tm.title }]);
  if (r && r !== "extra" && r.title?.trim()) {
    cfg = await api.termUpdate(tid, { title: r.title.trim() });
    render();
  }
}

async function moveTerminal(tid: string) {
  const tm = term(tid);
  if (!tm) return;
  const r = await formDialog(t("Mover para grupo"), [
    { key: "group", label: t("Grupo"), value: tm.groupId, options: cfg.groups.map((g) => [g.id, g.name]) },
  ]);
  if (r && r !== "extra" && r.group && r.group !== tm.groupId) {
    const tab = tabOfTerm(tid);
    if (tab) tab.panes = tab.panes.filter((p) => p !== tid);
    cfg = await api.termUpdate(tid, { groupId: r.group });
    normalize();
    saveLayout();
    render();
  }
}

async function editGroup(g?: Group) {
  const r = await formDialog(g ? t("Editar grupo {name}", { name: g.name }) : t("Novo grupo"), [
    { key: "name", label: t("Nome"), value: g?.name ?? "" },
    { key: "cwd", label: t("Pasta"), value: g?.cwd ?? "~/", type: "folder" },
    { key: "color", label: t("Cor"), value: g?.color ?? "#a855f7", type: "color" },
    {
      key: "accounts",
      label: t("Contas liberadas neste grupo (nenhuma marcada: todas)"),
      value: (g?.accounts ?? []).join(","),
      type: "checks",
      options: accounts.map(accountOption),
    },
    {
      key: "account",
      label: t("Conta do grupo (terminais fixados em outra conta não mudam)"),
      value: g?.account ?? "",
      options: [["", t("Seguir a conta global")], ...accounts.map(accountOption)],
    },
  ], g ? t("Remover grupo") : undefined);
  if (r === "extra" && g) {
    // As notas do projeto são apagadas junto com o grupo: avisa antes, se houver.
    const nb = (await api.notesGet?.(g.id).catch(() => null)) as { pages?: unknown[] } | null;
    const n = nb?.pages?.length ?? 0;
    if (n) {
      const msg =
        n === 1
          ? t("O grupo <b>{name}</b> tem 1 página de notas, que será apagada junto. Remover mesmo assim?", { name: esc(g.name) })
          : t("O grupo <b>{name}</b> tem {n} páginas de notas, que serão apagadas junto. Remover mesmo assim?", { name: esc(g.name), n });
      if ((await choiceDialog(msg, [t("Remover"), t("Cancelar")])) !== 0) return;
    }
    try {
      cfg = await api.groupDelete(g.id);
      normalize();
      render();
    } catch (e) {
      toast(String(e));
    }
    return;
  }
  if (!r || typeof r === "string" || !r.name?.trim()) return;
  const allowed = r.accounts ? r.accounts.split(",") : [];
  if (r.account && allowed.length && !allowed.includes(r.account)) allowed.push(r.account);
  const next: Group = {
    id: g?.id ?? r.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-") + "-" + uid().slice(0, 4),
    name: r.name.trim(),
    cwd: r.cwd.trim() || "~/",
    color: r.color,
    account: r.account || null,
    accounts: allowed,
    folders: g?.folders ?? [],
  };
  const before = termAccounts();
  cfg = await api.groupUpsert(next);
  render();
  warnAccountMoved(before);
}

const termAccounts = () => new Map(cfg.terminals.map((t) => [t.id, t.account ?? null]));

/**
 * Trocar a conta do grupo leva a conta aos terminais dele (backend). O claude já
 * aberto guarda a conta em memória: o aviso só cita os terminais onde ele está rodando.
 */
function warnAccountMoved(before: Map<string, string | null>) {
  const moved = cfg.terminals.filter((t) => before.has(t.id) && before.get(t.id) !== (t.account ?? null));
  if (!moved.length) return;
  const n = moved.length === 1 ? t("1 terminal") : t("{n} terminais", { n: moved.length });
  const open = moved.filter((t) => status[t.id]?.claude);
  if (!open.length) return toast(t("Conta aplicada a {n}. Vale no próximo claude aberto.", { n }));
  const names = open.map((t) => cleanTitle(status[t.id]) || t.title).join(", ");
  toast(t("Conta aplicada a {n}. O claude já aberto em {names} segue na conta antiga até reiniciar (/exit e claude --resume).", { n, names }), 10_000);
}

async function chooseTermAccount(tid: string) {
  const tm = term(tid);
  if (!tm) return;
  const r = await formDialog(t("Conta de “{title}”", { title: tm.title }), [
    {
      key: "account",
      label: t("Vale para o próximo claude aberto neste terminal"),
      value: tm.account ?? "",
      options: termAccountOptions(cfg.groups.find((g) => g.id === tm.groupId)),
    },
  ]);
  if (!r || r === "extra") return;
  try {
    cfg = await api.termSetAccount(tid, r.account || null);
    render();
  } catch (e) {
    toast(String(e));
  }
}

async function copySelection() {
  const p = panes.get(activePaneId() ?? "");
  const sel = p?.term.getSelection();
  if (sel) await api.clipboardWrite(sel);
}

async function paste() {
  const id = activePaneId() ?? "";
  const p = panes.get(id);
  if (!p) return;
  const text = await api.clipboardRead().catch(() => "");
  if (text) p.term.paste(text);
  else await pasteImage(id);
}

async function pasteImage(id: string) {
  const path = await api.clipboardImage?.().catch(() => null);
  if (!path) return false;
  api.termInput(id, `${shellPath(path)} `);
  return true;
}

async function insertImages() {
  const id = activePaneId();
  if (!id || !api.pickImages) return;
  const paths = await api.pickImages().catch(() => []);
  if (paths.length) api.termInput(id, paths.map(shellPath).join(" ") + " ");
  focusActive();
}

document.addEventListener(
  "paste",
  (e) => {
    const id = (e.target as HTMLElement).closest?.<HTMLElement>(".pane")?.dataset.id;
    const data = e.clipboardData;
    if (!id || !data || data.getData("text/plain")) return;
    if (![...data.items].some((i) => i.type.startsWith("image/"))) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    void pasteImage(id);
  },
  true,
);

// ---------- Arrastar e soltar arquivos ----------

/** Como o Terminal do macOS cola um arquivo solto: especiais escapados com "\". */
const shellPath = (p: string) => p.replace(/[^\w/.,:@%+=-]/g, "\\$&");

let dropTarget: HTMLElement | null = null;
function setDropTarget(el: HTMLElement | null) {
  if (el === dropTarget) return;
  dropTarget?.classList.remove("drop-target");
  el?.classList.add("drop-target");
  dropTarget = el;
}
const paneAt = (x: number, y: number) => document.elementFromPoint(x, y)?.closest<HTMLElement>(".pane") ?? null;

/**
 * Soltar um arquivo (ex.: a miniatura do print do macOS) num terminal cola o
 * caminho, como no Terminal/iTerm: o Claude Code reconhece imagem e anexa.
 * Em modo chat o caminho vai para o campo de mensagem.
 */
async function onFileDrop(e: FileDrop) {
  if (e.type !== "drop") return setDropTarget(e.type === "over" ? paneAt(e.x, e.y) : null);
  setDropTarget(null);
  const id = paneAt(e.x, e.y)?.dataset.id ?? activePaneId();
  const p = panes.get(id ?? "");
  if (!p || !e.paths.length) return;
  const paths = api.dropFiles && !e.interno ? await api.dropFiles(e.paths).catch(() => e.paths) : e.paths;
  if (p.id !== activePaneId()) activateTerminal(p.id);
  const chat = chatViews.get(p.id);
  if (chat) chat.insertText(paths.join(" "));
  else {
    p.term.paste(paths.map(shellPath).join(" ") + " ");
    p.term.focus();
  }
}

// ---------- Atalhos ----------

/** Retorna true se o atalho foi tratado (não vai para o terminal). */
function handleKey(e: KeyboardEvent): boolean {
  const cs = e.ctrlKey && e.shiftKey && !e.altKey;
  if (cs) {
    switch (e.code) {
      case "KeyT": void newTerminal(); return true;
      case "KeyD": void newTerminal(activeGroupId(), "row"); return true;
      case "KeyE": void newTerminal(activeGroupId(), "col"); return true;
      case "KeyW": { const id = activePaneId(); if (id) void closeTerminal(id); return true; }
      case "KeyC": void copySelection(); return true;
      case "KeyV": void paste(); return true;
      case "KeyR": { const id = activePaneId(); if (id) inlineRename(id); return true; }
      case "KeyF": { const id = activePaneId(); if (id) panes.get(id)?.openSearch(); return true; }
    }
  }
  // Atalhos dos recursos ligados (Ctrl+Shift+P, B, L; ⌘B).
  const doRecurso = atalhoDe(e);
  if (doRecurso) {
    doRecurso();
    return true;
  }
  // Cmd+T (macOS): nova aba na pasta do terminal ativo, como no Terminal/iTerm.
  if (e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && e.code === "KeyT") {
    void newTerminal();
    return true;
  }
  if (e.ctrlKey && !e.altKey && !e.metaKey && e.key === "Tab") {
    switchTab(e.shiftKey ? -1 : 1);
    return true;
  }
  if (e.ctrlKey && !e.shiftKey && !e.altKey && (e.key === "PageUp" || e.key === "PageDown")) {
    cycleTab(e.key === "PageUp" ? -1 : 1);
    return true;
  }
  if (e.altKey && !e.ctrlKey && /^Digit[1-9]$/.test(e.code)) {
    const g = cfg.groups[Number(e.code.slice(5)) - 1];
    if (g) {
      layout.activeGroup = g.id;
      saveLayout();
      render();
      focusActive();
    }
    return true;
  }
  if (e.altKey && !e.ctrlKey && (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "ArrowDown")) {
    cyclePane(e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 1);
    return true;
  }
  return false;
}

document.addEventListener("keydown", (e) => {
  if ((e.target as HTMLElement).closest?.(".modal")) return;
  if (view === "file" && (e.target as HTMLElement).closest?.("#file-view")) return;
  if (e.defaultPrevented) return; // o terminal já tratou o atalho (não abrir duas abas)
  if (handleKey(e)) e.preventDefault();
});

// ---------- Render ----------

function agentBadge(st?: TermStatus) {
  if (!st) return "";
  const cmd = st.command;
  if (/claude/i.test(cmd) || /claude/i.test(st.title)) return "claude";
  if (/codex/i.test(cmd)) return "codex";
  if (!SHELLS.has(cmd)) return cmd;
  return "";
}

// ---------- Estado do Claude ----------

type AgentState = "busy" | "waiting" | "idle" | "done" | "none";
/** Terminais cujo Claude terminou e o usuário ainda não olhou. */
const unseen = new Set<string>();
const STATE_LABEL: Record<AgentState, string> = localized(() => ({
  busy: t("processando"),
  waiting: t("aguardando você"),
  idle: t("parado"),
  done: t("concluído"),
  none: "",
}));

function agentState(tid: string): AgentState {
  const c = status[tid]?.claude;
  if (!c) {
    // Reserva: o backend normalmente já põe o chat no status; se não vier, o chat diz o estado.
    const cs = chatStates.get(tid);
    if (!cs) return "none";
    return cs.pending.length ? "waiting" : cs.busy ? "busy" : "idle";
  }
  if (c.status === "waiting" || c.status === "needs_user" || c.status === "blocked") return "waiting";
  // "shell": o Claude já terminou a vez dele; só sobrou um comando em 2º plano.
  if (c.status === "busy") return "busy";
  return unseen.has(tid) ? "done" : "idle";
}

const STATE_RANK: Record<AgentState, number> = { waiting: 4, busy: 3, done: 2, idle: 1, none: 0 };
const worstState = (tids: string[]) =>
  tids.map(agentState).reduce<AgentState>((a, b) => (STATE_RANK[b] > STATE_RANK[a] ? b : a), "none");

function ago(ms: number) {
  if (!ms) return "";
  const s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

/** Elemento de tempo decorrido, atualizado a cada segundo sem redesenhar a sidebar. */
const elapsed = (ms: number, cls = "tage") => (ms ? `<span class="${cls}" data-since="${ms}">${ago(ms)}</span>` : "");

setInterval(() => {
  // Só a sidebar e as abas do desktop (o app no celular tem o próprio relógio).
  document.querySelectorAll<HTMLElement>("#sidebar [data-since], #tabbar [data-since]").forEach((el) => {
    const t = ago(Number(el.dataset.since));
    if (el.textContent !== t) el.textContent = t;
  });
}, 1000);

/**
 * Tempo de execução por terminal, medido pelo Coliseu (o statusUpdatedAt do
 * Claude é regravado a cada etapa). Uma execução vai do início do
 * "processando" até voltar a "parado" — esperas por aprovação no meio contam.
 * Ao terminar, a duração fica congelada até a próxima execução.
 */
const runs: Record<string, { session: string; start?: number; lastMs?: number }> = {};

function trackStates(next: Record<string, TermStatus>) {
  for (const [tid, st] of Object.entries(next)) {
    const c = st.claude;
    if (!c) {
      delete runs[tid];
      continue;
    }
    const first = !runs[tid] || runs[tid].session !== c.sessionId;
    if (first) runs[tid] = { session: c.sessionId };
    const r = runs[tid];
    const active = agentStateOf(c.status) !== "idle";
    if (active && r.start === undefined) {
      // 1ª observação já no meio da execução: melhor palpite é o horário do Claude.
      r.start = first ? c.statusSince || Date.now() : Date.now();
    } else if (!active && r.start !== undefined) {
      r.lastMs = Date.now() - r.start;
      r.start = undefined;
    }
  }
  for (const tid of Object.keys(runs)) if (!next[tid]) delete runs[tid];
}

/** Duração fixa no formato do contador. */
function dur(ms: number) {
  return ago(Date.now() - ms);
}

function agentStateOf(status: string) {
  if (status === "waiting" || status === "needs_user" || status === "blocked") return "waiting";
  if (status === "busy") return "busy";
  return "idle"; // inclui "shell" (parado, com comando em 2º plano)
}

function stateLine(tid: string) {
  const c = status[tid]?.claude;
  const st = agentState(tid);
  if (!c || st === "none") return "";
  let label = STATE_LABEL[st];
  if (st === "waiting" && c.waitingFor) label = WAITING_LABEL[c.waitingFor] ?? c.waitingFor;
  const bg = c.status === "shell" ? `<span class="tage" title="${t("O Claude terminou, mas um comando dele segue rodando em segundo plano")}">${t("· 2º plano")}</span>` : "";
  const r = runs[tid];
  const time = r?.start !== undefined
    ? elapsed(r.start) // executando: conta ao vivo
    : r?.lastMs !== undefined
      ? `<span class="tage" title="${t("Duração da última execução")}">${dur(r.lastMs)}</span>` // terminou: congela
      : "";
  return `<span class="state s-${st}">${esc(label)}</span>${ctxChip(c.context)}${bg}${time}`;
}

/** Contexto em uso (o que o /context mostra): "82%" com cor por nível. */
function ctxChip(ctx?: import("./transport").ContextUse | null) {
  if (!ctx) return "";
  const { pct, level } = contextLevel(ctx);
  return `<span class="ctxu ctxu-${level}" title="${t("Contexto: {used} de {window} tokens ({model})", { used: fmtTokens(ctx.used), window: fmtTokens(ctx.window), model: esc(ctx.model) })}">${pct}%</span>`;
}

function cleanTitle(st?: TermStatus) {
  if (!st) return "";
  if (st.claude?.name) return st.claude.name;
  const t = st.title.replace(/^[\u2800-\u28ff◐◑✳✻✶✢·*\s]+/, "").trim();
  if (!t || t.includes("ubuntu")) return "";
  return t;
}

let editing = false;

function renderSidebar() {
  if (MOBILE) appRefresh();
  const ap = activePaneId();
  setTermAccount(ap ? (term(ap)?.account ?? null) : undefined);
  if (editing || reordering) return;
  const nav = $("#groups");
  const ag = activeGroupId();
  nav.innerHTML = cfg.groups
    .map((g, gi) => {
      const terms = cfg.terminals.filter((t) => t.groupId === g.id);
      const collapsed = layout.collapsed[g.id];
      const nWait = terms.filter((t) => agentState(t.id) === "waiting").length;
      const nBusy = terms.filter((t) => agentState(t.id) === "busy").length;
      const nDone = terms.filter((t) => agentState(t.id) === "done").length;
      return `
      <div class="group ${g.id === ag ? "active" : ""}" data-gid="${g.id}">
        <div class="group-head" style="--c:${g.color}">
          <button class="chev" data-act="collapse" title="${collapsed ? t("Expandir") : t("Recolher")}">${icon(collapsed ? "chevronRight" : "chevronDown", 14)}</button>
          <span class="dot"></span>
          <span class="gname" data-act="select" title="Alt+${gi + 1}">${esc(g.name)}</span>
          <span class="count">
            ${nWait ? `<b class="pill s-waiting" title="${t("aguardando você")}">${nWait}</b>` : ""}
            ${nBusy ? `<b class="pill s-busy" title="${t("processando")}">${nBusy}</b>` : ""}
            ${nDone ? `<b class="pill s-done" title="${t("concluído (não visto)")}">${nDone}</b>` : ""}
            ${horasChip(g.id)}
            <span class="num">${terms.length}</span>
          </span>
          <span class="gactions">
            <button class="icon" data-act="edit" title="${t("Editar grupo")}">${icon("settings", 14)}</button>
            <button class="icon" data-act="new" title="${t("Novo terminal")}">${icon("plus", 15)}</button>
          </span>
        </div>
        ${collapsed ? "" : `<ul>${terms.map((t) => termItem(t.id, t.title, t.cwd, t.id === ap && g.id === ag)).join("")}</ul>`}
      </div>`;
    })
    .join("");
  updateWindowTitle();
}

function termItem(tid: string, title: string, cwd: string, active: boolean) {
  const st = status[tid];
  const state = agentState(tid);
  const badge = agentBadge(st);
  const sub = cleanTitle(st) || (st?.path ?? cwd).replace(/^\/home\/[^/]+/, "~");
  const subs = st?.claude?.subagents ?? [];
  const acc = accountById(term(tid)?.account);
  const accTag = acc ? `<span class="acc-tag" title="${t("Conta fixa: {label}", { label: esc(acc.label) })}">@${esc(shortName(acc))}</span>` : "";
  return `<li class="term ${active ? "active" : ""} t-${state}" data-tid="${tid}">
    <div class="trow"><span class="tdot"></span><span class="ttitle" title="${t("Duplo clique para renomear")}">${esc(title)}</span>${accTag}${navIcone(tid)}${badgeHtml(badge)}
    <span class="tactions">
      <button class="icon" data-act="rename" title="${t("Renomear (Ctrl+Shift+R)")}">${icon("pencil", 13)}</button>
      <button class="icon" data-act="close" title="${t("Encerrar")}">${icon("x", 14)}</button>
    </span></div>
    <div class="tsub">${esc(sub)}</div>
    ${stateLine(tid) ? `<div class="tstate">${stateLine(tid)}</div>` : ""}
    ${subs.length ? `<ul class="subs">${subs
      .map(
        (a) => `<li class="sub ${a.finished ? "fin" : "run"}" title="${esc(a.agentType)} · ${esc(a.description)}">
          <span class="sicon">${a.finished ? icon("check", 12) : icon("loader", 12, "spin")}</span>
          <span class="sdesc">${esc(a.description)}</span>
          ${elapsed(a.finished ? a.updatedAt : a.startedAt, "stime")}</li>`,
      )
      .join("")}</ul>` : ""}
  </li>`;
}

/** O que cada ferramenta de navegador está fazendo (o resto mostra o nome dela). */
const NAV_ACOES: [RegExp, string][] = localized(() => [
  [/network/, t("vendo a rede")],
  [/console/, t("lendo o console")],
  [/performance|lighthouse|heapsnapshot/, t("medindo a performance")],
  [/screenshot|snapshot|read_page|get_page_text|find|screencast|gif/, t("olhando a página")],
  [/evaluate|javascript/, t("rodando script na página")],
  [/fill|form|type|press_key|click|hover|drag|upload|dialog|computer/, t("interagindo com a página")],
  [/navigate|new_page|select_page|close_page|list_pages|tabs/, t("navegando")],
  [/wait/, t("esperando a página")],
]);

/** 🌐 só enquanto o Claude está mexendo no navegador (docs/NAVEGADOR_SPEC.md). */
function navIcone(tid: string) {
  const ci = status[tid]?.claude;
  const nav = ci?.navegador;
  if (!api.native || !ligado("navegador") || !ci || !nav || (ci.status !== "busy" && ci.status !== "waiting")) return "";
  const acao = NAV_ACOES.find(([re]) => re.test(nav.acao))?.[1] ?? nav.acao;
  const title = nav.via === "devtools"
    ? t("Usando o navegador pelo Chrome DevTools: {action}", { action: esc(acao) })
    : t("Usando o navegador pela extensão Claude in Chrome: {action}", { action: esc(acao) });
  return `<span class="nav-on via-${nav.via}" title="${title}">${icon("globe", 12)}</span>`;
}

/** Claude/Codex viram símbolo; outros comandos ficam como selo de texto. */
function badgeHtml(badge: string) {
  if (!badge) return "";
  if (badge === "claude") return `<span class="agent-mark a-claude" title="Claude Code">${claudeMark(14)}</span>`;
  if (badge === "codex") return `<span class="agent-mark a-codex" title="Codex">${openaiMark(14)}</span>`;
  return `<span class="badge">${esc(badge)}</span>`;
}

function updateWindowTitle() {
  const tids = cfg.terminals.map((t) => t.id);
  const w = tids.filter((t) => agentState(t) === "waiting").length;
  const b = tids.filter((t) => agentState(t) === "busy").length;
  const parts = [w && t("{n} aguardando", { n: w }), b && t("{n} processando", { n: b })].filter(Boolean);
  document.title = parts.length ? `Coliseu — ${parts.join(", ")}` : "Coliseu";
}

/** Edição inline do nome do terminal na sidebar. */
function inlineRename(tid: string) {
  const span = document.querySelector<HTMLElement>(`li.term[data-tid="${tid}"] .ttitle`);
  const t = term(tid);
  if (!span || !t) return void renameTerminal(tid);
  editing = true;
  const input = document.createElement("input");
  input.className = "rename";
  input.value = t.title;
  span.replaceWith(input);
  input.focus();
  input.select();
  let done = false;
  const finish = async (save: boolean) => {
    if (done) return;
    done = true;
    editing = false;
    const v = input.value.trim();
    if (save && v && v !== t.title) cfg = await api.termUpdate(tid, { title: v });
    render();
    focusActive();
  };
  input.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key === "Enter") void finish(true);
    if (e.key === "Escape") void finish(false);
  };
  input.onblur = () => void finish(true);
  input.onclick = (e) => e.stopPropagation();
}

let lastClick = { tid: "", at: 0 };

let reordering = false;
let justReordered = false;

async function reorderTerminal(tid: string, gid: string, before: string | null) {
  const tm = term(tid);
  if (!tm) return;
  if (gid !== tm.groupId) {
    const tab = tabOfTerm(tid);
    if (tab) tab.panes = tab.panes.filter((p) => p !== tid);
  }
  cfg = await api.termMove(tid, gid, before);
  normalize();
  saveLayout();
  render();
}

$("#groups").addEventListener("mousedown", (ev) => {
  const li = (ev.target as HTMLElement).closest<HTMLElement>("li.term");
  if (MOBILE || ev.button !== 0 || !li || (ev.target as HTMLElement).closest("button, input")) return;
  const tid = li.dataset.tid!;
  const y0 = ev.clientY;
  let started = false;
  let target: { gid: string; before: string | null; mark: HTMLElement; cls: string } | null = null;
  const clear = () => {
    target?.mark.classList.remove(target.cls);
    target = null;
  };
  const move = (e: MouseEvent) => {
    if (!started) {
      if (Math.abs(e.clientY - y0) < 5) return;
      started = true;
      reordering = true;
      li.classList.add("reordering");
      document.body.classList.add("term-dragging");
    }
    e.preventDefault();
    clear();
    const el = document.elementFromPoint(e.clientX, e.clientY) as HTMLElement | null;
    const grp = el?.closest<HTMLElement>(".group");
    const over = el?.closest<HTMLElement>("li.term");
    if (!grp) return;
    if (over && over !== li) {
      const r = over.getBoundingClientRect();
      const after = e.clientY > r.top + r.height / 2;
      const before = after ? (over.nextElementSibling as HTMLElement | null)?.dataset.tid ?? null : over.dataset.tid!;
      if (before === tid) return;
      target = { gid: grp.dataset.gid!, before, mark: over, cls: after ? "drop-after" : "drop-before" };
    } else if (!over) {
      target = { gid: grp.dataset.gid!, before: null, mark: grp.querySelector<HTMLElement>(".group-head")!, cls: "drop-into" };
    }
    target?.mark.classList.add(target.cls);
  };
  const up = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    if (!started) return;
    const drop = target;
    clear();
    li.classList.remove("reordering");
    document.body.classList.remove("term-dragging");
    reordering = false;
    justReordered = true;
    setTimeout(() => (justReordered = false), 0);
    if (drop) void reorderTerminal(tid, drop.gid, drop.before);
    else renderSidebar();
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
});

$("#groups").addEventListener("click", (e) => {
  if (justReordered) return;
  const el = e.target as HTMLElement;
  if (el.closest("input.rename")) return;
  const act = el.closest<HTMLElement>("[data-act]")?.dataset.act;
  const gid = el.closest<HTMLElement>("[data-gid]")?.dataset.gid;
  const tid = el.closest<HTMLElement>("[data-tid]")?.dataset.tid;
  if (tid) {
    if (act === "close") return void closeTerminal(tid);
    if (act === "rename") return inlineRename(tid);
    // Duplo clique detectado manualmente: o 1º clique redesenha a sidebar,
    // então o evento nativo "dblclick" nunca chega no mesmo elemento.
    const now = Date.now();
    const dbl = lastClick.tid === tid && now - lastClick.at < 400;
    lastClick = { tid, at: now };
    activateTerminal(tid);
    if (dbl) inlineRename(tid);
    return;
  }
  if (!gid) return;
  if (act === "new") void newTerminal(gid);
  else if (act === "edit") void editGroup(group(gid));
  else if (act === "collapse") {
    layout.collapsed[gid] = !layout.collapsed[gid];
    saveLayout();
    renderSidebar();
  } else {
    setView("terms");
    layout.activeGroup = gid;
    saveLayout();
    render();
    focusActive();
  }
});
$("#groups").addEventListener("contextmenu", (e) => {
  const tid = (e.target as HTMLElement).closest<HTMLElement>("[data-tid]")?.dataset.tid;
  if (!tid) return;
  e.preventDefault();
  contextMenu(e.clientX, e.clientY, [
    [t("Renomear"), () => inlineRename(tid), "pencil"],
    [t("Mover para grupo…"), () => moveTerminal(tid), "swap"],
    [t("Conta deste terminal…"), () => chooseTermAccount(tid), "user"],
    ...(chatStates.has(tid) || ativo("chat")
      ? ([[chatStates.has(tid) ? t("Voltar ao terminal") : t("Abrir como chat"), () => toggleChat(tid), chatStates.has(tid) ? "terminal" : "message"]] as [string, () => unknown, IconName][])
      : []),
    [t("Encerrar"), () => closeTerminal(tid), "x"],
  ]);
});
$("#add-group").addEventListener("click", () => void editGroup());

function renderTabs() {
  const gid = activeGroupId();
  const g = group(gid);
  const at = activeTab()?.id;
  $("#tabbar").innerHTML =
    (MOBILE ? `<button class="icon drawer-btn" data-act="drawer" title="${t("Menu")}">${icon("menu", 18)}</button>` : "") +
    (g ? `<span class="tg" style="--c:${g.color}"><i></i>${esc(g.name)}</span>` : "") +
    (gid ? tabsOf(gid) : [])
      .map((tb) => {
        const label = tb.panes.map((p) => term(p)?.title ?? "?").join(" │ ");
        const st = worstState(tb.panes);
        return `<div class="tab ${tb.id === at ? "active" : ""} t-${st}" data-tab="${tb.id}" title="${esc(STATE_LABEL[st])}">
          <span class="tdot"></span><span>${esc(label)}</span>
          <button class="icon x" data-act="close-tab" title="${t("Fechar aba")}">${icon("x", 13)}</button></div>`;
      })
      .join("") +
    (gid ? `<button class="icon add" data-act="new-tab" title="${t("Novo terminal (Ctrl+Shift+T)")}">${icon("plus", 15)}</button>
      <span class="spacer"></span>${toolbarButtons()}` : "");
}

/** Botões da barra de abas: os fixos e os dos recursos ligados, pela ordem. */
function toolbarButtons() {
  const fixos: [number, string][] = [
    [20, api.pickImages && !MOBILE ? `<button class="icon" data-act="image" title="${t("Adicionar imagem (ou cole com {key})", { key: IS_MAC ? "⌘V" : "Ctrl+Shift+V" })}">${icon("image", 15)}</button>` : ""],
    [30, micButton()],
    [50, `<button class="icon" data-act="search" title="${t("Buscar no terminal (Ctrl+Shift+F)")}">${icon("search", 15)}</button>`],
    [60, `<button class="icon" data-act="split-row" title="${t("Dividir lado a lado (Ctrl+Shift+D)")}">${icon("splitRight", 15)}</button>`],
    [70, `<button class="icon" data-act="split-col" title="${t("Dividir em cima/baixo (Ctrl+Shift+E)")}">${icon("splitDown", 15)}</button>`],
  ];
  const dosRecursos = ativos().flatMap((r): [number, string][] => (r.botao ? [[r.botao.ordem, r.botao.html()]] : []));
  return [...fixos, ...dosRecursos]
    .sort((a, b) => a[0] - b[0])
    .map(([, h]) => h)
    .join("");
}

$("#tabbar").addEventListener("click", async (e) => {
  const el = e.target as HTMLElement;
  const act = el.closest<HTMLElement>("[data-act]")?.dataset.act;
  const tabId = el.closest<HTMLElement>("[data-tab]")?.dataset.tab;
  if (act === "drawer") return toggleDrawer();
  if (act === "new-tab") return void newTerminal();
  if (act === "split-row") return void newTerminal(activeGroupId(), "row");
  if (act === "split-col") return void newTerminal(activeGroupId(), "col");
  if (act && ativos().some((r) => r.acao?.(act))) {
    if (act === "files") focusActive();
    return;
  }
  if (act === "image") return void insertImages();
  if (act === "voice") return toggleVoice();
  if (act === "search") {
    const id = activePaneId();
    if (id) panes.get(id)?.openSearch();
    return;
  }
  if (act === "close-tab" && tabId) {
    const tab = layout.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    const running = tab.panes.filter((p) => status[p] && !SHELLS.has(status[p].command));
    if (running.length && !(await confirmDialog(t("Esta aba tem {n} processo(s) rodando. Encerrar?", { n: running.length })))) return;
    for (const p of [...tab.panes]) await closeTerminal(p, false);
    return;
  }
  if (tabId) activateTab(tabId);
});
$("#tabbar").addEventListener("dblclick", (e) => {
  const tabId = (e.target as HTMLElement).closest<HTMLElement>("[data-tab]")?.dataset.tab;
  const tab = layout.tabs.find((t) => t.id === tabId);
  const tid = tab && (tab.panes.includes(activePaneId() ?? "") ? activePaneId()! : tab.panes[0]);
  if (tid) void renameTerminal(tid);
});
$("#tabbar").addEventListener("auxclick", (e) => {
  // Clique do meio fecha a aba.
  if (e.button !== 1) return;
  const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-tab]")?.querySelector<HTMLElement>("[data-act=close-tab]");
  btn?.click();
});

// Ditado por voz: usa o /voice do próprio Claude Code (modo "tap": um toque
// começa a gravar, outro para e envia). O botão só manda a tecla do ditado,
// Alt+K (voice:pushToTalk em ~/.claude/keybindings.json), para o terminal.
const VOICE_KEY = "\x1bk";
/** Terminais gravando (pelo que o botão sabe; o envio, ao virar "trabalhando", zera). */
const recording = new Set<string>();

function micButton() {
  const id = activePaneId();
  // Só no app do PC: o microfone é o do PC (pelo navegador seria o de outro aparelho).
  if (!api.native || !id || !status[id]?.claude || chatStates.has(id)) return "";
  const on = recording.has(id);
  return `<button class="icon mic ${on ? "on rec" : ""}" data-act="voice" title="${on ? t("Parar e enviar") : t("Ditar por voz (Alt+K)")}">${icon("mic", 15)}</button>`;
}

function toggleVoice() {
  const id = activePaneId();
  if (!id) return;
  api.termInput(id, VOICE_KEY);
  if (!recording.delete(id)) recording.add(id);
  renderTabs();
  panes.get(id)?.focus();
}

setClaudeCheck((id) => status[id]?.claude?.kind === "claude");

function ensurePane(tid: string) {
  let p = panes.get(tid);
  if (!p) {
    p = new Pane(tid, handleKey, () => {
      recentTerms = touchRecent(recentTerms, tid);
      const tab = tabOfTerm(tid);
      if (unseen.delete(tid)) renderSidebar();
      if (tab && layout.activePane[tab.id] !== tid) {
        layout.activePane[tab.id] = tid;
        saveLayout();
        renderSidebar();
        markActivePane();
      }
    });
    panes.set(tid, p);
  }
  return p;
}

function markActivePane() {
  const ap = activePaneId();
  for (const [id, p] of panes) p.el.classList.toggle("focused", id === ap);
  document.body.classList.toggle("chat-active", !!ap && chatViews.has(ap));
}

// ---------- Modo chat ----------

/** termId → tela de chat (terminal em modo chat). */
const chatViews = new Map<string, ChatView>();
/**
 * Estado por terminal em modo chat. É o MESMO objeto que o ChatView mantém
 * (load/applyState guardam a referência e setMode/setBusy o atualizam): o app
 * no celular lê o modo atual daqui (AppHost.chatState).
 */
const chatStates = new Map<string, ChatState>();

function attachChat(tid: string) {
  const p = panes.get(tid);
  if (!p) return; // o painel ainda não foi criado: renderWorkspace anexa depois
  let v = chatViews.get(tid);
  if (!v) {
    v = new ChatView(tid, () => void toggleChat(tid), toast);
    chatViews.set(tid, v);
  }
  if (v.el.parentElement !== p.el) p.el.appendChild(v.el);
  p.el.classList.add("chat-mode");
  void v.load(chatStates.get(tid));
  markActivePane();
  renderTabs();
}

function detachChat(tid: string) {
  // No celular, voltar ao terminal (daqui ou de outro aparelho) vale como
  // escolha: esse terminal não reabre sozinho como chat.
  if (MOBILE && chatStates.has(tid)) preferTerminal(tid, true);
  const v = chatViews.get(tid);
  v?.el.remove();
  chatViews.delete(tid);
  chatStates.delete(tid);
  const p = panes.get(tid);
  if (p) {
    p.el.classList.remove("chat-mode");
    requestAnimationFrame(() => p.fitNow());
  }
  markActivePane();
  renderTabs();
}

let chatBusy = false;

/** Terminal ⇄ chat. */
async function toggleChat(tid = activePaneId()) {
  if (!tid || chatBusy) return;
  chatBusy = true;
  try {
    if (chatStates.has(tid)) {
      await api.chatClose(tid);
      detachChat(tid);
      focusActive();
    } else {
      const st = await api.chatOpen(tid);
      preferTerminal(tid, false);
      chatStates.set(tid, st);
      attachChat(tid);
      focusActive();
    }
  } catch (e) {
    toast(String(e));
  } finally {
    chatBusy = false;
  }
}

// No celular o padrão é o chat: o terminal ativo com o Claude parado abre como
// chat sozinho, a menos que o usuário tenha voltado ao terminal nele.
const PREF_KEY = "coliseu.terminalPreferred";
const terminalPreferred = new Set<string>(
  (() => {
    try {
      return JSON.parse(localStorage.getItem(PREF_KEY) ?? "[]") as string[];
    } catch {
      return [];
    }
  })(),
);

function preferTerminal(tid: string, on: boolean) {
  if (on) terminalPreferred.add(tid);
  else terminalPreferred.delete(tid);
  try {
    localStorage.setItem(PREF_KEY, JSON.stringify([...terminalPreferred]));
  } catch {
    /* ignora */
  }
}

/**
 * Só age depois de um gesto no celular (abrir a página, trocar de terminal,
 * voltar para a aba): o polling sozinho nunca converte o terminal, senão o
 * celular parado na mesa tiraria o Claude de quem está usando o desktop.
 * Se o Claude estava processando, o candidato espera ele parar.
 */
let autoCandidate: string | null = null;

function maybeAutoChat(fromUser = false) {
  if (!MOBILE) return;
  if (isAppHome()) return; // no app, só a conversa aberta vira chat
  if (fromUser) autoCandidate = activePaneId() ?? null;
  const tid = autoCandidate;
  if (!tid || tid !== activePaneId() || document.visibilityState !== "visible") return;
  if (chatBusy || view !== "terms") return;
  if (chatStates.has(tid) || terminalPreferred.has(tid)) return void (autoCandidate = null);
  const c = status[tid]?.claude;
  if (c?.kind !== "claude") return void (autoCandidate = null);
  if (c.status !== "idle") return; // processando/aguardando: tenta quando parar
  autoCandidate = null;
  void toggleChat(tid);
}

function onChatEvent(e: import("./transport").ChatEvent) {
  if (e.ev === "opened") {
    chatStates.set(e.chatId, e.state);
    attachChat(e.chatId);
  }
  const v = chatViews.get(e.chatId);
  if (v) {
    v.trackPending(e);
    v.handle(e);
  }
  // Pedidos pendentes também no estado (o app no celular mostra "aguardando você").
  const st = chatStates.get(e.chatId);
  if (st && e.ev === "permission" && !st.pending.some((p) => p.requestId === e.requestId)) st.pending.push(e);
  if (st && e.ev === "permission_resolved") st.pending = st.pending.filter((p) => p.requestId !== e.requestId);
  if (st && e.ev === "state") st.busy = !!e.busy;
  // Sem tela de chat aberta neste aparelho, ninguém mais atualiza o modo.
  if (st && e.ev === "mode" && typeof e.mode === "string") st.mode = e.mode;

  if (e.ev === "closed") {
    if (e.error) toast(e.resumedTerminal ? t("Chat encerrado: {error} — a conversa foi retomada no terminal.", { error: String(e.error) }) : t("Chat encerrado: {error}", { error: String(e.error) }));
    else if (e.resumedTerminal) toast(t("O chat foi encerrado; a conversa foi retomada no terminal."));
    detachChat(e.chatId);
  }
  // O backend põe o chat no status (terms_status): lê agora, sem esperar o
  // próximo ciclo de 1,5 s. Assim o "trabalhando" é visto mesmo numa resposta
  // curta, e "concluído"/notificação saem do mesmo lugar de sempre (pollStatus).
  if (["opened", "closed", "state", "permission", "permission_resolved"].includes(e.ev)) void pollStatus(true);
}

function renderWorkspace() {
  const ws = $("#workspace");
  const at = activeTab();
  for (const tab of layout.tabs) {
    let el = tabEls.get(tab.id);
    if (!el) {
      el = document.createElement("div");
      el.className = "tabview";
      tabEls.set(tab.id, el);
      ws.appendChild(el);
    }
    const visible = tab.id === at?.id;
    el.style.display = visible ? "flex" : "none";
    el.style.flexDirection = tab.dir === "row" ? "row" : "column";
    if (!visible && !tab.panes.some((p) => panes.has(p))) continue; // lazy

    // Reconstrói a ordem: pane, divisor, pane...
    const want: HTMLElement[] = [];
    tab.panes.forEach((tid, i) => {
      if (i > 0) want.push(divider(tab, i - 1));
      const p = ensurePane(tid);
      if (chatStates.has(tid) && !chatViews.has(tid)) queueMicrotask(() => attachChat(tid));
      p.el.style.flex = `${tab.sizes?.[i] ?? 1} 1 0`;
      want.push(p.el);
    });
    const same = want.length === el.children.length && want.every((w, i) => w === el!.children[i]);
    if (!same) el.replaceChildren(...want);
    if (visible) for (const tid of tab.panes) panes.get(tid)!.open();
  }
  const empty = $("#workspace .empty");
  if (!at) {
    if (!empty) {
      const d = document.createElement("div");
      d.className = "empty";
      const g = group(activeGroupId());
      d.innerHTML = `<div class="empty-icon">${icon("terminal", 28)}</div>
        <h2>${g ? esc(g.name) : "Coliseu"}</h2>
        <p>${t("Nenhum terminal aberto neste grupo.")}</p>
        <button class="primary" data-act="new">${icon("plus", 15)} ${t("Novo terminal")} <kbd>Ctrl Shift T</kbd></button>`;
      d.querySelector("button")!.onclick = () => void newTerminal();
      ws.appendChild(d);
    }
  } else empty?.remove();
  requestAnimationFrame(() => at?.panes.forEach((p) => panes.get(p)?.fitNow()));
  markActivePane();
}

function divider(tab: Tab, i: number) {
  const d = document.createElement("div");
  d.className = `divider ${tab.dir}`;
  d.onmousedown = (ev) => {
    ev.preventDefault();
    const parent = d.parentElement!;
    const els = tab.panes.map((p) => panes.get(p)!.el);
    const rect = (el: HTMLElement) => el.getBoundingClientRect();
    const horiz = tab.dir === "row";
    const total = els.reduce((s, el) => s + (horiz ? rect(el).width : rect(el).height), 0);
    const sizes = els.map((el) => ((horiz ? rect(el).width : rect(el).height) / total) * els.length);
    const start = horiz ? ev.clientX : ev.clientY;
    const a0 = sizes[i], b0 = sizes[i + 1];
    parent.classList.add("dragging");
    const move = (m: MouseEvent) => {
      const delta = (((horiz ? m.clientX : m.clientY) - start) / total) * els.length;
      const a = Math.max(0.15, Math.min(a0 + b0 - 0.15, a0 + delta));
      sizes[i] = a;
      sizes[i + 1] = a0 + b0 - a;
      els[i].style.flex = `${sizes[i]} 1 0`;
      els[i + 1].style.flex = `${sizes[i + 1]} 1 0`;
    };
    const up = () => {
      parent.classList.remove("dragging");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      tab.sizes = sizes;
      saveLayout();
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  return d;
}

function readableOn(hex: string) {
  const n = parseInt(hex.slice(1), 16);
  const lin = (c: number) => ((c /= 255) <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  const l = 0.2126 * lin((n >> 16) & 255) + 0.7152 * lin((n >> 8) & 255) + 0.0722 * lin(n & 255);
  return l > 0.35 ? "#0b0b0e" : "#ffffff";
}

function applyGroupAccent() {
  const main = $("#main");
  const color = normalizeHex(group(activeGroupId())?.color ?? "");
  if (!color) {
    for (const k of ["--accent", "--accent-hover", "--accent-fg", "--accent-soft"]) main.style.removeProperty(k);
    return;
  }
  main.style.setProperty("--accent", color);
  main.style.setProperty("--accent-hover", `color-mix(in srgb, ${color} 82%, #fff)`);
  main.style.setProperty("--accent-fg", readableOn(color));
  main.style.setProperty("--accent-soft", `color-mix(in srgb, ${color} 14%, transparent)`);
}

function render() {
  normalize();
  applyGroupAccent();
  renderSidebar();
  renderTabs();
  renderWorkspace();
  renderFiles();
  renderNotes();
}

// ---------- Diálogos ----------

type Field = { key: string; label: string; value: string; type?: string; options?: [string, string][] };

const accountOption = (a: Account): [string, string] => [a.id, `${shortName(a)} (${a.label})`];

function groupAccounts(g?: Group): Account[] {
  const allowed = g?.accounts ?? [];
  return allowed.length ? accounts.filter((a) => allowed.includes(a.id)) : accounts;
}

function termAccountOptions(g?: Group): [string, string][] {
  const opts = groupAccounts(g).map(accountOption);
  return g?.accounts?.length ? opts : [["", t("Seguir a conta global")], ...opts];
}

function normalizeHex(v: string): string | null {
  const m = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(v.trim());
  if (!m) return null;
  const h = m[1].length === 3 ? [...m[1]].map((c) => c + c).join("") : m[1];
  return `#${h.toLowerCase()}`;
}

function formDialog(title: string, fields: Field[], extra?: string): Promise<Record<string, string> | "extra" | null> {
  return new Promise((resolve) => {
    const root = $("#modal-root");
    root.innerHTML = `<div class="backdrop"><form class="modal form">
      <div class="mhead"><h3>${esc(title)}</h3></div>
      ${fields
        .map((f) =>
          f.type === "checks"
            ? `<fieldset class="checks"><span class="label">${esc(f.label)}</span>${(f.options ?? [])
                .map(([v, l]) => `<label><input type="checkbox" name="${f.key}" value="${esc(v)}" ${f.value.split(",").includes(v) ? "checked" : ""} /><span>${esc(l)}</span></label>`)
                .join("")}</fieldset>`
            : f.options
            ? `<label><span class="label">${esc(f.label)}</span><select name="${f.key}">${f.options
                .map(([v, l]) => `<option value="${esc(v)}" ${v === f.value ? "selected" : ""}>${esc(l)}</option>`)
                .join("")}</select></label>`
            : f.type === "color"
              ? `<label><span class="label">${esc(f.label)}</span><span class="color-row"><input type="color" data-color-for="${f.key}" value="${esc(normalizeHex(f.value) ?? "#a855f7")}" aria-label="${t("Seletor de cor")}" /><input name="${f.key}" type="text" class="hex-input" value="${esc(normalizeHex(f.value) ?? f.value)}" maxlength="7" spellcheck="false" autocomplete="off" placeholder="#a855f7" aria-label="${t("Cor em hex")}" /></span></label>`
              : f.type === "folder"
              ? `<label><span class="label">${esc(f.label)}</span><span class="folder-row"><input name="${f.key}" type="text" value="${esc(f.value)}" />${api.native ? `<button type="button" data-pick="${f.key}">📁 ${t("Escolher…")}</button>` : ""}</span></label>`
              : `<label><span class="label">${esc(f.label)}</span><input name="${f.key}" type="${f.type ?? "text"}" value="${esc(f.value)}" /></label>`,
        )
        .join("")}
      <div class="actions">
        ${extra ? `<button type="button" class="danger" data-act="extra">${esc(extra)}</button>` : ""}
        <span class="spacer"></span>
        <button type="button" data-act="cancel">${t("Cancelar")}</button>
        <button type="submit" class="primary">${t("Salvar")}</button>
      </div></form></div>`;
    const form = root.querySelector("form")!;
    const done = (v: Record<string, string> | "extra" | null) => {
      root.innerHTML = "";
      resolve(v);
      focusActive();
    };
    form.querySelectorAll<HTMLInputElement>("[data-color-for]").forEach((picker) => {
      const text = form.querySelector<HTMLInputElement>(`input[name="${picker.dataset.colorFor}"]`)!;
      picker.oninput = () => {
        text.value = picker.value;
        text.classList.remove("invalid");
      };
      text.oninput = () => {
        const hex = normalizeHex(text.value);
        text.classList.toggle("invalid", !hex && text.value.trim() !== "");
        if (hex) picker.value = hex;
      };
      text.onblur = () => {
        const hex = normalizeHex(text.value);
        if (hex) text.value = hex;
      };
    });
    form.onsubmit = (e) => {
      e.preventDefault();
      const bad = [...form.querySelectorAll<HTMLInputElement>(".hex-input")].find((i) => !normalizeHex(i.value));
      if (bad) {
        bad.classList.add("invalid");
        bad.focus();
        bad.select();
        return;
      }
      form.querySelectorAll<HTMLInputElement>(".hex-input").forEach((i) => (i.value = normalizeHex(i.value)!));
      const data = new FormData(form);
      const values = Object.fromEntries(data) as Record<string, string>;
      fields.filter((f) => f.type === "checks").forEach((f) => (values[f.key] = data.getAll(f.key).join(",")));
      done(values);
    };
    form.querySelector<HTMLElement>("[data-act=cancel]")!.onclick = () => done(null);
    form.querySelector<HTMLElement>("[data-act=extra]")?.addEventListener("click", () => done("extra"));
    // Seletor de pastas do sistema; o nome vazio vem da pasta escolhida.
    form.querySelectorAll<HTMLElement>("[data-pick]").forEach((b) => (b.onclick = async () => {
      const input = form.querySelector<HTMLInputElement>(`input[name="${b.dataset.pick}"]`)!;
      const dir = await api.pickFolder(input.value).catch(() => null);
      if (!dir) return;
      input.value = dir;
      const name = form.querySelector<HTMLInputElement>('input[name="name"]');
      if (name && !name.value.trim()) name.value = dir.split("/").filter((p) => p && p !== "~").pop() ?? "";
    }));
    // Corpo em bloco: um handler on* que devolve false cancela a tecla (nada se digitava).
    form.onkeydown = (e) => {
      if (e.key === "Escape") done(null);
    };
    const first = form.querySelector<HTMLInputElement>("input,select");
    first?.focus();
    if (first instanceof HTMLInputElement) first.select();
  });
}

function confirmDialog(html: string): Promise<boolean> {
  return new Promise((resolve) => {
    const root = $("#modal-root");
    root.innerHTML = `<div class="backdrop"><div class="modal confirm" tabindex="-1"><p>${html}</p>
      <div class="actions"><span class="spacer"></span><button data-v="0">${t("Cancelar")}</button><button class="danger" data-v="1">${t("Encerrar")}</button></div></div></div>`;
    const m = root.querySelector<HTMLElement>(".modal")!;
    const done = (v: boolean) => {
      root.innerHTML = "";
      resolve(v);
      focusActive();
    };
    m.querySelectorAll<HTMLElement>("[data-v]").forEach((b) => (b.onclick = () => done(b.dataset.v === "1")));
    m.onkeydown = (e) => {
      if (e.key === "Escape") done(false);
      if (e.key === "Enter") done(true);
    };
    m.querySelector<HTMLElement>(".danger")!.focus();
  });
}

const choiceDialog = escolher;

function contextMenu(x: number, y: number, items: [string, () => unknown, IconName?][]) {
  document.querySelector(".ctx")?.remove();
  const m = document.createElement("div");
  m.className = "ctx";
  m.style.left = `${x}px`;
  m.style.top = `${y}px`;
  for (const [label, fn, ic] of items) {
    const b = document.createElement("button");
    b.innerHTML = `${ic ? icon(ic, 14) : "<i class='i'></i>"}<span>${esc(label)}</span>`;
    if (label === t("Encerrar")) b.classList.add("danger-item");
    b.onclick = () => {
      m.remove();
      void fn();
    };
    m.appendChild(b);
  }
  document.body.appendChild(m);
  // Não deixa o menu sair da tela.
  const r = m.getBoundingClientRect();
  if (r.right > innerWidth - 8) m.style.left = `${innerWidth - r.width - 8}px`;
  if (r.bottom > innerHeight - 8) m.style.top = `${innerHeight - r.height - 8}px`;
  setTimeout(() => window.addEventListener("click", () => m.remove(), { once: true }));
}

function toast(msg: string, ms = 4000) {
  const t = document.createElement("div");
  t.className = "toast";
  t.textContent = msg;
  document.body.appendChild(t);
  setTimeout(() => t.remove(), ms);
}

// ---------- Tela de PRs ----------

/** "terms" ou a tela de um recurso (`#<id>-view`: "prs", "file", "run"). */
let view = "terms";
const TELAS: Recurso[] = [];

function setView(v: string) {
  // Tela de recurso desligado: volta aos terminais.
  if (v !== "terms" && !ativos().some((r) => r.tela?.id === v)) v = "terms";
  view = v;
  $("#tabbar").hidden = v !== "terms";
  $("#workspace").hidden = v !== "terms";
  for (const r of TELAS) {
    const id = r.tela!.id;
    $(`#${id}-view`).hidden = v !== id;
    document.body.classList.toggle(`view-${id}`, v === id);
  }
  ativos().find((r) => r.tela?.id === v)?.tela?.abrir?.();
  renderNav();
  if (v === "terms") {
    requestAnimationFrame(() => panes.forEach((p) => p.fitNow()));
    focusActive();
  }
}

function renderNav() {
  if (MOBILE) appRefresh();
  // Um item por recurso ligado que tem lugar na barra (Pull requests, Arquivos, Janelas, Docker).
  $("#side-nav").innerHTML = ativos()
    .filter((r) => r.nav && (r.nav.visivel?.() ?? true))
    .map((r) => {
      const n = r.nav!;
      const ic = r.marca ? r.marca(15) : icon(n.icone, 15);
      return `<button class="nav-item ${n.ativo?.() ? "on" : ""}" data-recurso="${r.id}" title="${esc(n.titulo)}">${ic}<span>${esc(n.rotulo)}</span>${n.extra?.() ?? ""}</button>`;
    })
    .join("");
}

function notifyPr(title: string, body: string) {
  const n = settings.notify;
  const desktop = !(windowFocused && n.onlyUnfocused && !settings.prs.notifyFocused);
  const push = n.push && awayFromDesktop();
  if (!desktop && !push) return;
  api.notify(title, body, undefined, n.sound, push, desktop);
}

// ---------- Aparência ----------

function applyLook() {
  const ui = settings.ui;
  applyTheme(ui.theme);
  // No celular a tela é estreita: fonte menor para caber mais colunas.
  const size = MOBILE ? Math.min(ui.termFontSize, 13) : ui.termFontSize;
  setLook({
    theme: TERM_THEMES[ui.theme] ?? TERM_THEMES.preto,
    fontFamily: fontCss(ui.termFont, ui.termFontCustom),
    fontSize: size,
    lineHeight: ui.termLineHeight,
    cursorBlink: ui.termCursorBlink,
    fontWeight: ui.termThicken ? "500" : "normal",
    fontWeightBold: ui.termThicken ? "700" : "bold",
  });
}

// ---------- Celular (acesso remoto pelo navegador) ----------

const IS_MAC = navigator.userAgent.includes("Mac");

function toggleDrawer(open = !document.body.classList.contains("drawer-open")) {
  document.body.classList.toggle("drawer-open", open);
}

let ctrlLatch = false;

function setupMobile() {
  document.body.classList.add("mobile");
  // Teclado virtual: a página ocupa só a área visível acima dele (reforço
  // para navegadores que ignoram interactive-widget=resizes-content).
  const vv = window.visualViewport;
  if (vv) {
    const fit = () => {
      document.body.style.height = `${vv.height}px`;
      window.scrollTo(0, 0);
    };
    vv.addEventListener("resize", fit);
    fit();
  }
  // Voltou para a aba / desbloqueou a tela: reassume o tamanho do terminal.
  document.addEventListener("visibilitychange", () => {
    const id = activePaneId();
    if (document.visibilityState === "visible" && id && view === "terms") panes.get(id)?.claim();
    if (document.visibilityState === "visible") maybeAutoChat(true);
  });

  // Barra de teclas extras acima do teclado virtual.
  const KEYS: [string, string, string?][] = [
    ["Esc", "\x1b"],
    ["Tab", "\t"],
    ["Ctrl", "ctrl"],
    ["↑", "\x1b[A"],
    ["↓", "\x1b[B"],
    ["←", "\x1b[D"],
    ["→", "\x1b[C"],
    [t("⏎ linha"), "\x1b\r", t("Nova linha no Claude/Codex")],
    ["^C", "\x03", t("Interromper")],
    [t("Colar"), "paste"],
  ];
  const bar = document.createElement("div");
  bar.id = "keybar";
  bar.innerHTML = KEYS.map(([l, k, t]) => `<button data-key="${encodeURIComponent(k)}" ${t ? `title="${t}"` : ""}>${l}</button>`).join("");
  $("#main").appendChild(bar);
  // pointerdown + preventDefault: não tira o foco do terminal (teclado continua aberto).
  bar.addEventListener("pointerdown", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-key]");
    if (!b) return;
    e.preventDefault();
    const k = decodeURIComponent(b.dataset.key!);
    const id = activePaneId();
    if (!id) return;
    if (k === "ctrl") {
      ctrlLatch = !ctrlLatch;
      b.classList.toggle("on", ctrlLatch);
    } else if (k === "paste") void paste();
    else api.termInput(id, k);
  });
  setInputFilter((d) => {
    if (!ctrlLatch || d.length !== 1) return d;
    ctrlLatch = false;
    bar.querySelector('[data-key="ctrl"]')?.classList.remove("on");
    const c = d.toLowerCase().charCodeAt(0);
    return c >= 97 && c <= 122 ? String.fromCharCode(c - 96) : d; // Ctrl+letra
  });
}

// ---------- App no celular (docs/MOBILE_SPEC.md) ----------

const appHost: AppHost = {
  groups: () => cfg.groups,
  terminals: () => cfg.terminals,
  status: (tid) => status[tid],
  state: (tid) => agentState(tid),
  run: (tid) => runs[tid],
  // O nome que o usuário deu ao terminal (não o da sessão do Claude).
  title: (tid) => term(tid)?.title || t("Terminal"),
  activeId: () => activePaneId(),
  activate: (tid) => activateTerminal(tid),
  newTerminal: (groupId) => newTerminal(groupId),
  rename: (tid) => renameTerminal(tid),
  close: async (tid) => {
    const was = activePaneId() === tid;
    await closeTerminal(tid);
    if (was && !term(tid)) goHome();
  },
  isChat: (tid) => chatStates.has(tid),
  toggleChat: (tid) => toggleChat(tid),
  chatState: (tid) => chatStates.get(tid),
  setChatMode: async (tid, mode) => {
    try {
      await api.chatSetMode(tid, mode);
    } catch (e) {
      toast(String(e));
    }
  },
  focus: () => focusActive(),
  toast: (msg) => toast(msg),
};

function setupApp() {
  initApp(appHost);
  setUsageListener(appRefresh);
  // Notificação tocada com o app já aberto: vai para a conversa daquele terminal.
  void initPush((tid) => {
    if (term(tid)) openConvo(tid);
  }).then(appRefresh);
  addTab(homeTab(appHost));
  addTab(prsTab(appHost)); // some/aparece com a configuração (AppTab.enabled)
  addTab(accountsTab(appHost));
  setConvoBar(createConvoBar(appHost));
}

// ---------- Sincronização entre aparelhos ----------

let cfgVersion = 0;

/** Outro aparelho (desktop ↔ celular) mudou terminais/grupos/configurações: recarrega. */
async function syncFromOtherDevice() {
  try {
    const v = await api.stateVersion();
    if (cfgVersion && v !== cfgVersion && !editing) {
      const next = await api.stateGet();
      cfg = { ...next, layout: cfg.layout };
      loadSettings(next.settings);
      applyLook();
      normalize();
      render();
    }
    cfgVersion = v;
  } catch {
    /* conexão oscilando */
  }
}

// ---------- Largura da sidebar ----------

const SIDEBAR_DEFAULT = 260;
const SIDEBAR_MIN = 180;
const SIDEBAR_MAX = 600;

function applySidebarWidth(w: number) {
  document.documentElement.style.setProperty("--sidebar-w", `${w}px`);
}

function initSidebarResize() {
  applySidebarWidth(layout.sidebarWidth ?? SIDEBAR_DEFAULT);
  const handle = document.createElement("div");
  handle.className = "sidebar-resize";
  handle.title = t("Arraste para ajustar · duplo clique para o tamanho padrão");
  $("#sidebar").appendChild(handle);

  handle.addEventListener("mousedown", (ev) => {
    ev.preventDefault();
    const startX = ev.clientX;
    const startW = $("#sidebar").getBoundingClientRect().width;
    document.body.classList.add("resizing-sidebar");
    const move = (m: MouseEvent) => {
      const w = Math.round(Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, startW + m.clientX - startX)));
      layout.sidebarWidth = w;
      applySidebarWidth(w);
    };
    const up = () => {
      document.body.classList.remove("resizing-sidebar");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      saveLayout();
      panes.forEach((p) => p.fitNow());
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  });
  handle.addEventListener("dblclick", () => {
    layout.sidebarWidth = undefined;
    applySidebarWidth(SIDEBAR_DEFAULT);
    saveLayout();
    panes.forEach((p) => p.fitNow());
  });
}

// ---------- Boot ----------

api.onChatEvent(onChatEvent);

api.onTermExit(({ id, gone }) => {
  if (id.startsWith("proc-")) return;
  if (gone) {
    if (settings.notify.exited) notifyTerm(id, t("Terminal encerrado"), term(id)?.cwd ?? "");
    removePane(id);
  } else {
    // Cliente caiu mas a sessão vive: reconecta.
    const p = panes.get(id);
    if (p) {
      p.markDetached();
      setTimeout(() => p.el.isConnected && void p.attach(), 300);
    }
  }
});

// ---------- Notificações ----------

let windowFocused = document.hasFocus();
window.addEventListener("focus", () => (windowFocused = true));
window.addEventListener("blur", () => (windowFocused = false));

/** Último uso do teclado/mouse no desktop (para saber se a pessoa saiu do computador). */
let lastInput = Date.now();
for (const ev of ["keydown", "pointerdown", "pointermove", "wheel"]) {
  window.addEventListener(ev, () => (lastInput = Date.now()), { capture: true, passive: true });
}
/** Ninguém no computador: janela sem foco ou parada há 2 min (a janela pode ter ficado na frente). */
const awayFromDesktop = () => !windowFocused || Date.now() - lastInput > 2 * 60_000;

/** Início de comandos que não são shell/agente, para "comando longo terminou". */
const cmdStart: Record<string, { cmd: string; at: number }> = {};
const AGENT_CMDS = /^(claude|codex)$/;

const agentName = (kind?: string) => (kind === "codex" ? "Codex" : "Claude");

function notifyTerm(tid: string, title: string, body: string) {
  const n = settings.notify;
  const t = term(tid);
  if (t && n.mutedGroups.includes(t.groupId)) return;
  const desktop = !(windowFocused && (n.onlyUnfocused || tid === activePaneId()));
  // Celular: só quando a pessoa não está no computador (regra própria, ver awayFromDesktop).
  const push = n.push && awayFromDesktop();
  if (!desktop && !push) return;
  const g = group(t?.groupId);
  const where = t ? `${g ? `[${g.name}] ` : ""}${t.title}` : "";
  api.notify(where ? `${title} — ${where}` : title, body, tid, n.sound, push, desktop);
}

function detectEvents(prev: Record<string, TermStatus>, next: Record<string, TermStatus>) {
  const n = settings.notify;
  const now = Date.now();
  for (const [tid, st] of Object.entries(next)) {
    const before = prev[tid];
    if (!before) continue; // 1º poll ou terminal novo: sem transição
    const a = before.claude, b = st.claude;

    if (n.waiting && b?.status === "waiting" && a?.status !== "waiting") {
      const why = b.waitingFor ? (WAITING_LABEL[b.waitingFor] ?? b.waitingFor) : t("precisa de você");
      notifyTerm(tid, t("Aguardando você"), `${b.name ?? agentName(b.kind)}: ${why}`);
    }
    // Só a sessão principal: com subagentes ainda rodando, cada relatório que chega
    // faz o Claude trabalhar um pouco e parar de novo — avisa quando o último acabar.
    if (n.done && a?.status === "busy" && (b?.status === "idle" || b?.status === "shell") && !b.subagents.some((x) => !x.finished)) {
      notifyTerm(tid, t("{agent} concluiu", { agent: agentName(b.kind) }), b.name ?? t("Pronto para a próxima instrução"));
    }
    if (n.subagent && a && b && a.sessionId === b.sessionId) {
      const still = new Set(b.subagents.map((x) => x.id));
      for (const sa of a.subagents) {
        if (!still.has(sa.id)) notifyTerm(tid, t("Subagent concluído"), sa.description);
      }
    }
    // Comando longo (não-agente) terminou.
    const cmd = st.command;
    const running = !SHELLS.has(cmd) && !AGENT_CMDS.test(cmd);
    const started = cmdStart[tid];
    if (started && started.cmd !== cmd) {
      const secs = Math.round((now - started.at) / 1000);
      if (n.longCmd && secs >= n.longCmdSecs) notifyTerm(tid, t("Comando terminou"), `${started.cmd} (${ago(started.at)})`);
      delete cmdStart[tid];
    }
    if (running && !cmdStart[tid]) cmdStart[tid] = { cmd, at: now };
  }
}

let lastRender = 0;
let horas: Record<string, Record<string, number>> = {};
let horasLidas = 0;

function diaLocal(d: Date) {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

function fmtHoras(seg: number) {
  const m = Math.round(seg / 60);
  return m < 60 ? `${m}min` : `${Math.floor(m / 60)}h${String(m % 60).padStart(2, "0")}`;
}

function horasChip(gid: string) {
  const dias = Object.entries(horas[gid] ?? {});
  if (!dias.length) return "";
  const now = new Date();
  const hoje = diaLocal(now);
  const semana = diaLocal(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 6));
  const mes = hoje.slice(0, 8);
  let h = 0, s = 0, m = 0, total = 0;
  for (const [d, v] of dias) {
    total += v;
    if (d === hoje) h += v;
    if (d >= semana) s += v;
    if (d.startsWith(mes)) m += v;
  }
  const title = t("Horas com o Claude processando: hoje {h} · 7 dias {s} · este mês {m} · total {total}", {
    h: fmtHoras(h),
    s: fmtHoras(s),
    m: fmtHoras(m),
    total: fmtHoras(total),
  });
  return `<span class="horas" title="${esc(title)}">${icon("clock", 11)}${fmtHoras(h)}</span>`;
}
/** Recursos que acompanham as transições do status (Host.aoStatus). */
const statusOuvintes = new Set<(antes: Record<string, TermStatus>, depois: Record<string, TermStatus>) => void>();

/** Terminal à vista agora (no app, na home, nenhum: o painel ativo fica escondido). */
const viewingPane = () => (document.hasFocus() && !isAppHome() ? activePaneId() : undefined);
const isAppHome = () => MOBILE && document.body.classList.contains("app") && currentScreen() === "home";

let inflight: Promise<void> | null = null;
let pollAgain = false;

/**
 * Lê o status dos terminais. Uma leitura por vez: com outra em andamento,
 * devolve a mesma promessa; `again` (eventos do chat) pede mais uma logo depois,
 * o ciclo de 1,5 s só pula.
 */
function pollStatus(again = false): Promise<void> {
  if (inflight) {
    if (again) pollAgain = true;
    return inflight;
  }
  inflight = readStatus().finally(() => {
    inflight = null;
    if (pollAgain) {
      pollAgain = false;
      void pollStatus();
    }
  });
  return inflight;
}

async function readStatus() {
  try {
    // Conexão morrendo pode nunca responder: sem limite, travaria as próximas leituras.
    const next = await Promise.race([
      api.termsStatus(),
      new Promise<never>((_, rej) => setTimeout(() => rej(new Error("tempo esgotado")), 10_000)),
    ]);
    // Transições: terminou de processar fora da vista → "concluído (não visto)".
    const viewing = viewingPane();
    for (const [tid, st] of Object.entries(next)) {
      const before = status[tid]?.claude?.status;
      const after = st.claude?.status;
      const stopped = after === "idle" || after === "shell";
      if (before === "busy" && stopped && tid !== viewing) unseen.add(tid);
      if (!stopped) unseen.delete(tid);
      if (after === "busy") recording.delete(tid); // enviou: o ditado acabou
    }
    for (const tid of unseen) if (!next[tid]?.claude) unseen.delete(tid);
    if (Date.now() - horasLidas > 30_000) {
      horasLidas = Date.now();
      horas = await api.workHours().catch(() => horas);
    }
    detectEvents(status, next);
    for (const cb of statusOuvintes) cb(status, next);
    trackStates(next);
    const changed = JSON.stringify(next) !== JSON.stringify(status);
    status = next;
    // Re-render só quando muda (ou a cada 15s para atualizar os tempos),
    // para não "engolir" cliques no meio de um redesenho.
    if (changed || Date.now() - lastRender > 15000) {
      lastRender = Date.now();
      renderSidebar();
      renderTabs();
    }
    maybeAutoChat();
  } catch {
    /* ignora */
  }
}

async function boot() {
  // Celular: esconde o layout do desktop desde o início (a casca entra depois).
  if (MOBILE) document.body.classList.add("app");
  // O convite de instalação do Chrome chega cedo: precisa estar ouvindo antes.
  if (MOBILE) initInstall(() => appRefresh());
  cfg = await api.stateGet();
  cfgVersion = await api.stateVersion().catch(() => 0);
  for (const st of await api.chatStates().catch(() => [] as ChatState[])) chatStates.set(st.termId, st);
  setInterval(() => void syncFromOtherDevice(), 2000);
  if (MOBILE) setupMobile();
  loadSettings(cfg.settings);
  applyLook();
  $("#open-settings").innerHTML = icon("settings", 16);
  $("#add-group").innerHTML = icon("plus", 15);
  setProjects({
    groups: () => cfg.groups,
    assign: async (accountId, groupIds) => {
      const before = termAccounts();
      for (const g of cfg.groups) {
        const want = groupIds.includes(g.id);
        if (want === (g.account === accountId)) continue;
        const allowed = g.accounts ?? [];
        cfg = await api.groupUpsert({
          ...g,
          account: want ? accountId : null,
          accounts: want && allowed.length && !allowed.includes(accountId) ? [...allowed, accountId] : allowed,
        });
      }
      render();
      warnAccountMoved(before);
    },
  });
  void initAccounts(() => renderSidebar());
  $("#side-nav").addEventListener("click", (e) => {
    const id = (e.target as HTMLElement).closest<HTMLElement>("[data-recurso]")?.dataset.recurso;
    ativos().find((r) => r.id === id)?.nav?.abrir();
  });
  bindPrsView((t) => api.clipboardWrite(t), () => setView("terms"), () => toggleDrawer(true));
  initPrs(renderNav, notifyPr);
  setPrGroups(() => cfg.groups);
  renderNav();
  api.onFocusTerm((id) => activateTerminal(id));
  api.onFileDrop?.((e) => void onFileDrop(e));
  $("#open-settings").addEventListener("click", () => openSettings(cfg.groups, focusActive, () => {
    applyLook();
    rerenderFooter();
    renderNav();
    renderPrs();
    prsConfigChanged();
  }));
  const l = cfg.layout as Partial<Layout> | null;
  layout = {
    tabs: l?.tabs ?? [],
    activeGroup: l?.activeGroup,
    activeTab: l?.activeTab ?? {},
    activePane: l?.activePane ?? {},
    collapsed: l?.collapsed ?? {},
    sidebarWidth: l?.sidebarWidth,
  };
  initSidebarResize();
  if (!MOBILE) {
    initFiles({
      groups: () => cfg.groups,
      activeGroupId,
      openFile,
      setFolders: async (gid, folders) => {
        const g = group(gid);
        if (!g) return;
        cfg = { ...(await api.groupUpsert({ ...g, folders })), layout: cfg.layout };
        render();
      },
      pickFolder: (start) => api.pickFolder(start),
      dragPath: (e) => void onFileDrop(e),
      insertPath: (path) => {
        const id = activePaneId();
        if (!id) return toast(t("Nenhum terminal ativo"));
        api.termInput(id, `${path} `);
        focusActive();
      },
      newTerminalAt: (gid, cwd) =>
        void api
          .termCreate(gid, { cwd, start: true })
          .then((t) => placeTerminal(t, gid))
          .catch((e) => toast(t("Erro ao criar terminal: {error}", { error: String(e) }))),
      contextMenu,
      toast,
      onResize: () => {
        renderNav();
        renderTabs();
        requestAnimationFrame(() => panes.forEach((p) => p.fitNow()));
      },
    });
    initRun({
      cfg: () => cfg,
      setCfg: (c) => (cfg = { ...c, layout: cfg.layout }),
      activeGroupId,
      form: formDialog,
      toast,
      visible: () => view === "run",
      onChange: renderNav,
    });
    initDocker({
      cfg: () => cfg,
      activeGroupId,
      toast,
      confirm: confirmDialog,
      visible: () => view === "docker",
      onChange: renderNav,
      // Shell e logs do container: numa Janela; com as Janelas desligadas, num terminal comum.
      openWindow: (gid, cwd, cmd, name) => {
        if (ativo("janelas")) {
          setView("run");
          return void openRunWindow(gid, cwd, cmd, name);
        }
        setView("terms");
        void api
          .termCreate(gid, { cwd })
          .then((t) => {
            placeTerminal(t, gid);
            setTimeout(() => api.termInput(t.id, `${cmd}\r`), 400);
          })
          .catch((e) => toast(t("Erro ao criar terminal: {error}", { error: String(e) })));
      },
    });
    initNotes({
      groups: () => cfg.groups,
      chats: (gid) => cfg.terminals.filter((t) => t.groupId === gid).map((t) => ({ id: t.id, title: t.title })),
      activeGroupId,
      activeChatId: activePaneId,
      toast,
      confirm: confirmDialog,
      onResize: () => {
        renderNav();
        renderTabs();
        requestAnimationFrame(() => panes.forEach((p) => p.fitNow()));
      },
    });
    initViewer({ show: () => setView("file"), hide: () => setView("terms"), toast, confirm: confirmDialog });
    initGravacao({ existe: (tid) => !!term(tid), emChat: (tid) => chatStates.has(tid), renderTabs });
  }
  iniciarRecursos(recursoHost);
  // Plugins: carregam depois, sem segurar a abertura (cada um liga ao se registrar).
  // O comando é digitado num terminal novo; o shell lê quando terminar de abrir.
  void carregarPlugins(recursoHost, (cmd, executar) =>
    void newTerminal().then((id) => id && setTimeout(() => api.termInput(id, executar ? `${cmd}\r` : cmd), 400)),
  );
  await pollStatus();
  render();
  if (MOBILE) setupApp();
  focusActive();
  maybeAutoChat(true);
  setInterval(() => void pollStatus(), 1500);
  // Fontes carregadas depois do 1º fit mudam o tamanho da célula.
  void document.fonts.ready.then(() => panes.forEach((p) => p.fitNow()));
  window.addEventListener("focus", focusActive);
  const onboarding = () =>
    void openOnboarding({
      groups: () => cfg.groups,
      reload: async () => {
        cfg = { ...(await api.stateGet()), layout: cfg.layout };
        normalize();
        render();
      },
      openTerminal: (gid) => void newTerminal(gid),
      onClose: focusActive,
    });
  window.addEventListener("coliseu:onboarding", onboarding);
  if (shouldOnboard(cfg.terminals.length)) onboarding();
  initUpdates();
}

// ---------- Recursos opcionais (docs/RECURSOS_SPEC.md) ----------

/** Modo chat: só o botão Chat ⇄ Terminal e o item do menu (chats abertos seguem até voltar). */
const recursoChat: Recurso = {
  id: "chat",
  get nome() {
    return t("Modo chat");
  },
  get descricao() {
    return t("Conversa com o Claude em formato de chat, no lugar do terminal (botão Chat ⇄ Terminal).");
  },
  icone: "message",
  disponivel: () => !MOBILE,
  botao: {
    ordem: 40,
    html: () => `<button class="icon ${chatStates.has(activePaneId() ?? "") ? "on" : ""}" data-act="chat" title="Chat ⇄ Terminal">${icon("message", 15)}</button>`,
  },
  acao(act) {
    if (act !== "chat") return false;
    void toggleChat();
    return true;
  },
  ligar() {},
  desligar: () => true,
};

/** Navegador: o 🌐 nos terminais e a aba nas Configurações; o backend para de ler a conversa. */
const recursoNavegador: Recurso = {
  id: "navegador",
  get nome() {
    return t("Navegador");
  },
  get descricao() {
    return t("Mostra quando o Claude está mexendo no navegador (Chrome DevTools ou extensão) e ajuda a ligar.");
  },
  icone: "globe",
  disponivel: () => !!api.native,
  ligar() {},
  desligar: () => true,
};

// Ordem: a mesma da barra lateral e da aba Recursos.
registrar(recursoPrs, recursoArquivos, recursoJanelas, recursoDocker, recursoNotas, recursoGravar, recursoNavegador, recursoChat, recursoVoz, recursoCodex);
TELAS.push(...[recursoPrs, recursoArquivos, recursoJanelas, recursoDocker].filter((r) => r.tela));

const recursoHost: Host = {
  cfg: () => cfg,
  setCfg: (c) => (cfg = { ...c, layout: cfg.layout }),
  activeGroupId,
  activePaneId,
  view: () => view,
  setView,
  toast,
  escolher: choiceDialog,
  render,
  focar: focusActive,
  status: () => status,
  aoStatus(cb) {
    statusOuvintes.add(cb);
    return () => statusOuvintes.delete(cb);
  },
};

void boot();
