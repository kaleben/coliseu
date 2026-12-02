// Tela "Pull requests": minhas PRs abertas no GitHub, com o que está esperando por mim.
import { api, type Group, type PrState, type PullRequest } from "./transport";
import { settings } from "./settings";
import { icon } from "./icons";
import { esc } from "./labels";
import { locale, localized, t } from "./i18n";

let state: PrState = { generatedAt: 0, prs: [], errors: [], refreshing: false };
let onChange: () => void = () => {};
let pollTimer = 0;
let shouldNotify: (title: string, body: string) => void = () => {};
let groupsOf: () => Group[] = () => [];
let repoGroups: Record<string, string> = {};
let filter = readFilter();

const OTHER = "_other";

function readFilter() {
  try {
    return localStorage.getItem("coliseu.prs.filter") ?? "all";
  } catch {
    return "all";
  }
}

function saveFilter(v: string) {
  try {
    localStorage.setItem("coliseu.prs.filter", v);
  } catch {
    return;
  }
}

const groupIdOf = (p: PullRequest) => repoGroups[`${p.org}/${p.repo}`.toLowerCase()];
const groupOf = (p: PullRequest) => {
  const id = groupIdOf(p);
  return id ? groupsOf().find((g) => g.id === id) : undefined;
};

export function setPrGroups(fn: () => Group[]) {
  groupsOf = fn;
  void loadRepoGroups();
}

export async function loadRepoGroups() {
  if (!api.prsRepoGroups) return;
  repoGroups = await api.prsRepoGroups().catch(() => repoGroups);
  render();
}

/** Contador "aguardando você" para a sidebar. */
export const waitingCount = () => state.prs.filter((p) => p.action === "waiting_me").length;
export const totalCount = () => state.prs.length;
export const prsEnabled = () => settings.prs.enabled;
/** Estado atual (só leitura; para o app no celular). */
export const prState = (): Readonly<PrState> => state;

const config = () => ({
  orgs: settings.prs.orgs,
  logins: settings.prs.logins,
  intervalMin: settings.prs.intervalMin,
});

export function initPrs(changed: () => void, notify: (title: string, body: string) => void) {
  onChange = changed;
  shouldNotify = notify;
  void poll(false);
  setInterval(() => void poll(false), 60_000); // o backend decide quando buscar de novo
}

async function poll(force: boolean) {
  if (!settings.prs.enabled) return;
  clearTimeout(pollTimer);
  try {
    const next = await api.prsGet(config(), force);
    const finished = next.generatedAt !== state.generatedAt && !next.refreshing;
    if (finished && state.generatedAt) detectChanges(state.prs, next.prs, next.errors);
    state = next;
    if (finished) await loadRepoGroups();
    render();
    onChange();
    // Enquanto busca, pergunta de novo em instantes.
    if (next.refreshing) pollTimer = window.setTimeout(() => void poll(false), 2500);
  } catch (e) {
    state = { ...state, errors: [String(e)], refreshing: false };
    render();
    onChange();
  }
}

/** Configuração mudou: pergunta ao backend (ele refaz a busca se orgs/logins mudaram). */
export function prsConfigChanged() {
  void poll(false);
}

export function refreshPrsNow() {
  void poll(true);
}

// ---------- Notificações de mudança ----------

const LABELS = localized(() => ({
  decision: { approved: t("aprovada"), changes_requested: t("mudanças pedidas"), none: t("sem review") },
  checks: { success: t("CI ok"), failure: t("CI falhou"), pending: t("CI rodando"), none: t("sem CI") },
  action: { waiting_me: t("Aguardando você"), waiting_reviewer: t("Aguardando reviewer"), none: t("Sem pendências") },
}));

const KIND: Record<string, string> = localized(() => ({
  comentou: t("comentou"),
  aprovou: t("aprovou"),
  "pediu mudanças": t("pediu mudanças"),
  revisou: t("revisou"),
}));
const kindOf = (k: string) => KIND[k] ?? k;

const key = (p: PullRequest) => `${p.org}/${p.repo}#${p.number}`;
const lastKey = (p: PullRequest) => (p.last ? `${p.last.login}|${p.last.at}` : "");

function detectChanges(prev: PullRequest[], cur: PullRequest[], errors: string[]) {
  const ev = settings.prs.events;
  if (!settings.prs.notify) return;
  const before = new Map(prev.map((p) => [key(p), p]));
  for (const p of cur) {
    const label = `${p.repo} #${p.number}`;
    const old = before.get(key(p));
    if (!old) {
      if (ev.newPr) shouldNotify(t("Nova PR"), `${label} · ${p.title}`);
      continue;
    }
    const msgs: string[] = [];
    if (ev.review && old.decision !== p.decision && p.decision !== "none") msgs.push(t("review: {decision}", { decision: LABELS.decision[p.decision] }));
    if (old.checks !== p.checks) {
      if ((p.checks === "failure" && ev.ciFail) || (p.checks === "success" && ev.ciPass) || (p.checks === "pending" && ev.ciPending))
        msgs.push(LABELS.checks[p.checks]);
    }
    if (ev.comment && lastKey(old) !== lastKey(p) && p.last && !p.last.mine) msgs.push(`${p.last.login} ${kindOf(p.last.kind)}`);
    if (ev.waitingMe && old.action !== p.action && p.action === "waiting_me") msgs.push(t("aguardando você"));
    if (msgs.length) shouldNotify(label, `${msgs.join(" · ")}\n${p.title}`);
  }
  if (!ev.closed) return;
  const now = new Set(cur.map(key));
  for (const p of prev) {
    const failedRepo = errors.some((e) => e.includes(p.repo));
    if (!now.has(key(p)) && !failedRepo) shouldNotify(t("PR saiu da lista"), t("{repo} #{number} (mesclada ou fechada) · {title}", { repo: p.repo, number: p.number, title: p.title }));
  }
}

// ---------- Render ----------

function ago(iso: string) {
  const s = Math.round((Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 60) return t("agora");
  if (s < 3600) return t("há {n} min", { n: Math.round(s / 60) });
  if (s < 86400) return t("há {n} h", { n: Math.round(s / 3600) });
  return t("há {n} d", { n: Math.round(s / 86400) });
}

function chip(text: string, tone = "", ic?: Parameters<typeof icon>[0]) {
  return `<span class="pchip ${tone}">${ic ? icon(ic, 12) : ""}${esc(text)}</span>`;
}

function prCard(p: PullRequest) {
  const decisionChip = {
    approved: chip(t("Aprovada"), "ok", "circleCheck"),
    changes_requested: chip(t("Mudanças pedidas"), "bad", "circleX"),
    none: chip(t("Sem review"), "", "circleDashed"),
  }[p.decision];
  const checksChip = {
    success: chip(t("CI ok"), "ok", "circleCheck"),
    failure: chip(t("CI falhou"), "bad", "circleX"),
    pending: chip(t("CI rodando"), "warn", "clock"),
    none: chip(t("Sem CI"), ""),
  }[p.checks];
  const who = p.last ? (p.last.mine ? t("você") : p.last.login) : "";
  const last = p.last
    ? `<span class="paction a-${p.action}">${LABELS.action[p.action]}</span>
       <span class="pwho">${icon("message", 12)} ${esc(who)} ${esc(kindOf(p.last.kind))} ${ago(p.last.at)}</span>
       <button class="link" data-open="${esc(p.last.url)}">${t("abrir")}</button>`
    : `<span class="paction a-none">${LABELS.action.none}</span>`;
  return `<article class="pr a-${p.action} ${p.decision === "approved" ? "is-approved" : ""}">
    <div class="pr-icon">${icon(p.draft ? "prDraft" : "pr", 16)}</div>
    <div class="pr-main">
      <div class="pr-top">
        <button class="pr-title" data-open="${esc(p.url)}" title="${t("Abrir no GitHub")}">${esc(p.title)}</button>
        <span class="pr-tools">
          <button class="icon" data-copy="${esc(`${p.url} · ${p.repo} · ${p.branch}`)}" title="${t("Copiar link · repo · branch")}">${icon("copy", 14)}</button>
          <button class="icon" data-open="${esc(p.url)}" title="${t("Abrir no GitHub")}">${icon("external", 14)}</button>
        </span>
      </div>
      <div class="pr-meta">
        ${groupBadge(p)}<span class="pr-repo">${esc(p.repo)} <b>#${p.number}</b></span>
        <span class="pr-branch">${icon("branch", 12)}<code>${esc(p.branch)}</code> → <code>${esc(p.base)}</code></span>
      </div>
      <div class="pr-chips">
        ${p.draft ? chip("Draft") : ""}${decisionChip}${checksChip}
        ${p.requested.length ? chip(t("Pedido a {users}", { users: p.requested.join(", ") }), "warn", "userCheck") : ""}
      </div>
      <div class="pr-last">${last}</div>
    </div>
  </article>`;
}

function groupBadge(p: PullRequest) {
  if (filter !== "all") return "";
  const g = groupOf(p);
  return g ? `<span class="pr-group"><span class="proj-dot" style="background:${esc(g.color)}"></span>${esc(g.name)}</span>` : "";
}

function filterChips(all: PullRequest[]) {
  if (!api.prsRepoGroups || !all.length) return "";
  const counts = new Map<string, number>();
  for (const p of all) {
    const k = groupOf(p)?.id ?? OTHER;
    counts.set(k, (counts.get(k) ?? 0) + 1);
  }
  const groups = groupsOf().filter((g) => counts.has(g.id));
  if (filter !== "all" && !counts.has(filter)) filter = "all";
  const chip = (k: string, label: string, n: number, dot = "") =>
    `<button class="run-group ${filter === k ? "on" : ""}" data-filter="${esc(k)}">${dot}${label}<small>${n}</small></button>`;
  return `<div class="pr-filters">${[
    chip("all", t("Todas"), all.length),
    ...groups.map((g) => chip(g.id, esc(g.name), counts.get(g.id)!, `<span class="proj-dot" style="background:${esc(g.color)}"></span>`)),
    counts.has(OTHER) ? chip(OTHER, t("Outros repositórios"), counts.get(OTHER)!, icon("folderClosed", 12)) : "",
  ].join("")}</div>`;
}

function section(title: string, prs: PullRequest[], tone: string) {
  if (!prs.length) return "";
  return `<section class="pr-sec"><h4 class="${tone}">${esc(title)} <span>${prs.length}</span></h4>${prs.map(prCard).join("")}</section>`;
}

export function render() {
  const root = document.querySelector<HTMLElement>("#prs-view");
  if (!root) return;
  const all = state.prs;
  const chips = filterChips(all);
  const prs = filter === "all" ? all : all.filter((p) => (groupOf(p)?.id ?? OTHER) === filter);
  const when = state.generatedAt ? new Date(state.generatedAt).toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" }) : "—";
  const waiting = prs.filter((p) => p.action === "waiting_me");
  const waitingAll = all.filter((p) => p.action === "waiting_me");
  const reviewer = prs.filter((p) => p.action === "waiting_reviewer");
  const rest = prs.filter((p) => p.action === "none");

  let body: string;
  if (!settings.prs.enabled) body = `<div class="pr-empty">${t("Acompanhamento de PRs desligado em Configurações → Pull requests.")}</div>`;
  else if (!all.length) body = `<div class="pr-empty">${state.refreshing ? `${icon("loader", 18, "spin")} ${t("buscando suas PRs…")}` : t("Nenhuma PR aberta sua.")}</div>`;
  else if (!prs.length) body = `<div class="pr-empty">${t("Nenhuma PR aberta neste filtro.")}</div>`;
  else
    body =
      section(t("Aguardando você"), waiting, "t-bad") +
      section(t("Aguardando reviewer"), reviewer, "t-warn") +
      section(t("Sem pendências"), rest, "t-muted");

  root.innerHTML = `
    <header class="pr-header">
      <button class="icon drawer-btn" data-act="menu" title="Menu">${icon("menu", 18)}</button>
      <div class="pr-title-box">
        <h2>${icon("pr", 18)} Pull requests</h2>
        <div class="pr-sub">${t("{n} abertas", { n: all.length })} · <b class="${waitingAll.length ? "t-bad" : ""}">${t("{n} aguardando você", { n: waitingAll.length })}</b> ·
          ${state.refreshing ? t("atualizando…") : t("atualizado às {time}", { time: when })} · ${esc(settings.prs.orgs.join(", ") || t("todas as organizações"))}</div>
      </div>
      <div class="pr-actions">
        <button class="btn back-btn" data-act="back" title="${t("Voltar aos terminais (Ctrl+Shift+P)")}">${icon("terminal", 14)} ${t("Terminais")}</button>
        <button class="btn" data-act="copy-all" ${prs.length ? "" : "disabled"}>${icon("copy", 14)} ${t("Copiar todas")}</button>
        <button class="btn" data-act="refresh" ${state.refreshing ? "disabled" : ""}>${icon("refresh", 14, state.refreshing ? "spin" : "")} ${t("Atualizar")}</button>
      </div>
    </header>
    ${state.errors.length ? `<div class="pr-errors">${icon("circleX", 14)} ${esc(state.errors.join(" | "))}</div>` : ""}
    ${chips}
    <div class="pr-list">${body}</div>`;
}

export function bindPrsView(clipboard: (t: string) => Promise<void>, onBack: () => void, onMenu: () => void) {
  const root = document.querySelector<HTMLElement>("#prs-view")!;
  root.addEventListener("click", async (e) => {
    const target = e.target as HTMLElement;
    const open = target.closest<HTMLElement>("[data-open]")?.dataset.open;
    if (open) return api.openUrl(open);
    const copy = target.closest<HTMLElement>("[data-copy]");
    if (copy) {
      await clipboard(copy.dataset.copy!);
      copy.innerHTML = icon("check", 14);
      setTimeout(() => (copy.innerHTML = icon("copy", 14)), 1200);
      return;
    }
    const f = target.closest<HTMLElement>("[data-filter]")?.dataset.filter;
    if (f) {
      filter = f;
      saveFilter(f);
      return render();
    }
    const act = target.closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "back") return onBack();
    if (act === "menu") return onMenu();
    if (act === "refresh") refreshPrsNow();
    if (act === "copy-all") {
      await clipboard((filter === "all" ? state.prs : state.prs.filter((p) => (groupOf(p)?.id ?? OTHER) === filter)).map((p) => `${p.url} · ${p.repo} · ${p.branch}`).join("\n"));
      const b = target.closest<HTMLElement>("[data-act]")!;
      b.innerHTML = `${icon("check", 14)} ${t("Copiado")}`;
      setTimeout(render, 1200);
    }
  });
}
