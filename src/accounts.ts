// Contas do Claude: rodapé com uso da conta ativa + janela de contas.
import { api, type Account, type CodexAccount, type Group, type Usage, type UsageWindow } from "./transport";
import { claudeMark, icon, openaiMark } from "./icons";
import { esc } from "./labels";
import { t } from "./i18n";
import { ativos, ligado, type EntradaRodape, type Recurso } from "./recursos";
import { avisar, confirmar, escolher } from "./dialogos";

export let accounts: Account[] = [];
export let activeId: string | null = null;
const usage: Record<string, Usage> = {};

const orgAccount = (a: Account) => !!a.orgName && /team|enterprise/i.test(a.plan ?? "");
const defaultName = (a: Account) => (orgAccount(a) ? a.orgName! : a.label.split("@")[0]);
export const shortName = (a?: Account) => (a ? a.alias || defaultName(a) : "—");
const homeTilde = (p: string) => p.replace(/^\/(Users|home)\/[^/]+/, "~");

type Projects = { groups: () => Group[]; assign: (accountId: string, groupIds: string[]) => Promise<void> };
let projects: Projects | null = null;
let projectsOpen: string | null = null;
export const setProjects = (p: Projects) => (projects = p);

function projectsBlock(a: Account) {
  if (!projects) return "";
  const groups = projects.groups();
  const allowedIn = (g: Group) => (g.accounts?.length ? g.accounts : g.account ? [g.account] : []).includes(a.id);
  const mine = groups.filter(allowedIn);
  const open = projectsOpen === a.id;
  const chip = (g: Group) => `<span class="proj-chip"><span class="proj-dot" style="background:${esc(g.color)}"></span>${esc(g.name)}</span>`;
  const empty = t("Associe a um projeto para usar");
  const summary = mine.length ? mine.map(chip).join("") : `<span class="proj-empty">${empty}</span>`;
  const pick = open
    ? `<div class="proj-pick">${groups
        .map((g) => {
          const on = allowedIn(g);
          const other = g.account && !on ? accountById(g.account) : undefined;
          return `<button type="button" class="proj-pill ${on ? "on" : ""}" data-group="${esc(g.id)}" aria-pressed="${on}"${other ? ` title="${t("Hoje este projeto usa {name}", { name: esc(shortName(other)) })}"` : ""}>
            <span class="proj-dot" style="background:${esc(g.color)}"></span><span>${esc(g.name)}</span>
            ${on ? icon("check", 12) : other ? `<small>${esc(shortName(other))}</small>` : ""}</button>`;
        })
        .join("")}</div>
      <p class="proj-hint">${t("{name} fica liberada nesses projetos. Um projeto pode ter várias contas: escolha a de cada terminal no menu dele.", { name: esc(shortName(a)) })}</p>`
    : "";
  return `<div class="proj ${open ? "open" : ""}">
    <div class="proj-row">${icon("folder", 13)}<span class="proj-label">${t("Projetos")}</span>
      <div class="proj-chips">${summary}</div>
      <button class="btn sm" data-act="projects">${open ? t("Concluir") : t("Escolher")}</button></div>${pick}</div>`;
}
export const accountById = (id?: string | null) => accounts.find((a) => a.id === id);

let onChange: () => void = () => {};
/** Novos números de uso (o app no celular redesenha; o desktop já atualiza o rodapé). */
let onData: () => void = () => {};
export const setUsageListener = (fn: () => void) => (onData = fn);

// ---------- Codex (uma conta, só leitura: dados vêm do disco) ----------

let codex: CodexAccount | null = null;

async function refreshCodex(force = false) {
  if (!ligado("codex")) return;
  try {
    codex = await api.codexAccount(force);
  } catch {
    codex = null;
  }
  redesenharContas();
}

function codexBlock(verbose: boolean) {
  if (!codex?.loggedIn) return verbose ? `<div class="acc-err">${t("Codex não está logado (rode <code>codex login</code>).")}</div>` : "";
  if (!codex.fiveHour && !codex.weekly) return `<div class="acc-err">${t("sem uso registrado ainda")}</div>`;
  const note = codex.updatedAt ? `<div class="acc-stale">${t("atualizado {age}", { age: age(codex.updatedAt) })}</div>` : "";
  return bar("5h", codex.fiveHour) + bar(t("sem"), codex.weekly) + (verbose ? note : "");
}

function renderCodexCard(el: HTMLElement) {
  el.innerHTML = codex?.loggedIn
    ? `<div class="acc codex"><div class="acc-row"><div class="acc-id">
        <b>${esc(codex.email?.split("@")[0] ?? "Codex")}</b>${codex.plan ? ` <span class="acc-plan">${esc(codex.plan)}</span>` : ""}
        <small>${esc(codex.email ?? "")} · ChatGPT</small></div></div>
        <div class="acc-bars">${codexBlock(true)}</div></div>`
    : codexBlock(true);
}

export async function initAccounts(changed: () => void) {
  onChange = changed;
  await reloadAccounts();
  void refreshUsage(true);
  // O backend faz cache (no máx. 1 consulta a cada 3 min por conta e respeita 429).
  setInterval(() => void refreshUsage(false), 3 * 60_000);
  $footer().addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest("[data-act=foot-toggle]")) {
      footCollapsed = !footCollapsed;
      try {
        localStorage.setItem(FOOT_KEY, footCollapsed ? "1" : "0");
      } catch {}
      return renderFooter();
    }
    void openAccounts();
  });
}

export async function reloadAccounts() {
  const st = await api.accountsList();
  accounts = st.accounts;
  activeId = st.active ?? null;
  renderFooter();
  onChange();
}

let lastAll = 0;
/** Ativa a cada minuto; todas a cada 5 min (ou quando forçado). */
async function refreshUsage(all: boolean, force = false) {
  const doAll = all || Date.now() - lastAll > 5 * 60_000;
  if (doAll) lastAll = Date.now();
  const ids = doAll ? accounts.map((a) => a.id) : activeId ? [activeId] : [];
  await Promise.all(
    ids.map(async (id) => {
      try {
        usage[id] = await api.accountUsage(id, force);
      } catch (e) {
        usage[id] = { ...(usage[id] ?? {}), error: String(e), stale: true, fetchedAt: usage[id]?.fetchedAt ?? 0 };
      }
    }),
  );
  renderFooter();
  renderModalBody();
  onData();
}

const $footer = () => document.querySelector<HTMLElement>("#account-bar")!;

function level(p: number) {
  return p >= 85 ? "hi" : p >= 60 ? "mid" : "lo";
}

export function resetIn(iso?: string | number | null) {
  if (!iso) return "";
  const ms = new Date(iso).getTime() - Date.now();
  if (!(ms > 0)) return "";
  const m = Math.round(ms / 60000);
  if (m < 60) return `${m}min`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h}h${String(m % 60).padStart(2, "0")}`;
  return `${Math.round(h / 24)}d`;
}

export function bar(label: string, w?: UsageWindow | null, cls = "") {
  if (!w) return `<div class="ubar empty"><span class="ul ${cls}">${esc(label)}</span><span class="track"><i></i></span><span class="up">—</span></div>`;
  const p = Math.round(w.percent);
  const r = resetIn(w.resetsAt);
  return `<div class="ubar ${level(p)}" title="${esc(label)}: ${t("{p}% usado", { p })}${r ? ` · ${t("renova em {time}", { time: r })}` : ""}">
    <span class="ul ${cls}">${esc(label)}</span>
    <span class="track"><i style="width:${Math.min(100, p)}%"></i></span>
    <span class="up">${p}%</span>${r ? `<span class="ur">${r}</span>` : ""}</div>`;
}

export function age(ms: number) {
  const m = Math.round((Date.now() - ms) / 60000);
  if (m < 1) return t("agora");
  if (m < 60) return t("há {m}min", { m });
  return t("há {h}h{m}", { h: Math.floor(m / 60), m: String(m % 60).padStart(2, "0") });
}

/** Barras sempre que houver números (mesmo antigos); erro só se nunca houve dado. */
function usageBlock(u?: Usage, verbose = false) {
  const hasData = !!(u?.fiveHour || u?.sevenDay);
  if (!hasData) {
    if (!u) return `<div class="acc-err">${t("carregando uso…")}</div>`;
    return `<div class="acc-err" title="${esc(u.error ?? "")}">${verbose ? esc(u.error ?? t("uso indisponível")) : t("uso indisponível")}</div>`;
  }
  const note = u!.stale
    ? `<div class="acc-stale" title="${esc(u!.error ?? t("dado em cache"))}">${t("atualizado {age}", { age: age(u!.fetchedAt) })}${verbose && u!.error ? ` · ${esc(u!.error)}` : ""}</div>`
    : "";
  const extra = u!.models ?? [];
  const cls = extra.length ? "wide" : "";
  const models = extra.map((m) => bar(m.span === "7d" ? m.model : `${m.model} ${m.span}`, m.window, cls)).join("");
  return bar("5h", u!.fiveHour, cls) + bar("7d", u!.sevenDay, cls) + models + note;
}

export function rerenderFooter() {
  renderFooter();
}

/** Conta do terminal aberto (undefined: sem terminal; null: projeto sem conta). */
let termAccount: string | null | undefined;

/** A bolinha do rodapé segue o terminal aberto; redesenha só quando a conta muda. */
export function setTermAccount(id: string | null | undefined) {
  if (id === termAccount) return;
  termAccount = id;
  renderFooter();
}

const usingId = () => (termAccount === undefined ? activeId : termAccount && accountById(termAccount) ? termAccount : null);

const FOOT_KEY = "coliseu-accounts-collapsed";
let footCollapsed = (() => {
  try {
    return localStorage.getItem(FOOT_KEY) === "1";
  } catch {
    return false;
  }
})();

/** O maior uso entre 5h e 7d: é o que acaba primeiro (resumo do painel recolhido). */
export function peak(...ws: (UsageWindow | null | undefined)[]) {
  const ps = ws.filter((w): w is UsageWindow => !!w).map((w) => Math.round(w.percent));
  return ps.length ? Math.max(...ps) : null;
}

function footHead(mark: string, name: string, plan: string | null | undefined, active: boolean, p: number | null) {
  return `<div class="acc-head">${mark}<span class="acc-name">${esc(name)}</span>${active ? `<span class="acc-dot" title="${termAccount === undefined ? t("Conta ativa") : t("Conta do terminal aberto")}"></span>` : ""}
    ${plan ? `<span class="acc-plan">${esc(plan)}</span>` : ""}
    ${footCollapsed ? `<span class="acc-peak ${p == null ? "" : level(p)}">${p == null ? "—" : `${p}%`}</span>` : ""}</div>`;
}

function renderFooter() {
  const a = accountById(activeId);
  // A ativa primeiro, as outras na ordem da lista.
  const list = [...accounts].sort((x, y) => Number(y.id === activeId) - Number(x.id === activeId));
  const claude = list
    .map((acc) => {
      const u = usage[acc.id];
      // Recolhido: o limite das 5 horas (o que trava primeiro no dia a dia).
      return `<div class="foot-acc">${footHead(`<span class="acc-mark m-claude" title="Claude">${claudeMark(13)}</span>`, shortName(acc), acc.plan, acc.id === usingId(), peak(u?.fiveHour))}
        ${footCollapsed ? "" : usageBlock(u)}</div>`;
    })
    .join("");
  // Codex e plugins (Grok…): uma entrada por conta logada, na ordem dos recursos.
  const extras = ativos()
    .flatMap((r) => {
      try {
        return (r.rodape?.() ?? []).map((e): [Recurso, EntradaRodape] => [r, e]);
      } catch (e) {
        console.error(`rodapé de ${r.id}:`, e);
        return [];
      }
    })
    .map(
      ([r, e]) => `<div class="foot-acc codex">${footHead(`<span class="acc-mark m-ext" title="${esc(e.titulo ?? r.nome)}">${e.marca}</span>`, e.nome, e.plano, false, e.pico)}
        ${footCollapsed ? "" : e.corpo}</div>`,
    )
    .join("");
  $footer().classList.toggle("collapsed", footCollapsed);
  $footer().innerHTML = `
    <div class="foot-top"><span>${t("Contas")}</span><span class="acc-switch">${icon("swap", 13)}</span>
      <button class="icon foot-toggle" data-act="foot-toggle" title="${footCollapsed ? t("Mostrar o uso") : t("Recolher")}">${icon(footCollapsed ? "chevronRight" : "chevronDown", 14)}</button></div>
    <div class="foot-list">${claude || `<div class="acc-err">${t("nenhuma conta")}</div>`}${extras}</div>`;
  $footer().title = a ? t("{label} — clique para gerenciar contas", { label: a.label }) : t("Contas");
}

// ---------- Leitura/ações para outras telas (app no celular) ----------

/** Último uso conhecido da conta (sem consultar a rede). */
export const usageOf = (id: string): Usage | undefined => usage[id];
/** Último estado conhecido do Codex (sem consultar a rede). */
export const codexState = () => codex;

/** Recarregar manual (o mesmo do botão da janela de contas): ignora o cache e consulta agora. */
export async function refreshAccountsNow() {
  await Promise.all([refreshUsage(true, true), ...ativos().map(async (r) => r.contas?.atualizar?.(true))]);
}

/** Troca a conta global (o mesmo do "Usar" da janela de contas). Lança em caso de falha. */
export async function switchAccount(id: string) {
  const st = await api.accountSwitch(id);
  accounts = st.accounts;
  activeId = st.active ?? null;
  renderFooter();
  renderModalBody();
  onChange();
  void refreshUsage(false);
}

// ---------- Janela de contas ----------

let modalOpen = false;
let closeModal = () => {};

/** Fecha a janela de Contas (ex.: o plugin abriu um terminal de login). */
export const fecharContas = () => modalOpen && closeModal();

/** Dados novos do Codex ou de um plugin: redesenha o rodapé e as seções da janela. */
export function redesenharContas() {
  renderFooter();
  renderSecoes();
  onData();
}

/** Seções de Codex e plugins na janela de Contas (`contas.render` de cada recurso). */
function renderSecoes() {
  if (!modalOpen) return;
  for (const el of document.querySelectorAll<HTMLElement>("#modal-root [data-contas]")) {
    const r = ativos().find((x) => x.id === el.dataset.contas);
    try {
      r?.contas?.render(el);
    } catch (e) {
      el.innerHTML = `<div class="acc-err">${esc(String(e))}</div>`;
    }
  }
}

function renderModalBody() {
  if (!modalOpen) return;
  const list = document.querySelector<HTMLElement>("#acc-list");
  if (!list) return;
  list.innerHTML = accounts
    .map((a) => {
      const u = usage[a.id];
      const active = a.id === activeId;
      return `<div class="acc ${active ? "active" : ""}" data-id="${esc(a.id)}">
        <div class="acc-row">
          <div class="acc-id">
            <b>${esc(shortName(a))}</b>${a.plan ? ` <span class="acc-plan">${esc(a.plan)}</span>` : ""}
            <small>${esc(a.label)}${a.orgName ? ` · ${esc(a.orgName)}` : ""}</small>
          </div>
          <button class="icon" data-act="alias" title="${t("Apelido")}">${icon("pencil", 14)}</button>
          ${active ? "" : `<button class="icon" data-act="remove" title="${t("Remover conta do Coliseu")}">${icon("trash", 14)}</button>`}
          ${active
            ? `<span class="acc-active">${icon("check", 13)} ${t("Ativa")}</span>`
            : a.configDir
              ? `<span class="acc-dir" title="${t("Pasta própria do Claude: escolha por grupo ou por terminal")}">${esc(homeTilde(a.configDir))}</span>`
              : `<button class="btn sm" data-act="use">${t("Usar")}</button>`}
        </div>
        <div class="acc-bars">${usageBlock(u, true)}</div>
        ${projectsBlock(a)}
      </div>`;
    })
    .join("");
}

// ---------- Adicionar conta (OAuth com código colado) ----------

let flowId: string | null = null;

function renderAddIdle() {
  flowId = null;
  const box = document.querySelector<HTMLElement>("#acc-add");
  if (box) box.innerHTML = `<button class="btn ghost" data-act="add">${icon("plus", 15)} ${t("Adicionar conta")}</button>`;
}

async function sameAccount(acc: Account) {
  const quem = `<b>${esc(acc.label)}</b>${acc.orgName ? ` (${esc(acc.orgName)})` : ""}`;
  const r = await escolher(
    t("O navegador autorizou {quem}, que já estava no Coliseu: só o login dela foi renovado.", { quem }) +
      "</p><p>" +
      t("O claude.ai autoriza a conta em que o navegador está logado. Para adicionar outra conta, abra o link de login numa janela anônima e entre com ela."),
    [t("Copiar link para a janela anônima"), "OK"],
  );
  if (r === 0) void startLogin(true);
}

async function startLogin(copiar = false) {
  const box = document.querySelector<HTMLElement>("#acc-add");
  if (!box) return;
  const { flowId: id, url } = await api.accountLoginBegin();
  flowId = id;
  if (copiar) await api.clipboardWrite(url);
  else api.openUrl(url);
  box.innerHTML = `<div class="login-box">
    <b>${t("Adicionar conta")}</b>
    <ol>
      <li>${
        copiar
          ? t("O link de login foi copiado. Abra uma janela anônima, cole o link, entre na outra conta do Claude e clique em <b>Autorizar</b>.")
          : t("No navegador, entre na conta do Claude que quer adicionar e clique em <b>Autorizar</b>.")
      }
        <button class="link" data-act="${copiar ? "recopy" : "reopen"}">${copiar ? t("Copiar de novo") : t("Abrir de novo")}</button></li>
      <li>${t("Copie o código que a página mostrar e cole aqui:")}</li>
    </ol>
    <input id="login-code" class="code" placeholder="${t("Cole o código aqui")}" autocomplete="off" spellcheck="false" />
    <div class="login-err"></div>
    <div class="actions"><button data-act="cancel-add">${t("Cancelar")}</button><span class="spacer"></span>
      <button class="primary" data-act="finish">${t("Concluir")}</button></div>
  </div>`;
  const input = box.querySelector<HTMLInputElement>("#login-code")!;
  input.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key === "Enter") void finishLogin();
    if (e.key === "Escape") renderAddIdle();
  };
  input.focus();
}

async function finishLogin() {
  const input = document.querySelector<HTMLInputElement>("#login-code");
  const errEl = document.querySelector<HTMLElement>("#acc-add .login-err");
  const btn = document.querySelector<HTMLButtonElement>("#acc-add [data-act=finish]");
  if (!input || !flowId) return;
  const code = input.value.trim();
  if (!code) return void input.focus();
  if (btn) {
    btn.disabled = true;
    btn.textContent = t("Concluindo…");
  }
  try {
    const before = new Set(accounts.map((a) => a.id));
    const acc = await api.accountLoginFinish(flowId, code);
    renderAddIdle();
    if (before.has(acc.id)) void sameAccount(acc);
    await reloadAccounts();
    usage[acc.id] = await api.accountUsage(acc.id).catch((e) => ({ error: String(e), fetchedAt: 0 }));
    renderModalBody();
    document.querySelector<HTMLElement>(`.acc[data-id="${acc.id}"]`)?.classList.add("just-added");
  } catch (e) {
    if (errEl) errEl.textContent = String(e);
    if (btn) {
      btn.disabled = false;
      btn.textContent = t("Concluir");
    }
  }
}

export async function openAccounts() {
  const root = document.querySelector<HTMLElement>("#modal-root")!;
  modalOpen = true;
  root.innerHTML = `<div class="backdrop"><div class="modal accounts" tabindex="-1">
    <div class="shead"><h3>${t("Contas")}</h3>
      <span class="mtools"><button class="icon" data-act="refresh" title="${t("Atualizar uso agora")}">${icon("refresh", 15)}</button>
      <button class="icon" data-act="close" title="${t("Fechar (Esc)")}">${icon("x", 16)}</button></span></div>
    <p class="hint">${t("Dentro do Coliseu, cada projeto usa só a conta associada a ele, e só nas pastas dele. Projeto sem conta não abre o Claude.")}
      ${t("“Usar” troca só a conta do <code>claude</code> aberto fora do Coliseu.")}</p>
    <h4 class="sec">Claude</h4>
    <div id="acc-list"></div>
    <div id="acc-add"><button class="btn ghost" data-act="add">${icon("plus", 15)} ${t("Adicionar conta")}</button></div>
    ${ativos()
      .filter((r) => r.contas)
      .map((r) => `<h4 class="sec">${esc(r.contas!.titulo)}</h4><div data-contas="${esc(r.id)}"></div>`)
      .join("")}
  </div></div>`;
  const m = root.querySelector<HTMLElement>(".modal")!;
  const close = () => {
    modalOpen = false;
    root.innerHTML = "";
    onChange();
  };
  closeModal = close;
  m.addEventListener("click", async (e) => {
    const el = e.target as HTMLElement;
    const act = el.closest<HTMLElement>("[data-act]")?.dataset.act;
    const id = el.closest<HTMLElement>("[data-id]")?.dataset.id;
    if (act === "close") return close();
    // Seções de Codex e plugins tratam os próprios cliques.
    if (el.closest("[data-contas]")) return;
    if (act === "refresh") {
      for (const r of ativos()) void r.contas?.atualizar?.(true);
      // Recarregar manual: ignora o cache e consulta agora.
      el.closest<HTMLElement>("[data-act]")!.classList.add("spinning");
      return void refreshUsage(true, true).finally(() =>
        document.querySelector("[data-act=refresh]")?.classList.remove("spinning"),
      );
    }
    const pill = el.closest<HTMLElement>("[data-group]");
    if (pill && id && projects) {
      const gid = pill.dataset.group!;
      const current = projects.groups().filter((g) => g.account === id).map((g) => g.id);
      const next = current.includes(gid) ? current.filter((x) => x !== gid) : [...current, gid];
      try {
        await projects.assign(id, next);
      } catch (err) {
        void avisar(String(err));
      }
      return renderModalBody();
    }
    if (act === "projects" && id) {
      projectsOpen = projectsOpen === id ? null : id;
      return renderModalBody();
    }
    if (act === "add" || act === "reopen") return void startLogin();
    if (act === "recopy") return void startLogin(true);
    if (act === "cancel-add") return renderAddIdle();
    if (act === "finish") return void finishLogin();
    if (act === "remove" && id) {
      const a = accountById(id);
      if (!(await confirmar(t("Remover <b>{name}</b> do Coliseu?\n\nAs credenciais salvas desta conta serão apagadas (a conta em si não é afetada; dá para adicionar de novo depois).", { name: esc(a?.label ?? t("esta conta")) }), t("Remover")))) return;
      try {
        const st = await api.accountRemove(id);
        accounts = st.accounts;
        activeId = st.active ?? null;
        renderFooter();
        renderModalBody();
        onChange();
      } catch (err) {
        void avisar(String(err));
      }
      return;
    }
    if (act === "use" && id) {
      try {
        await switchAccount(id);
      } catch (err) {
        void avisar(t("Falha ao trocar conta: {error}", { error: String(err) }));
      }
    }
    if (act === "alias" && id) {
      const row = el.closest<HTMLElement>(".acc")!.querySelector<HTMLElement>(".acc-id b")!;
      const a = accountById(id)!;
      const input = document.createElement("input");
      input.className = "rename";
      input.value = a.alias ?? "";
      input.placeholder = defaultName(a);
      row.replaceWith(input);
      input.focus();
      const save = async () => {
        const st = await api.accountAlias(id, input.value.trim() || null);
        accounts = st.accounts;
        renderFooter();
        renderModalBody();
        onChange();
      };
      input.onkeydown = (ev) => {
        ev.stopPropagation();
        if (ev.key === "Enter") void save();
        if (ev.key === "Escape") renderModalBody();
      };
      input.onblur = () => void save();
    }
  });
  // Corpo em bloco: devolver false num on* cancelaria toda tecla dos campos da janela.
  m.onkeydown = (e) => {
    if (e.key === "Escape") close();
  };
  root.querySelector<HTMLElement>(".backdrop")!.addEventListener("mousedown", (e) => {
    if (e.target === e.currentTarget) close();
  });
  renderModalBody();
  renderSecoes();
  m.focus();
  void reloadAccounts().then(() => refreshUsage(true));
}

// ---------- Recurso "Codex" (docs/RECURSOS_SPEC.md) ----------

let codexTimer = 0;

export const recursoCodex: Recurso = {
  id: "codex",
  nome: "Codex",
  get descricao() {
    return t("Plano e uso (5h e semanal) do Codex no rodapé e na janela de contas.");
  },
  icone: "code",
  disponivel: () => true,
  rodape: () =>
    codex?.loggedIn
      ? [{ marca: openaiMark(13), titulo: "Codex (OpenAI)", nome: "Codex", plano: codex.plan, pico: peak(codex.fiveHour), corpo: codexBlock(false) }]
      : [],
  contas: { titulo: "Codex", render: renderCodexCard, atualizar: (forcar) => refreshCodex(forcar) },
  ligar() {
    void refreshCodex();
    clearInterval(codexTimer);
    codexTimer = window.setInterval(() => void refreshCodex(), 3 * 60_000); // backend faz cache e respeita 429
  },
  desligar() {
    clearInterval(codexTimer);
    codex = null;
    renderFooter();
    return true;
  },
};
