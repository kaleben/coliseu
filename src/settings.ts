// Preferências do usuário + tela de Configurações.
import { api, type Group } from "./transport";
import { icon } from "./icons";
import { THEMES, TERM_FONTS, type ThemeId } from "./themes";
import qrcode from "qrcode-generator";
import type { RemoteStatus } from "./transport";
import { esc } from "./labels";
import { langPref, type LangPref, locale, localized, setLangPref, t } from "./i18n";
import { checkForUpdate, versionLine } from "./update";

export interface NotifySettings {
  waiting: boolean;
  done: boolean;
  subagent: boolean;
  longCmd: boolean;
  longCmdSecs: number;
  exited: boolean;
  onlyUnfocused: boolean;
  sound: boolean;
  /** Também envia para os celulares inscritos (Web Push). */
  push: boolean;
  mutedGroups: string[];
}

export interface UiSettings {
  /** Bloco de uso do Codex no rodapé da sidebar. */
  showCodex: boolean;
  theme: ThemeId;
  termFont: string;
  termFontCustom: string;
  termShell: string;
  termFontSize: number;
  /** Altura da linha do terminal (múltiplo da altura da fonte). */
  termLineHeight: number;
  termCursorBlink: boolean;
  /** Traço mais grosso (peso 500), como o font-thicken do Ghostty. */
  termThicken: boolean;
}

export interface PrEvents {
  newPr: boolean;
  review: boolean;
  ciFail: boolean;
  ciPass: boolean;
  ciPending: boolean;
  comment: boolean;
  waitingMe: boolean;
  closed: boolean;
}

export interface PrSettings {
  enabled: boolean;
  orgs: string[];
  logins: string[];
  intervalMin: number;
  /** Interruptor geral das notificações de PR. */
  notify: boolean;
  /** Avisar mesmo com o Coliseu em foco. */
  notifyFocused: boolean;
  events: PrEvents;
}

export interface Settings {
  notify: NotifySettings;
  ui: UiSettings;
  prs: PrSettings;
  /** Primeiros passos já vistos (docs/ONBOARDING_SPEC.md). */
  onboarding: { done: boolean };
}

export const DEFAULTS: Settings = {
  notify: {
    waiting: true,
    done: true,
    subagent: false,
    longCmd: false,
    longCmdSecs: 30,
    exited: false,
    onlyUnfocused: true,
    push: true,
    sound: true,
    mutedGroups: [],
  },
  ui: {
    showCodex: true,
    theme: "preto",
    termFont: navigator.userAgent.includes("Mac") ? "menlo" : "ubuntu",
    termFontCustom: "",
    termShell: "",
    termFontSize: 15,
    termLineHeight: 1.1,
    termCursorBlink: true,
    termThicken: false,
  },
  onboarding: { done: false },
  prs: {
    enabled: true,
    // Vazios: a conta logada no `gh`, em todas as organizações.
    orgs: [],
    logins: [],
    intervalMin: 5,
    notify: true,
    notifyFocused: false,
    events: {
      newPr: true,
      review: true,
      ciFail: true,
      ciPass: true,
      ciPending: false,
      comment: true,
      waitingMe: true,
      closed: true,
    },
  },
};

export let settings: Settings = structuredClone(DEFAULTS);

export function loadSettings(raw: unknown) {
  const r = (raw ?? {}) as Partial<Settings>;
  settings = {
    notify: { ...DEFAULTS.notify, ...(r.notify ?? {}) },
    ui: { ...DEFAULTS.ui, ...(r.ui ?? {}) },
    onboarding: { ...DEFAULTS.onboarding, ...(r.onboarding ?? {}) },
    prs: { ...DEFAULTS.prs, ...(r.prs ?? {}), events: { ...DEFAULTS.prs.events, ...(r.prs?.events ?? {}) } },
  };
}

function save() {
  api.settingsSave(settings);
}

type BoolKey = { [K in keyof NotifySettings]: NotifySettings[K] extends boolean ? K : never }[keyof NotifySettings];

const EVENTS: [BoolKey, string, string][] = localized(() => [
  ["waiting", t("Aguardando você"), t("O Claude ou o Codex pediu permissão ou fez uma pergunta.")],
  ["done", t("Agente concluiu"), t("O Claude ou o Codex terminou de processar.")],
  ["subagent", t("Subagent concluído"), t("Um subagent terminou o trabalho.")],
  ["longCmd", t("Comando longo terminou"), t("Build, testes, deploy… que rodaram por muito tempo.")],
  ["exited", t("Terminal encerrado"), t("O shell de um terminal fechou.")],
]);

const PR_EVENTS: [keyof PrEvents, string, string][] = localized(() => [
  ["newPr", t("PR nova"), t("Uma PR sua foi aberta.")],
  ["review", t("Review mudou"), t("Aprovada ou mudanças pedidas.")],
  ["ciFail", t("CI falhou"), t("Algum check falhou.")],
  ["ciPass", t("CI passou"), t("Todos os checks passaram.")],
  ["ciPending", t("CI começou a rodar"), t("Checks em execução (avisa bastante).")],
  ["comment", t("Comentário ou review novo"), t("De outra pessoa (os seus e os de bots não contam).")],
  ["waitingMe", t("Passou a aguardar você"), t("A vez de agir na PR é sua.")],
  ["closed", t("Mesclada ou fechada"), t("A PR saiu da lista.")],
]);

const toggle = (key: string, label: string, desc: string, on: boolean) => `
  <label class="row toggle">
    <span class="tl"><b>${esc(label)}</b><small>${esc(desc)}</small></span>
    <input type="checkbox" data-key="${key}" ${on ? "checked" : ""} />
    <span class="sw"></span>
  </label>`;

type Tab = "look" | "notify" | "sidebar" | "prs" | "browser" | "remote";
let lastTab: Tab = "look";

export function openSettings(groups: Group[], onClose: () => void, onChange: () => void = () => {}) {
  const root = document.querySelector<HTMLElement>("#modal-root")!;
  const n = settings.notify;
  const ui = settings.ui;

  const pages = (): Record<Tab, string> => ({
    look: `
      <h3>${t("Aparência")}</h3>
      <div class="field">
        <label><span class="label">Idioma · Language</span>
          <select data-key="ui:lang">${(
            [
              ["auto", "Automático (sistema) · Automatic (system)"],
              ["pt", "Português"],
              ["en", "English"],
            ] as const
          )
            .map(([v, label]) => `<option value="${v}" ${langPref() === v ? "selected" : ""}>${label}</option>`)
            .join("")}</select></label>
      </div>
      <div class="field">
        <div class="label">${t("Tema")}</div>
        <div class="themes">
          ${THEMES.map(
            (th) => `<button class="theme-card ${ui.theme === th.id ? "on" : ""}" data-theme-pick="${th.id}">
              <span class="swatch sw-${th.id}"><i></i><i></i><i></i></span>
              <b>${esc(th.label)}</b><small>${esc(th.desc)}</small></button>`,
          ).join("")}
        </div>
      </div>
      <div class="field two">
        <label><span class="label">${t("Fonte do terminal")}</span>
          <select data-key="ui:termFont">${TERM_FONTS.map(
            (f) => `<option value="${f.id}" ${ui.termFont === f.id ? "selected" : ""}>${esc(f.label)}</option>`,
          ).join("")}</select></label>
        <label><span class="label">${t("Tamanho")}</span>
          <input type="number" min="9" max="28" step="1" data-key="ui:termFontSize" value="${ui.termFontSize}" /></label>
      </div>
      <div class="field" id="font-custom" ${ui.termFont === "custom" ? "" : "hidden"}>
        <label><span class="label">${t("Nome da fonte")}</span>
          <input type="text" data-key="ui:termFontCustom" value="${esc(ui.termFontCustom)}" placeholder="${t("ex.: Fira Code, Hack Nerd Font")}" spellcheck="false" /></label>
        <p class="hint">${t("A fonte precisa estar instalada no sistema. Se não existir, o terminal usa a fonte padrão.")}</p>
      </div>
      ${api.native ? `<div class="field">
        <label><span class="label">${t("Shell dos terminais")}</span>
          <select data-key="ui:termShell" id="term-shell"><option value="">${t("Padrão do sistema")}</option></select></label>
        <p class="hint">${t("Vale para os terminais novos. Os abertos continuam no shell em que nasceram.")}</p>
      </div>` : ""}
      <div class="field two">
        <label><span class="label">${t("Altura da linha")}</span>
          <input type="number" min="1" max="2" step="0.01" data-key="ui:termLineHeight" value="${ui.termLineHeight}" /></label>
      </div>
      <div class="group-box">
        ${toggle("ui:termThicken", t("Traço mais grosso"), t("Letras um pouco mais pesadas, como o font-thicken do Ghostty."), ui.termThicken)}
        ${toggle("ui:termCursorBlink", t("Cursor piscando"), t("Desligado, o cursor fica fixo."), ui.termCursorBlink)}
      </div>
      ${api.native ? `<div class="field"><div class="label">${t("Primeiros passos")}</div>
        <p class="hint" style="margin:0 0 8px">${t("Ferramentas, conta, grupos, GitHub, navegador, celular e avisos, um passo de cada vez.")}</p>
        <button class="btn" data-act="onboarding" style="align-self:flex-start">${t("Refazer os primeiros passos")}</button></div>
      <div class="field"><div class="label">${t("Versão")}</div>
        <p class="hint" style="margin:0 0 8px" data-version>${esc(versionLine())}</p>
        <button class="btn" data-act="update-check" style="align-self:flex-start">${t("Procurar atualização")}</button></div>` : ""}`,
    notify: `
      <h3>${t("Notificações")}</h3>
      <div class="group-box">
        ${EVENTS.map(([k, l, d]) => toggle(k, l, d, n[k])).join("")}
        <label class="row inline ${n.longCmd ? "" : "off"}" id="long-secs">
          <span class="tl"><small>${t("Considerar “longo” a partir de")}</small></span>
          <input type="number" min="5" max="3600" step="5" data-key="longCmdSecs" value="${n.longCmdSecs}" /><small>s</small>
        </label>
      </div>
      <div class="group-box">
        ${toggle("onlyUnfocused", t("Só com o Coliseu em segundo plano"), t("Com a janela em foco, nenhuma notificação aparece."), n.onlyUnfocused)}
        ${toggle("sound", t("Som"), t("Toca o som de mensagem do sistema."), n.sound)}
      </div>
      <div class="field">
        <div class="label">${t("Grupos notificados")}</div>
        <div class="groups-mute">
          ${groups
            .map(
              (g) => `<label class="chip" style="--c:${g.color}">
                <input type="checkbox" data-group="${esc(g.id)}" ${n.mutedGroups.includes(g.id) ? "" : "checked"} />
                <span>${esc(g.name)}</span></label>`,
            )
            .join("")}
        </div>
      </div>
      <div class="group-box">
        ${toggle("push", t("Enviar também para o celular"), t("Os mesmos avisos chegam no celular, mesmo com o app fechado. Ative no próprio celular: home do app → Receber notificações."), n.push)}
        <div id="push-devices" class="push-devices"><small>${t("Carregando aparelhos…")}</small></div>
      </div>
      <button class="btn" data-act="test">${icon("bell", 14)} ${t("Testar notificação")}</button>`,
    sidebar: `
      <h3>${t("Sidebar")}</h3>
      <div class="group-box">
        ${toggle("ui:showCodex", t("Mostrar o Codex no rodapé"), t("Plano e uso (5h / semanal) do Codex abaixo da conta do Claude."), ui.showCodex)}
      </div>
      <p class="hint">${t("Dica: arraste a borda direita da sidebar para mudar a largura; duplo clique volta ao padrão.")}</p>`,
    prs: `
      <h3>${t("Pull requests")}</h3>
      <div class="group-box">
        ${toggle("prs:enabled", t("Acompanhar minhas PRs"), t("Mostra a tela de PRs (Ctrl+Shift+P) e o contador na sidebar."), settings.prs.enabled)}
      </div>
      <div class="field">
        <div class="label">${t("Notificações")}</div>
        <div class="group-box">
          ${toggle("prs:notify", t("Notificar mudanças nas PRs"), t("Interruptor geral — os itens abaixo escolhem o quê."), settings.prs.notify)}
        </div>
        <div class="group-box ${settings.prs.notify ? "" : "off"}" id="pr-events">
          ${PR_EVENTS.map(([k, l, d]) => toggle(`prev:${k}`, l, d, settings.prs.events[k])).join("")}
        </div>
        <div class="group-box ${settings.prs.notify ? "" : "off"}" id="pr-events-2">
          ${toggle("prs:notifyFocused", t("Avisar mesmo com o Coliseu em foco"), t("Por padrão segue a regra geral (só em segundo plano)."), settings.prs.notifyFocused)}
        </div>
      </div>
      <div class="field"><div class="label">${t("Conta do GitHub")}</div><p class="hint" id="gh-who">${t("Verificando o <code>gh</code>…")}</p></div>
      <label><span class="label">${t("Organizações (opcional, separadas por vírgula)")}</span>
        <input data-key="prs:orgs" value="${esc(settings.prs.orgs.join(", "))}" placeholder="${t("vazio = todas")}" /></label>
      <label><span class="label">${t("Logins (opcional, separados por vírgula)")}</span>
        <input data-key="prs:logins" value="${esc(settings.prs.logins.join(", "))}" placeholder="${t("vazio = a conta logada no gh")}" /></label>
      <label style="width: 220px"><span class="label">${t("Atualizar a cada (minutos)")}</span>
        <input type="number" min="1" max="120" data-key="prs:intervalMin" value="${settings.prs.intervalMin}" /></label>
      <p class="hint">${t("Usa o <code>gh</code> CLI com a conta logada nele. Busca as suas PRs abertas; com organizações, só nelas. Mais de uma conta do GitHub? Informe os logins.")}</p>`,
    browser: `
      <h3>${t("Navegador")}</h3>
      <p class="hint" style="margin:0">${t("O Claude usa o seu Chrome (o de sempre, logado) para testar fluxos, preencher e investigar o console e a rede. O caminho principal é o <b>Chrome DevTools</b>, que funciona com qualquer conta do Claude.")}</p>
      <div id="nav-box"><div class="hint">${t("verificando…")}</div></div>`,
    remote: `
      <h3>${t("Acesso remoto")}</h3>
      <p class="hint" style="margin:0">${t("Abra o Coliseu no navegador do celular pela sua rede Tailscale: mesma sidebar, mesmos terminais.")}</p>
      <div id="remote-box"><div class="hint">${t("carregando…")}</div></div>`,
  });

  const NAV: [Tab, string, Parameters<typeof icon>[0]][] = [
    ["look", t("Aparência"), "palette"],
    ["notify", t("Notificações"), "bell"],
    ["sidebar", t("Sidebar"), "panel"],
    ["prs", t("Pull requests"), "pr"],
    ...(api.native
      ? ([
          ["browser", t("Navegador"), "globe"],
          ["remote", t("Acesso remoto"), "phone"],
        ] as [Tab, string, Parameters<typeof icon>[0]][])
      : []),
  ];

  root.innerHTML = `<div class="backdrop"><div class="modal settings" tabindex="-1">
    <nav class="snav">
      <div class="snav-title">${t("Configurações")}</div>
      ${NAV.map(([id, label, ic]) => `<button data-tab="${id}" class="${lastTab === id ? "on" : ""}">${icon(ic, 15)}<span>${label}</span></button>`).join("")}
    </nav>
    <div class="spage">
      <button class="icon-btn close" data-act="close" title="${t("Fechar (Esc)")}">${icon("x", 16)}</button>
      <div class="spage-body">${pages()[lastTab]}</div>
    </div>
  </div></div>`;

  const m = root.querySelector<HTMLElement>(".modal")!;
  const body = m.querySelector<HTMLElement>(".spage-body")!;
  const close = () => {
    pararNavegador();
    root.innerHTML = "";
    onClose();
  };

  // Salva e aplica a cada mudança.
  m.addEventListener("change", (e) => {
    const el = e.target as HTMLInputElement;
    const key = el.dataset.key;
    if (el.dataset.group) {
      const id = el.dataset.group;
      n.mutedGroups = el.checked ? n.mutedGroups.filter((g) => g !== id) : [...new Set([...n.mutedGroups, id])];
    } else if (key === "longCmdSecs") {
      n.longCmdSecs = Math.max(5, Number(el.value) || DEFAULTS.notify.longCmdSecs);
    } else if (key === "ui:termFontSize") {
      ui.termFontSize = Math.min(28, Math.max(9, Number(el.value) || DEFAULTS.ui.termFontSize));
    } else if (key === "ui:termLineHeight") {
      ui.termLineHeight = Math.min(2, Math.max(1, Number(el.value) || DEFAULTS.ui.termLineHeight));
    } else if (key === "ui:termFont") {
      ui.termFont = el.value;
      m.querySelector<HTMLElement>("#font-custom")?.toggleAttribute("hidden", el.value !== "custom");
    } else if (key === "ui:termFontCustom") {
      ui.termFontCustom = el.value.trim();
    } else if (key === "ui:lang") {
      setLangPref(el.value as LangPref);
      root.innerHTML = "";
      openSettings(groups, onClose, onChange);
      return;
    } else if (key === "ui:termShell") {
      ui.termShell = el.value;
    } else if (key === "prs:orgs" || key === "prs:logins") {
      const list = el.value.split(",").map((x) => x.trim()).filter(Boolean);
      if (key === "prs:orgs") settings.prs.orgs = list;
      else settings.prs.logins = list;
    } else if (key === "prs:intervalMin") {
      settings.prs.intervalMin = Math.min(120, Math.max(1, Number(el.value) || DEFAULTS.prs.intervalMin));
    } else if (key === "prs:enabled" || key === "prs:notify" || key === "prs:notifyFocused") {
      settings.prs[key.slice(4) as "enabled" | "notify" | "notifyFocused"] = el.checked;
      m.querySelectorAll("#pr-events, #pr-events-2").forEach((b) => b.classList.toggle("off", !settings.prs.notify));
    } else if (key?.startsWith("prev:")) {
      settings.prs.events[key.slice(5) as keyof PrEvents] = el.checked;
    } else if (key?.startsWith("ui:")) {
      (ui as unknown as Record<string, boolean>)[key.slice(3)] = el.checked;
    } else if (key) {
      (n as unknown as Record<string, boolean>)[key] = el.checked;
    }
    m.querySelector("#long-secs")?.classList.toggle("off", !n.longCmd);
    save();
    onChange();
  });
  m.addEventListener("click", (e) => {
    const tgt = e.target as HTMLElement;
    const tab = tgt.closest<HTMLElement>("[data-tab]")?.dataset.tab as Tab | undefined;
    if (tab) {
      lastTab = tab;
      pararNavegador();
      body.innerHTML = pages()[tab];
      if (tab === "browser") void loadNavegador(m);
      if (tab === "look") void loadShells(m);
      if (tab === "remote") void loadRemote(m);
      if (tab === "notify") void loadPushDevices(m);
      if (tab === "prs") void loadGhUser(m);
      m.querySelectorAll(".snav [data-tab]").forEach((b) => b.classList.toggle("on", (b as HTMLElement).dataset.tab === tab));
      return;
    }
    const pick = tgt.closest<HTMLElement>("[data-theme-pick]")?.dataset.themePick as ThemeId | undefined;
    if (pick) {
      ui.theme = pick;
      m.querySelectorAll(".theme-card").forEach((c) => c.classList.toggle("on", (c as HTMLElement).dataset.themePick === pick));
      save();
      onChange();
      return;
    }
    const act = tgt.closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "close") close();
    if (act === "update-check") {
      const b = tgt.closest<HTMLButtonElement>("[data-act]")!;
      const hint = m.querySelector<HTMLElement>("[data-version]");
      b.disabled = true;
      b.textContent = t("Procurando…");
      void checkForUpdate(true).then((i) => {
        b.disabled = false;
        b.textContent = t("Procurar atualização");
        if (!hint) return;
        if (!i) hint.textContent = t("Não deu para conferir agora.");
        else if (i.latest) hint.textContent = `${versionLine()} ${t("Há versão nova (veja o aviso no canto).")}`;
        else hint.textContent = i.supported ? `${versionLine()} ${t("Você está na versão mais recente.")}` : versionLine();
      });
    }
    if (act === "nav-check") void loadNavegador(m);
    if (act === "nav-depuracao") void api.navegadorAbrirDepuracao().catch((err) => navErro(m, String(err)));
    if (act === "nav-copiar") void api.clipboardWrite(tgt.closest<HTMLElement>("[data-cmd]")!.dataset.cmd!);
    if (act === "nav-baixar") api.openUrl("https://www.google.com/chrome/");
    if (act === "nav-mcp") {
      const b = tgt.closest<HTMLButtonElement>("[data-act]")!;
      b.disabled = true;
      b.textContent = t("Ligando…");
      void api
        .navegadorMcpAdd()
        .then(() => loadNavegador(m))
        .catch((err) => {
          navErro(m, String(err));
          b.disabled = false;
          b.textContent = t("Ligar");
        });
    }
    if (act === "onboarding") {
      close();
      window.dispatchEvent(new Event("coliseu:onboarding"));
    }
    // Teste: desktop e, se ligado, também os celulares (mesmo com a janela em foco).
    if (act === "test") api.notify("Coliseu", t("Notificações funcionando ✔"), undefined, n.sound, n.push);
    const dev = tgt.closest<HTMLElement>("[data-push]");
    if (dev) void pushDeviceAction(m, dev.dataset.push!, dev.dataset.endpoint!);
  });
  m.onkeydown = (e) => {
    if (e.key === "Escape") close();
  };
  root.querySelector<HTMLElement>(".backdrop")!.addEventListener("mousedown", (e) => {
    if (e.target === e.currentTarget) close();
  });
  if (lastTab === "remote") void loadRemote(m);
  if (lastTab === "notify") void loadPushDevices(m);
  if (lastTab === "prs") void loadGhUser(m);
  if (lastTab === "browser") void loadNavegador(m);
  if (lastTab === "look") void loadShells(m);
  m.focus();
}

// ---------- Celulares inscritos (Web Push) ----------

async function loadPushDevices(m: HTMLElement) {
  const box = m.querySelector<HTMLElement>("#push-devices");
  if (!box) return;
  try {
    const list = await api.pushDevices();
    box.innerHTML = list.length
      ? list
          .map(
            (d) => `<div class="push-dev"><span>${icon("phone", 14)} ${esc(d.label)} <small>${t("desde {date}", { date: new Date(d.createdAt).toLocaleDateString(locale()) })}</small></span>
              <span><button class="btn sm" data-push="test" data-endpoint="${esc(d.endpoint)}">${t("Testar")}</button>
              <button class="btn sm danger" data-push="remove" data-endpoint="${esc(d.endpoint)}">${t("Remover")}</button></span></div>`,
          )
          .join("")
      : `<small>${t("Nenhum celular inscrito ainda.")}</small>`;
  } catch (e) {
    box.innerHTML = `<small>${t("Não deu para listar os aparelhos: {error}", { error: esc(String(e)) })}</small>`;
  }
}

async function pushDeviceAction(m: HTMLElement, act: string, endpoint: string) {
  try {
    if (act === "test") await api.pushTest(endpoint);
    if (act === "remove") await api.pushUnsubscribe(endpoint);
  } catch (e) {
    alert(String(e));
  }
  void loadPushDevices(m);
}

/** "Conectado como @login" (conta do `gh`) nas configurações de PRs. */
async function loadShells(m: HTMLElement) {
  const sel = m.querySelector<HTMLSelectElement>("#term-shell");
  if (!sel || !api.shellsList) return;
  const list = await api.shellsList().catch(() => [] as string[]);
  const cur = settings.ui.termShell;
  const opts = cur && !list.includes(cur) ? [...list, cur] : list;
  sel.innerHTML = `<option value="">${t("Padrão do sistema")}</option>${opts
    .map((s) => `<option value="${esc(s)}" ${s === cur ? "selected" : ""}>${esc(s.split("/").pop() ?? s)} (${esc(s)})</option>`)
    .join("")}`;
}

async function loadGhUser(m: HTMLElement) {
  const who = await api.prsWhoami().catch(() => null);
  const el = m.querySelector("#gh-who");
  if (!el) return;
  el.innerHTML = who
    ? t("Conectado como <b>@{login}</b> (a conta logada no <code>gh</code>).", { login: esc(who) })
    : t("O <code>gh</code> não está instalado ou não tem login. Rode <code>gh auth login</code> no terminal, ou informe seus logins abaixo.");
}

// ---------- Navegador (docs/NAVEGADOR_SPEC.md) ----------

let navTimer = 0;

function pararNavegador() {
  window.clearInterval(navTimer);
  navTimer = 0;
}

function navErro(m: HTMLElement, msg: string) {
  const el = m.querySelector<HTMLElement>("#nav-erro");
  if (el) el.textContent = msg;
}

const navItem = (ok: boolean, titulo: string, detalhe: string, acao = "") => `
  <div class="navc-item ${ok ? "ok" : ""}">
    <span class="navc-ic">${ok ? icon("check", 14) : "○"}</span>
    <div class="navc-txt"><b>${titulo}</b><small>${detalhe}</small></div>
    ${ok ? "" : acao}
  </div>`;

async function loadNavegador(m: HTMLElement) {
  const c = await api.navegadorCheck().catch(() => null);
  const box = m.querySelector<HTMLElement>("#nav-box");
  if (!box) return;
  if (!c) {
    box.innerHTML = `<p class="hint">${t("Não deu para verificar agora.")}</p>`;
    return;
  }
  const atualizar = "sudo apt install --only-upgrade google-chrome-stable";
  const copiar = (cmd: string) =>
    `<span class="navc-cmd" data-cmd="${esc(cmd)}"><code>${esc(cmd)}</code><button class="btn sm" data-act="nav-copiar">${t("Copiar")}</button></span>`;
  const pronto = c.versaoOk && c.depuracao && c.mcp && c.mcpAuto && c.node;
  box.innerHTML = `
    <div class="field">
      <div class="label">Chrome DevTools ${pronto ? `<span class="rs on">${icon("check", 13)} ${t("Pronto")}</span>` : ""}</div>
      <div class="group-box navc-list">
        ${navItem(
          c.versaoOk,
          t("Chrome 144 ou mais novo"),
          c.versao ? esc(c.versao) : t("Chrome não encontrado."),
          c.chrome ? copiar(atualizar) : `<button class="btn sm" data-act="nav-baixar">${t("Baixar o Chrome")}</button>`,
        )}
        ${navItem(
          c.depuracao,
          t("Depuração remota ligada"),
          c.aberto ? t("No Chrome, ligue <b>Allow remote debugging</b>. É o que deixa o Claude usar o Chrome já aberto.") : t("Abra o Chrome primeiro."),
          c.aberto ? `<button class="btn sm" data-act="nav-depuracao">${t("Abrir no Chrome")}</button>` : "",
        )}
        ${navItem(c.node, "Node.js", c.node ? t("Encontrado.") : t("Necessário para rodar o DevTools (npx). Veja os Primeiros passos."))}
        ${navItem(
          c.mcp && c.mcpAuto,
          t("Ligado no Claude Code"),
          c.mcp && !c.mcpAuto
            ? t("Está sem <code>--autoConnect</code>: o Claude abre um Chrome separado, sem os seus logins.")
            : t("Vale para todas as contas do Claude. As sessões novas já enxergam."),
          c.mcp ? copiar(c.comando) : `<button class="btn sm primary" data-act="nav-mcp">${t("Ligar")}</button>`,
        )}
      </div>
      <p class="hint" id="nav-erro"></p>
      <button class="btn" data-act="nav-check" style="align-self:flex-start">${t("Verificar de novo")}</button>
    </div>
    <div class="field">
      <div class="label">${t("Extensão Claude in Chrome (opcional)")}</div>
      <p class="hint" style="margin:0">${c.extensao ? (c.conector ? t("Instalada e ligada ao Claude Code.") : t("Instalada. Rode <code>/chrome</code> num <code>claude</code> para ligar.")) : t("Não instalada. O DevTools já faz o mesmo.")}
        ${t("Ela só conecta quando está logada na <b>mesma conta</b> do <code>claude</code> do terminal.")}</p>
      <p class="hint navc-hint" style="margin:0">${t("Quando o Claude está mexendo no navegador, o terminal mostra {devtools} (DevTools) ou {extensao} (extensão).", { devtools: `<span class="nav-on via-devtools">${icon("globe", 12)}</span>`, extensao: `<span class="nav-on via-extensao">${icon("globe", 12)}</span>` })}</p>
    </div>`;
  // Enquanto falta algo que se resolve fora do app (Chrome, depuração), confere sozinho.
  pararNavegador();
  if (!pronto) navTimer = window.setInterval(() => void loadNavegador(m), 3000);
}

// ---------- Acesso remoto ----------

function qrSvg(text: string) {
  const qr = qrcode(0, "M");
  qr.addData(text);
  qr.make();
  return qr.createSvgTag({ cellSize: 4, margin: 3, scalable: true });
}

function remoteHtml(st: RemoteStatus) {
  const phoneUrl = st.urls.find((u) => !u.includes("127.0.0.1"));
  const statusLine = st.running
    ? `<span class="rs on">${icon("check", 13)} ${t("Ligado")}</span>`
    : st.enabled
      ? `<span class="rs warn">${t("Ligado, mas não está escutando")}</span>`
      : `<span class="rs">${t("Desligado")}</span>`;
  return `
    <div class="group-box">
      <label class="row toggle">
        <span class="tl"><b>${t("Permitir acesso pelo celular")}</b><small>${t("Servidor só no IP do Tailscale ({ip}) e em 127.0.0.1.", { ip: esc(st.tailscaleIp ?? t("não encontrado")) })}</small></span>
        <input type="checkbox" data-remote="toggle" ${st.enabled ? "checked" : ""} />
        <span class="sw"></span>
      </label>
      <div class="row inline">
        <span class="tl"><small>${t("Porta")}</small></span>
        <input type="number" min="1024" max="65535" data-remote="port" value="${st.port}" />
        ${statusLine}
      </div>
    </div>
    ${st.error ? `<div class="pr-errors" style="margin:0">${esc(st.error)}</div>` : ""}
    ${
      st.enabled && phoneUrl
        ? `<div class="remote-share">
            <div class="qr">${qrSvg(phoneUrl)}</div>
            <div class="remote-info">
              <b>${t("No celular")}</b>
              <ol>
                <li>${t("Abra o app do <b>Tailscale</b> e conecte.")}</li>
                <li>${t("Escaneie o QR code com a câmera (ou abra o link abaixo).")}</li>
                <li>${t("No navegador: menu → <b>Adicionar à tela inicial</b>, para abrir como app.")}</li>
              </ol>
              <div class="url-row"><code>${esc(phoneUrl.replace(/t=.*/, "t=•••"))}</code>
                <button class="btn sm" data-remote="copy" data-url="${esc(phoneUrl)}">${icon("copy", 13)} ${t("Copiar link")}</button></div>
            </div>
          </div>
          <div class="group-box">
            <div class="row inline">
              <span class="tl"><b>${t("Token de acesso")}</b><small>${t("Gerar um novo invalida o link/QR atual e desconecta celulares já logados.")}</small></span>
              <button class="btn sm" data-remote="token">${icon("refresh", 13)} ${t("Gerar novo")}</button>
            </div>
          </div>`
        : ""
    }`;
}

async function loadRemote(m: HTMLElement) {
  const box = m.querySelector<HTMLElement>("#remote-box");
  if (!box) return;
  const show = (st: RemoteStatus) => (box.innerHTML = remoteHtml(st));
  try {
    show(await api.remoteStatus());
  } catch (e) {
    box.innerHTML = `<div class="pr-errors" style="margin:0">${esc(String(e))}</div>`;
    return;
  }
  if (box.dataset.bound) return;
  box.dataset.bound = "1";
  box.addEventListener("change", async (e) => {
    const el = e.target as HTMLInputElement;
    const enabled = box.querySelector<HTMLInputElement>("[data-remote=toggle]")!.checked;
    const port = Number(box.querySelector<HTMLInputElement>("[data-remote=port]")?.value) || undefined;
    if (el.dataset.remote === "toggle" || el.dataset.remote === "port") show(await api.remoteSet(enabled, port));
  });
  box.addEventListener("click", async (e) => {
    const b = (e.target as HTMLElement).closest<HTMLElement>("[data-remote]");
    if (!b) return;
    if (b.dataset.remote === "token" && confirm(t("Gerar um novo token? O link/QR atual para de funcionar."))) show(await api.remoteNewToken());
    if (b.dataset.remote === "copy") {
      await api.clipboardWrite(b.dataset.url!);
      b.innerHTML = `${icon("check", 13)} ${t("Copiado")}`;
    }
  });
}
