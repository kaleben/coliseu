// Primeiros passos: tela cheia, preta, em passos (docs/ONBOARDING_SPEC.md).
import "@fontsource/besley/600.css";
import "./onboarding.css";
import qrcode from "qrcode-generator";
import { api, type Account, type Group, type NavegadorCheck, type SetupCheck } from "./transport";
import { settings } from "./settings";
import { definir, ligado } from "./recursos";
import { Pane } from "./pane";
import { esc } from "./labels";
import { localized, t } from "./i18n";

/** Terminais temporários das linhas de comando: o layout principal não abre aba para eles. */
export const setupTerms = new Set<string>();

export interface OnboardingHost {
  groups(): Group[];
  /** Recarrega grupos/terminais do core e redesenha o app. */
  reload(): Promise<void>;
  /** "Abrir o primeiro terminal" no fim. */
  openTerminal(groupId: string): void;
  onClose(): void;
}

export function shouldOnboard(terminals: number) {
  return api.native && !settings.onboarding.done && terminals === 0;
}

const COLORS = ["#a855f7", "#f59e0b", "#22c55e", "#3b82f6", "#ef4444", "#ec4899", "#14b8a6", "#e5e5e5"];
const IS_MAC = navigator.userAgent.includes("Mac");
/** Pacotes do gerenciador do sistema: Homebrew no macOS, apt no Ubuntu/Debian. */
const PKG: Record<string, string> = IS_MAC
  ? { tmux: "tmux", node: "node", gh: "gh" }
  : { tmux: "tmux", node: "nodejs", gh: "gh", xdotool: "xdotool" };
const pkgInstall = (pkgs: string[]) => (IS_MAC ? `brew install ${pkgs.join(" ")}` : `sudo apt install -y ${pkgs.join(" ")}`);
const ALL_TOOLS: [string, string, string, string, boolean][] = localized(() => [
  ["tmux", "🧱", "tmux", t("Mantém as sessões vivas mesmo se o app fechar."), true],
  ["claude", "✳️", "Claude Code", t("O agente que o Coliseu organiza."), true],
  ["node", "🟢", "Node.js", t("Necessário para o modo chat."), true],
  ["gh", "🐙", "GitHub CLI", t("Painel de pull requests."), false],
  ["xdotool", "🪟", "xdotool", t("Clicar numa notificação traz o Coliseu para a frente."), false],
]);
// No macOS a janela vem para a frente sem xdotool.
const TOOLS = ALL_TOOLS.filter(([k]) => !IS_MAC || k !== "xdotool");

interface Step {
  id: string;
  render: (el: HTMLElement) => void | Promise<void>;
  next?: string;
  optional?: boolean;
}

let host: OnboardingHost;
let root: HTMLElement | null = null;
let at = 0;
let check: SetupCheck = { tools: [], tsRunning: false, tsHttps: false, tsOperator: false, tsPhones: [], voice: false, home: "" };
let projects: string[] = [];
let created: Group[] = [];
let draft = { name: "", path: "~/", color: COLORS[0], account: "" };
let remoteOn = false;
let phoneUrl = "";
let accounts: Account[] = [];
let activeAcc: string | null = null;
let loginFlow: string | null = null;
/** Primeira verificação (o passo das ferramentas espera por ela). */
let ready: Promise<unknown> = Promise.resolve();

const has = (t: string) => check.tools.includes(t);
const $ = <T extends Element = HTMLElement>(s: string, r: ParentNode = document) => r.querySelector<T>(s)!;
const h = (html: string) => {
  const t = document.createElement("template");
  t.innerHTML = html.trim();
  return t.content;
};

async function refresh() {
  check = await api.setupCheck().catch(() => check);
}

// ---------- terminal embutido ----------

/** O terminal temporário aberto agora (um por vez). */
let live: { id: string; pane: Pane; timer: number } | null = null;

function closeLive() {
  if (!live) return;
  const { id, pane, timer } = live;
  live = null;
  clearInterval(timer);
  pane.dispose();
  void api.termKill(id).finally(() => setupTerms.delete(id));
}

/**
 * Linha de terminal com ▶ Rodar: abre um terminal de verdade dentro do cartão e
 * digita o comando. Reverifica a cada 2,5 s; quando `ok()` passa, o passo fica ✓.
 */
function termLine(cmd: string, ok: () => boolean) {
  const box = h(`<div class="ob-term"><div class="ob-term-cmd"><span class="p">$</span><code></code>
    <button class="ob-btn" type="button" data-copy>${t("Copiar")}</button>
    <button class="ob-btn primary" type="button" data-run>${t("▶ Rodar")}</button></div></div>`).firstElementChild as HTMLElement;
  $("code", box).textContent = cmd;
  const copy = $<HTMLButtonElement>("[data-copy]", box);
  copy.onclick = () => void api.clipboardWrite(cmd).then(() => (copy.textContent = t("Copiado")));
  const run = $<HTMLButtonElement>("[data-run]", box);
  run.onclick = async () => {
    closeLive();
    const g = host.groups()[0];
    if (!g) return;
    run.disabled = true;
    run.textContent = t("Rodando…");
    let term;
    try {
      term = await api.termCreate(g.id, { cwd: "~", title: t("configuração") });
    } catch (e) {
      run.disabled = false;
      run.textContent = t("▶ Rodar");
      box.append(h(`<div class="ob-term-err">${esc(String(e))}</div>`));
      return;
    }
    setupTerms.add(term.id);
    const pane = new Pane(term.id, () => false, () => {});
    const wrap = document.createElement("div");
    wrap.className = "ob-term-live";
    wrap.append(pane.el);
    box.append(wrap);
    pane.open();
    pane.focus();
    wrap.scrollIntoView({ block: "nearest", behavior: "smooth" });
    setTimeout(() => api.termInput(term.id, cmd + "\r"), 400);
    let busy = false;
    const timer = window.setInterval(async () => {
      if (busy) return;
      busy = true;
      await refresh();
      busy = false;
      if (ok() && live?.id === term.id) {
        clearInterval(timer);
        run.textContent = t("✓ Feito");
        setTimeout(() => live?.id === term.id && paint(), 1500);
      }
    }, 2500);
    live = { id: term.id, pane, timer };
  };
  return box;
}

// ---------- pedaços ----------

function toggleRow(title: string, desc: string, val: boolean, set: (v: boolean) => void) {
  const r = h(`<div class="ob-tg" role="switch" tabindex="0" aria-checked="${val}"><div><b></b><small></small></div><span class="ob-sw"></span></div>`)
    .firstElementChild as HTMLElement;
  $("b", r).textContent = title;
  $("small", r).textContent = desc;
  const flip = () => {
    const v = r.getAttribute("aria-checked") !== "true";
    r.setAttribute("aria-checked", String(v));
    set(v);
  };
  r.onclick = flip;
  r.onkeydown = (e) => {
    if (e.key === " " || e.key === "Enter") {
      e.preventDefault();
      flip();
    }
  };
  return r;
}

const toggles = (...rows: HTMLElement[]) => {
  const b = document.createElement("div");
  b.className = "ob-toggles";
  b.append(...rows);
  return b;
};

const saveSettings = () => api.settingsSave(settings);

const head = (emoji: string, title: string, lead: string, tag?: string) =>
  h(`${tag ? `<div class="ob-tag">${tag}</div>` : ""}<div class="ob-emoji">${emoji}</div><h1>${title}</h1><p class="ob-lead">${lead}</p>`);

// ---------- passos ----------

function welcome(el: HTMLElement) {
  el.append(head("👋", t("Bem-vindo à arena."),
    t("Em poucos passos o Coliseu fica pronto: conferimos o que falta neste PC, conectamos sua conta do Claude e criamos seu primeiro grupo. Leva uns três minutos.")));
  el.append(h(`<p class="ob-lead small">${t("Os passos opcionais (GitHub, navegador e celular) podem ficar para depois. Tudo aqui também está em Configurações.")}</p>`));
}

function tailscaleUp() {
  // macOS: o app do Tailscale faz o login; no Linux, o daemon pelo sudo.
  if (IS_MAC) return has("tailscale") ? "open -a Tailscale" : "brew install --cask tailscale && open -a Tailscale";
  return has("tailscale") ? "sudo tailscale up" : "curl -fsSL https://tailscale.com/install.sh | sh && sudo tailscale up";
}

function tools(el: HTMLElement) {
  const missingReq = TOOLS.filter(([k, , , , req]) => req && !has(k));
  el.append(head("🧰", t("Primeiro, as ferramentas."),
    missingReq.length
      ? t("Conferimos o que o Coliseu usa neste PC. Falta algo essencial: rode o comando abaixo aqui mesmo.")
      : t("Conferimos o que o Coliseu usa neste PC. O essencial já está aqui; os opcionais liberam recursos extras.")));
  el.append(h(`<div class="ob-checks">${TOOLS.map(([k, ic, name, why, req]) => `<div class="ob-check"><span class="ic">${ic}</span><div><b>${name}</b><small>${why}</small></div>
    <span class="ob-chip ${has(k) ? "ok" : "no"}">${has(k) ? t("instalado") : req ? t("falta") : t("falta · opcional")}</span></div>`).join("")}</div>`));
  const missing = Object.keys(PKG).filter((k) => !has(k));
  if (!has("claude")) el.append(termLine("curl -fsSL https://claude.ai/install.sh | bash", () => has("claude")));
  if (missing.length) {
    el.append(termLine(pkgInstall(missing.map((k) => PKG[k])), () => missing.every(has)));
    el.append(h(IS_MAC
      ? `<p class="ob-hint">${t("Usa o <a href=\"https://brew.sh\" target=\"_blank\">Homebrew</a>; instale-o antes se o comando não existir.")}</p>`
      : `<p class="ob-hint">${t("A senha do sudo é digitada aqui mesmo, como em qualquer terminal. Fora do Ubuntu/Debian, instale pelo gerenciador da sua distro.")}</p>`));
  }
}

async function account(el: HTMLElement) {
  const st = await api.accountsList().catch(() => ({ accounts: [] as Account[], active: null }));
  accounts = st.accounts;
  activeAcc = st.active ?? null;
  el.append(head("🔑", t("Conecte sua conta do Claude."),
    accounts.length
      ? t("Encontramos sua conta neste PC. Dá para adicionar mais contas depois e trocar com um clique.")
      : t("Entre com a conta da Anthropic que você usa no Claude Code. Dá para adicionar mais contas depois e trocar com um clique.")));
  for (const a of accounts) {
    const on = a.id === activeAcc;
    const name = a.alias || a.label;
    const card = h(`<div class="ob-card ${on ? "on" : ""}"><div class="ob-acct"><span class="ob-avatar"></span><div><b><span></span>${a.plan ? `<span class="ob-plan">${esc(a.plan)}</span>` : ""}</b><small>${on ? t("conta ativa") : t("também neste PC")}</small></div>
      ${on ? `<span class="ob-chip ok">${t("✓ ativa")}</span>` : `<button class="ob-btn" type="button">${t("Usar esta")}</button>`}</div></div>`).firstElementChild as HTMLElement;
    $(".ob-avatar", card).textContent = name.slice(0, 1).toUpperCase();
    $("b span", card).textContent = name;
    card.querySelector("button")?.addEventListener("click", async () => {
      await api.accountSwitch(a.id).catch(() => {});
      paint();
    });
    el.append(card);
  }
  const login = document.createElement("div");
  el.append(login);
  const idle = () => {
    login.replaceChildren(h(`<div class="ob-row"><button class="ob-btn ${accounts.length ? "" : "primary"}" type="button">${accounts.length ? t("Entrar com outra conta") : t("Entrar na conta do Claude")}</button></div>`));
    $("button", login).onclick = start;
  };
  const start = async () => {
    const r = await api.accountLoginBegin();
    loginFlow = r.flowId;
    api.openUrl(r.url);
    login.replaceChildren(h(`<div class="ob-card"><div class="ob-subs">
        <div class="ob-sub"><span class="n">1</span><div class="body"><b>${t("No navegador, entre e clique em Autorizar.")}</b><button class="ob-link" type="button" data-again>${t("Abrir de novo")}</button></div></div>
        <div class="ob-sub"><span class="n">2</span><div class="body"><b>${t("Cole aqui o código que a página mostrar:")}</b>
          <input class="ob-input" placeholder="${t("Cole o código")}" autocomplete="off" spellcheck="false" />
          <div class="ob-err"></div>
          <div class="ob-row"><button class="ob-btn primary" type="button" data-finish>${t("Concluir")}</button><button class="ob-link" type="button" data-cancel>${t("Cancelar")}</button></div></div></div>
      </div></div>`));
    $("[data-again]", login).onclick = () => api.openUrl(r.url);
    $("[data-cancel]", login).onclick = idle;
    const input = $<HTMLInputElement>("input", login);
    const finish = async () => {
      const code = input.value.trim();
      if (!code || !loginFlow) return input.focus();
      const b = $<HTMLButtonElement>("[data-finish]", login);
      b.disabled = true;
      b.textContent = t("Concluindo…");
      try {
        await api.accountLoginFinish(loginFlow, code);
        loginFlow = null;
        paint();
      } catch (e) {
        $(".ob-err", login).textContent = String(e);
        b.disabled = false;
        b.textContent = t("Concluir");
      }
    };
    $("[data-finish]", login).onclick = finish;
    input.onkeydown = (e) => {
      if (e.key === "Enter") void finish();
    };
    input.focus();
  };
  idle();
  el.append(h(`<p class="ob-hint">${t("O login é o oficial da Anthropic. As credenciais ficam só neste PC.")}</p>`));
}

function group(el: HTMLElement) {
  el.append(head("🗂️", t("Onde você trabalha?"),
    t("Um grupo junta os terminais de um projeto ou empresa. Escolha uma pasta: os terminais novos do grupo abrem nela.")));
  if (created.length) {
    el.append(h(`<div class="ob-groups">${created.map((g) => `<div class="ob-group"><i style="background:${esc(g.color)}"></i><b>${esc(g.name)}</b><code>${esc(g.cwd)}</code></div>`).join("")}</div>`));
    el.append(h(`<p class="ob-hint">${t("Quer outro? Preencha de novo abaixo. Depois, Alt+1, Alt+2… troca de grupo.")}</p>`));
  }
  const free = projects.filter((p) => !created.some((g) => g.cwd === p));
  const form = h(`<div class="ob-card">
      ${free.length ? `<div class="ob-field"><label>${t("Projetos com git neste PC (toque para usar)")}</label><div class="ob-sugg">${free.map((f) => `<button type="button" class="${f === draft.path ? "on" : ""}" data-f="${esc(f)}">${esc(f.split("/").pop()!)}</button>`).join("")}</div></div>` : ""}
      <div class="ob-field"><label for="ob-path">${t("Pasta")}</label><div class="ob-folder"><input class="ob-input mono" id="ob-path" autocomplete="off" spellcheck="false"><button class="ob-btn" type="button" data-pick>📁 ${t("Escolher pasta…")}</button></div></div>
      <div class="ob-field"><label for="ob-name">${t("Nome do grupo")}</label><input class="ob-input" id="ob-name" autocomplete="off" placeholder="${t("ex.: Empresa, Pessoal, Cliente X")}"></div>
      ${accounts.length ? `<div class="ob-field"><label>${t("Conta do Claude deste grupo")}</label><div class="ob-sugg">${accounts.map((a) => `<button type="button" class="${a.id === draft.account ? "on" : ""}" data-a="${esc(a.id)}">${esc(a.alias || a.label)}</button>`).join("")}</div></div>` : ""}
      <div class="ob-field"><label>${t("Cor")}</label><div class="ob-swatches">${COLORS.map((c) => `<button type="button" aria-label="${t("Cor {color}", { color: c })}" data-c="${c}" style="background:${c}" class="${c === draft.color ? "on" : ""}"></button>`).join("")}</div></div>
      <div class="ob-err"></div>
      <div class="ob-row"><button class="ob-btn primary" type="button" data-add>${t("Criar grupo")}</button></div>
    </div>`).firstElementChild as HTMLElement;
  const path = $<HTMLInputElement>("#ob-path", form);
  const name = $<HTMLInputElement>("#ob-name", form);
  path.value = draft.path;
  name.value = draft.name;
  path.oninput = () => (draft.path = path.value);
  $("[data-pick]", form).onclick = async () => {
    const dir = await api.pickFolder(draft.path).catch(() => null);
    if (!dir) return;
    draft.path = dir;
    path.value = dir;
    if (!draft.name.trim()) {
      draft.name = dir.split("/").filter((p) => p && p !== "~").pop() ?? "";
      name.value = draft.name;
    }
  };
  name.oninput = () => (draft.name = name.value);
  form.querySelectorAll<HTMLElement>("[data-f]").forEach((b) => (b.onclick = () => {
    draft.path = b.dataset.f!;
    draft.name = draft.path.split("/").pop()!;
    paint();
  }));
  form.querySelectorAll<HTMLElement>("[data-a]").forEach((b) => (b.onclick = () => {
    draft.account = b.dataset.a!;
    form.querySelectorAll("[data-a]").forEach((x) => x.classList.toggle("on", x === b));
  }));
  form.querySelectorAll<HTMLElement>("[data-c]").forEach((b) => (b.onclick = () => {
    draft.color = b.dataset.c!;
    form.querySelectorAll("[data-c]").forEach((x) => x.classList.toggle("on", x === b));
  }));
  $("[data-add]", form).onclick = async () => {
    const n = draft.name.trim();
    if (!n) return name.focus();
    if (accounts.length && !draft.account) {
      $(".ob-err", form).textContent = t("Escolha a conta do Claude deste grupo.");
      return;
    }
    const g: Group = {
      id: n.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") + "-" + Math.random().toString(36).slice(2, 6),
      name: n,
      cwd: draft.path.trim() || "~/",
      color: draft.color,
      account: draft.account || null,
    };
    try {
      await api.groupUpsert(g);
      // O grupo padrão "Projetos" só existia para o primeiro uso: sai se estiver vazio.
      if (!created.length && host.groups().some((x) => x.id === "projetos")) await api.groupDelete("projetos").catch(() => {});
      created.push(g);
      await host.reload();
      draft = { name: "", path: "~/", color: COLORS[(COLORS.indexOf(g.color) + 1) % COLORS.length], account: "" };
      paint();
    } catch (e) {
      $(".ob-err", form).textContent = String(e);
    }
  };
  el.append(form);
}

function github(el: HTMLElement) {
  el.append(head("🐙", t("Acompanhe suas PRs."),
    t("Conecte o GitHub e o Coliseu mostra suas pull requests abertas, com o que está esperando você em destaque."), t("opcional")));
  if (!has("gh")) {
    el.append(termLine(pkgInstall(["gh"]), () => has("gh")));
    el.append(h(`<p class="ob-hint">${t("Primeiro o GitHub CLI. Depois de instalar, o login aparece aqui.")}</p>`));
  } else if (!check.ghUser) {
    el.append(termLine("gh auth login --web --git-protocol https", () => !!check.ghUser));
    el.append(h(`<p class="ob-hint">${t("Aperte Enter no terminal para abrir o navegador e cole o código. Nenhuma senha passa pelo Coliseu.")}</p>`));
  } else {
    const box = h(`<div class="ob-checks"><div class="ob-check"><span class="ic">✅</span><div><b></b><small>${t("pela conta do GitHub CLI")}</small></div><span class="ob-chip ok">ok</span></div></div>`);
    $("b", box).textContent = t("Conectado como @{login}", { login: String(check.ghUser) });
    el.append(box);
    el.append(toggles(toggleRow(t("Mostrar pull requests"), t("Painel com Ctrl+Shift+P e contador na lateral."), ligado("prs"), (v) => {
      void definir("prs", v);
    })));
  }
}

// Navegador: o Claude usa o Chrome do usuário pelo Chrome DevTools MCP
// (docs/NAVEGADOR_SPEC.md). Um item por vez; confere sozinho a cada 3 s.
let nav: NavegadorCheck | null = null;

async function navegador(el: HTMLElement) {
  nav = await api.navegadorCheck().catch(() => null);
  el.append(head("🌐", t("O Claude no seu navegador."),
    t("Ele abre o seu Chrome (o de sempre, logado), testa fluxos, preenche formulários e investiga o console e a rede quando algo quebra."), t("opcional")));
  if (!nav) {
    el.append(h(`<p class="ob-hint">${t("Não deu para verificar o Chrome agora. Dá para fazer depois em Configurações → Navegador.")}</p>`));
    return;
  }
  const c = nav;
  const p = (html: string) => h(`<p class="ob-say">${html}</p>`);
  const frag = (...n: Node[]) => {
    const f = document.createDocumentFragment();
    f.append(...n);
    return f;
  };
  const botao = (texto: string, acao: () => void, primario = true) => {
    const b = h(`<div class="ob-row"><button class="ob-btn ${primario ? "primary" : ""}" type="button"></button></div>`);
    const btn = $("button", b) as HTMLButtonElement;
    btn.textContent = texto;
    btn.onclick = acao;
    return b;
  };
  type Etapa = { done: boolean; title: string; doneTitle: string; body: () => Node };
  const etapas: Etapa[] = [
    {
      done: c.versaoOk, title: c.chrome ? t("Atualize o Chrome") : t("Instale o Chrome"),
      doneTitle: t("Chrome {version} pronto", { version: c.versao?.match(/\d+/)?.[0] ?? "" }),
      body: () => c.chrome
        ? frag(p(t("O seu é o <b>{version}</b>. Para o Claude usar o Chrome já aberto, precisa do 144 ou mais novo.", { version: esc(c.versao ?? "") })),
          termLine("sudo apt update && sudo apt install -y --only-upgrade google-chrome-stable", () => !!nav?.versaoOk),
          h(`<p class="ob-hint">${t("Depois feche e abra o Chrome.")}</p>`))
        : frag(p(t("Baixe o Chrome e instale. Depois volte aqui.")), botao(t("Baixar o Chrome ↗"), () => api.openUrl("https://www.google.com/chrome/"))),
    },
    {
      done: c.depuracao, title: t("Ligue a depuração remota"), doneTitle: t("Depuração remota ligada"),
      body: () => c.aberto
        ? frag(
          p(t("Na página que abrir no Chrome, ligue <b>Allow remote debugging</b>. É o que deixa o Claude usar o seu Chrome aberto. A cada conexão, o Chrome pede a sua permissão.")),
          botao(t("Abrir no Chrome"), () => void api.navegadorAbrirDepuracao().catch(() => {})),
          h(`<p class="ob-wait">⏳ ${t("Esperando a depuração ligar…")}</p>`))
        : frag(p(t("Abra o Chrome. Esta tela confere sozinha quando ele estiver aberto.")), h(`<p class="ob-wait">⏳ ${t("Esperando o Chrome abrir…")}</p>`)),
    },
    {
      done: c.mcp && c.mcpAuto, title: t("Ligue no Claude Code"), doneTitle: t("Ligado no Claude Code (todas as contas)"),
      body: () => {
        if (!c.node) return p(t("Falta o Node.js (passo das ferramentas). Sem ele o Claude não roda o DevTools."));
        if (c.mcp) return p(t("Já existe, mas sem <code>--autoConnect</code> (abre um Chrome separado). Para usar o seu, rode: <code>{command}</code>", { command: esc(c.comando) }));
        const erro = h(`<p class="ob-err"></p>`).firstElementChild as HTMLElement;
        const linha = h(`<div class="ob-row"><button class="ob-btn primary" type="button">${t("Ligar")}</button></div>`).firstElementChild as HTMLElement;
        const btn = $("button", linha) as HTMLButtonElement;
        btn.onclick = async () => {
          btn.disabled = true;
          btn.textContent = t("Ligando…");
          erro.textContent = "";
          try {
            await api.navegadorMcpAdd();
            nav = await api.navegadorCheck().catch(() => nav);
            await paint();
          } catch (e) {
            btn.disabled = false;
            btn.textContent = t("Ligar");
            erro.textContent = String(e);
          }
        };
        return frag(p(t("Adiciona o Chrome DevTools ao Claude Code, com uma regra para o Claude usar o DevTools quando a extensão Claude in Chrome não conectar. Vale para todas as suas contas; as sessões novas já enxergam.")), linha, erro);
      },
    },
  ];
  const cur = etapas.findIndex((x) => !x.done);
  const list = document.createElement("div");
  list.className = "ob-stages";
  etapas.forEach((x, i) => {
    if (x.done) {
      const d = h(`<div class="ob-stage-done"><span>✓</span><span></span></div>`);
      ($("span:last-child", d) as HTMLElement).textContent = x.doneTitle;
      list.append(d);
    } else if (i === cur) {
      const card = h(`<div class="ob-card ob-stage"><div class="ob-stage-h"><span class="n">${i + 1}</span><b></b></div></div>`).firstElementChild as HTMLElement;
      $("b", card).textContent = x.title;
      card.append(x.body());
      list.append(card);
    }
  });
  const faltam = etapas.filter((x, i) => !x.done && i > cur).length;
  if (cur < 0) {
    list.append(h(`<p class="ob-say big">🎉 ${t("Pronto! Peça ao Claude: <i>\"abra o meu sistema e veja os erros do console\"</i>.")}</p>`));
    list.append(h(`<p class="ob-hint flat">${t("A extensão Claude in Chrome é opcional: ela só conecta na conta do Claude em que estiver logada. Detalhes em Configurações → Navegador.")}</p>`));
  } else if (faltam) list.append(h(`<p class="ob-hint flat">${faltam > 1 ? t("+ {n} passos depois deste", { n: faltam }) : t("+ {n} passo depois deste", { n: faltam })}</p>`));
  el.append(list);
  // O que muda fora do app (Chrome, depuração) aparece sozinho.
  if (cur >= 0) {
    stepTimer = window.setInterval(async () => {
      const antes = JSON.stringify(nav);
      nav = await api.navegadorCheck().catch(() => nav);
      if (JSON.stringify(nav) !== antes) void paint();
    }, 3000);
  }
}

// Celular: um passo de cada vez, primeiro no PC e depois no celular. Os feitos
// viram uma linha com ✓; os próximos nem aparecem (só a contagem).
let plat: "android" | "ios" | null = null;
let phoneOpened = false;
let phoneApp = false;
const STORE = {
  android: "https://play.google.com/store/apps/details?id=com.tailscale.ipn",
  ios: "https://apps.apple.com/app/tailscale/id1470499037",
};

function qrNode(text: string, caption: string) {
  const qr = qrcode(0, "M");
  qr.addData(text);
  qr.make();
  const b = h(`<div class="ob-qr"><div class="code">${qr.createSvgTag({ cellSize: 4, margin: 2, scalable: true })}</div><p></p></div>`).firstElementChild as HTMLElement;
  $("p", b).textContent = caption;
  return b;
}

function platPicker(onPick: () => void) {
  const b = h(`<div class="ob-row"><span class="ob-q">${t("Qual é o seu celular?")}</span><button class="ob-btn" type="button" data-p="android">🤖 Android</button><button class="ob-btn" type="button" data-p="ios">📱 iPhone</button></div>`)
    .firstElementChild as HTMLElement;
  b.querySelectorAll<HTMLElement>("[data-p]").forEach((x) => (x.onclick = () => {
    plat = x.dataset.p as "android" | "ios";
    onPick();
  }));
  return b;
}

async function phone(el: HTMLElement) {
  const st = await api.remoteStatus().catch(() => null);
  remoteOn = !!st?.enabled;
  phoneUrl = st?.urls.find((u) => !u.includes("127.0.0.1")) ?? "";
  const ts = has("tailscale") && check.tsRunning;
  const phones = check.tsPhones;
  if (!plat && phones.length) plat = phones.some(([, , os]) => os === "iOS") ? "ios" : "android";
  el.append(head("📱", t("Leve a arena no bolso."),
    t("Responda os agentes pelo celular e receba os avisos lá. Funciona pela sua rede privada do Tailscale: nada fica aberto na internet."), t("opcional")));

  type Stage = { side: "pc" | "cel"; done: boolean; title: string; doneTitle?: string; body: () => Node; poll?: boolean };
  const p = (html: string) => h(`<p class="ob-say">${html}</p>`);
  const frag = (...n: Node[]) => {
    const f = document.createDocumentFragment();
    f.append(...n);
    return f;
  };
  const stages: Stage[] = [
    {
      side: "pc", done: ts, title: t("Conecte este PC ao Tailscale"), doneTitle: t("PC na sua rede Tailscale"),
      body: () => frag(
        p(t("O Tailscale liga seus aparelhos numa rede só sua. Rode abaixo e entre na sua conta quando o navegador abrir (é grátis).")),
        termLine(tailscaleUp(), () => has("tailscale") && check.tsRunning),
      ),
    },
    {
      side: "pc", done: check.tsHttps, title: t("Ligue o HTTPS da sua rede"), doneTitle: t("HTTPS ligado"), poll: true,
      body: () => {
        const b = h(`<div class="ob-row"><button class="ob-btn primary" type="button">${t("Abrir o painel do Tailscale ↗")}</button></div>`);
        ($("button", b) as HTMLElement).onclick = () => api.openUrl("https://login.tailscale.com/admin/dns");
        return frag(p(t("No painel, em <b>DNS</b>, ative <b>MagicDNS</b> e <b>HTTPS Certificates</b>. Sem HTTPS o celular não instala o app nem recebe avisos.")), b,
          h(`<p class="ob-wait">⏳ ${t("Esperando o HTTPS ligar…")}</p>`));
      },
    },
    {
      side: "pc", done: check.tsOperator, title: t("Autorize o Coliseu a pedir o certificado"), doneTitle: t("Certificado autorizado"),
      body: () => frag(p(t("Uma vez só. O sudo pede a sua senha aqui mesmo.")), termLine("sudo tailscale set --operator=$USER", () => check.tsOperator)),
    },
    {
      side: "pc", done: remoteOn && !!phoneUrl, title: t("Ligue o acesso pelo celular"), doneTitle: t("Acesso pelo celular ligado"),
      body: () => {
        const b = h(`<div class="ob-row"><button class="ob-btn primary" type="button">${t("Ligar o acesso")}</button></div>`);
        ($("button", b) as HTMLElement).onclick = async () => {
          await api.remoteSet(true).catch(() => {});
          paint();
        };
        return frag(p(t("O Coliseu passa a atender só na sua rede do Tailscale, com uma senha embutida no link.")), b);
      },
    },
    {
      side: "cel", done: phones.length > 0, title: t("Instale o Tailscale no celular"), poll: true,
      doneTitle: phones.length ? t("Celular na rede: {names}", { names: phones.map(([n]) => n).join(", ") }) : "",
      body: () => {
        if (!plat) return platPicker(() => paint());
        return frag(
          qrNode(STORE[plat], plat === "ios" ? t("Aponte a câmera do celular para baixar o Tailscale na App Store. Depois entre com a mesma conta que você usou no PC.") : t("Aponte a câmera do celular para baixar o Tailscale na Play Store. Depois entre com a mesma conta que você usou no PC.")),
          h(`<p class="ob-wait">⏳ ${t("Esperando o celular aparecer na sua rede…")}</p>`),
        );
      },
    },
    {
      side: "cel", done: phoneOpened, title: t("Abra o Coliseu no celular"), doneTitle: t("Coliseu aberto no celular"),
      body: () => {
        const b = h(`<div class="ob-row"><button class="ob-btn primary" type="button">${t("Abriu no celular")}</button></div>`);
        ($("button", b) as HTMLElement).onclick = () => {
          phoneOpened = true;
          paint();
        };
        return frag(qrNode(phoneUrl, t("Com o Tailscale ligado no celular, aponte a câmera para o código. O Coliseu abre no navegador.")), b);
      },
    },
    {
      side: "cel", done: phoneApp, title: t("Coloque na tela inicial"), doneTitle: t("Virou app no celular"),
      body: () => {
        if (!plat) return platPicker(() => paint());
        const b = h(`<div class="ob-row"><button class="ob-btn primary" type="button">${t("Feito")}</button></div>`);
        ($("button", b) as HTMLElement).onclick = () => {
          phoneApp = true;
          paint();
        };
        return frag(
          p(plat === "ios"
            ? t("No Safari, toque em <b>Compartilhar</b> → <b>Adicionar à Tela de Início</b>.")
            : t("No Chrome, toque no menu <b>⋮</b> → <b>Adicionar à tela inicial</b>.")),
          p(t("Abra pelo ícone novo e toque em <b>Receber notificações</b>. Pronto: os avisos chegam no celular.")),
          b,
        );
      },
    },
  ];

  const cur = stages.findIndex((x) => !x.done);
  const sides = (side: "pc" | "cel") => {
    const all = stages.filter((x) => x.side === side);
    const n = all.filter((x) => x.done).length;
    const now = cur >= 0 && stages[cur].side === side;
    return `<div class="ob-side ${n === all.length ? "done" : now ? "now" : ""}"><span>${side === "pc" ? `💻 ${t("Neste PC")}` : `📱 ${t("No celular")}`}</span><small>${n === all.length ? t("✓ pronto") : t("{n} de {total}", { n, total: all.length })}</small></div>`;
  };
  el.append(h(`<div class="ob-sides">${sides("pc")}${sides("cel")}</div>`));

  const list = document.createElement("div");
  list.className = "ob-stages";
  stages.forEach((x, i) => {
    if (x.done) {
      const d = h(`<div class="ob-stage-done"><span>✓</span><span></span></div>`);
      ($("span:last-child", d) as HTMLElement).textContent = x.doneTitle || x.title;
      list.append(d);
    } else if (i === cur) {
      const c = h(`<div class="ob-card ob-stage"><div class="ob-stage-h"><span class="n">${i + 1}</span><b></b></div></div>`).firstElementChild as HTMLElement;
      $("b", c).textContent = x.title;
      c.append(x.body());
      list.append(c);
    }
  });
  const left = stages.filter((x, i) => !x.done && i > cur).length;
  if (cur < 0) list.append(h(`<p class="ob-say big">🎉 ${t("Pronto! O celular já acompanha a arena.")}</p>`));
  else if (left) list.append(h(`<p class="ob-hint flat">${left > 1 ? t("+ {n} passos depois deste", { n: left }) : t("+ {n} passo depois deste", { n: left })}</p>`));
  el.append(list);

  // Passos que dependem de algo fora do app (painel, celular): confere sozinho.
  if (cur >= 0 && stages[cur].poll) {
    stepTimer = window.setInterval(async () => {
      const before = JSON.stringify(check);
      await refresh();
      if (JSON.stringify(check) !== before) void paint();
    }, 3000);
  }
}

function notify(el: HTMLElement) {
  const n = settings.notify;
  const set = (k: "waiting" | "done" | "sound" | "onlyUnfocused") => (v: boolean) => {
    n[k] = v;
    saveSettings();
  };
  el.append(head("🔔", t("Avisos que importam."), t("O Coliseu avisa quando um agente precisa de você e quando o trabalho termina. Escolha como.")));
  el.append(toggles(
    toggleRow(t("Aguardando você"), t("Na hora, quando um agente pede permissão ou faz uma pergunta."), n.waiting, set("waiting")),
    toggleRow(t("Concluiu"), t("Quando a sessão principal termina (não a cada subagente)."), n.done, set("done")),
    toggleRow(t("Som"), t("Um toque curto junto com o aviso."), n.sound, set("sound")),
    toggleRow(t("Só com o Coliseu em segundo plano"), t("Se você está olhando o app, ele não interrompe."), n.onlyUnfocused, set("onlyUnfocused")),
  ));
  const test = h(`<div class="ob-row"><button class="ob-btn" type="button">${t("Testar um aviso")}</button></div>`);
  ($("button", test) as HTMLElement).onclick = () => api.notify(t("Aguardando você — teste"), t("É assim que os avisos do Coliseu chegam."), undefined, n.sound);
  el.append(test);
  const voice = h(`<div class="ob-card">
      <div class="ob-acct"><span class="ob-big">🎙️</span><div><b>${t("Fale em vez de digitar")}</b><small>${t("Opcional · no PC")}</small></div></div>
      <div class="ob-summary">
        <div><span>1.</span><span>${t("No terminal do Claude, toque no 🎤 ou aperte <b>Alt+K</b> e fale.")}</span></div>
        <div><span>2.</span><span>${t("Toque de novo para parar. O texto é enviado ao Claude.")}</span></div>
      </div>
      <p class="ob-hint flat">${t("Usa o microfone do PC e o modo de voz do próprio Claude Code. No celular não precisa ligar nada: o 🎤 do chat já funciona.")}</p>
    </div>`).firstElementChild as HTMLElement;
  voice.append(toggles(toggleRow(t("Ligar o ditado no PC"), t("Ativa o modo de voz no seu Claude Code."), check.voice, (v) => {
    check.voice = v;
    void api.voiceSet(v);
  })));
  el.append(voice);
}

async function done(el: HTMLElement) {
  const accs = await api.accountsList().catch(() => ({ accounts: [] as Account[] }));
  const st = await api.remoteStatus().catch(() => null);
  const ok = (b: boolean, label: string, later: string) => `<div class="${b ? "" : "later"}"><span>${b ? "✅" : "⏭️"}</span><span>${esc(b ? label : later)}</span></div>`;
  const n = created.length;
  el.append(head("🏛️", t("A arena é sua."), t("Tudo pronto. Abra o primeiro terminal e chame o Claude; o Coliseu avisa quem precisa de você.")));
  el.append(h(`<div class="ob-summary">
      ${ok(["tmux", "claude"].every(has), t("Ferramentas conferidas"), t("Ferramentas: falta instalar algo (passo 1)"))}
      ${ok(accs.accounts.length > 0, t("Conta do Claude conectada"), t("Conta do Claude: depois, no rodapé da lateral"))}
      ${ok(n > 0, n > 1 ? t("{n} grupos criados", { n }) : t("{n} grupo criado", { n }), t('Grupo: fica o padrão "Projetos" na sua pasta pessoal'))}
      ${ok(!!check.ghUser, t("GitHub conectado"), t("GitHub: depois, em Configurações → Pull requests"))}
      ${ok(!!nav && nav.versaoOk && nav.depuracao && nav.mcp && nav.mcpAuto, t("Claude no navegador"), t("Navegador: depois, em Configurações → Navegador"))}
      ${ok(!!st?.enabled, t("Celular ligado"), t("Celular: depois, em Configurações → Acesso remoto"))}
    </div>
    <div class="ob-keys">
      <div class="ob-key"><kbd>Ctrl+Shift+T</kbd><small>${t("Novo terminal")}</small></div>
      <div class="ob-key"><kbd>Alt+1 … 9</kbd><small>${t("Trocar de grupo")}</small></div>
      <div class="ob-key"><kbd>Ctrl+Shift+D</kbd><small>${t("Dividir a tela")}</small></div>
    </div>`));
}

const allSteps: Step[] = localized(() => [
  { id: "inicio", render: welcome, next: t("Começar") },
  { id: "ferramentas", render: tools },
  { id: "conta", render: account },
  { id: "grupo", render: group },
  { id: "github", render: github, optional: true },
  { id: "navegador", render: navegador, optional: true },
  { id: "celular", render: phone, optional: true },
  { id: "avisos", render: notify },
  { id: "pronto", render: done, next: t("Abrir o primeiro terminal") },
]);

/** Passos desta vez: o do navegador só com o recurso ligado (docs/RECURSOS_SPEC.md). */
let steps = allSteps;

let painting = 0;
/** Verificação periódica do passo atual (parada a cada troca de tela). */
let stepTimer = 0;
async function paint() {
  if (!root) return;
  closeLive();
  clearInterval(stepTimer);
  const me = ++painting;
  const st = steps[at];
  $("#ob-bar", root).innerHTML = steps.map((_, i) => `<span class="${i < at ? "done" : i === at ? "now" : ""}"></span>`).join("");
  $("#ob-count", root).textContent = at === 0 ? "" : t("{n} de {total}", { n: at, total: steps.length - 1 });
  $<HTMLElement>("#ob-back", root).hidden = at === 0;
  $<HTMLElement>("#ob-skip", root).hidden = !st.optional;
  $("#ob-next", root).textContent = st.next ?? t("Continuar");
  const el = document.createElement("section");
  el.className = "ob-step";
  if (at > 0) await ready;
  await st.render(el);
  if (me !== painting || !root) return; // outro passo foi pedido enquanto este carregava
  $("#ob-stage", root).replaceChildren(el);
  $("main", root).scrollTop = 0;
}

function go(i: number) {
  at = Math.max(0, Math.min(steps.length - 1, i));
  void paint();
}

function close() {
  closeLive();
  clearInterval(stepTimer);
  settings.onboarding.done = true;
  saveSettings();
  root?.remove();
  root = null;
  host.onClose();
}

export async function openOnboarding(h0: OnboardingHost) {
  if (root) return;
  host = h0;
  steps = allSteps.filter((s) => s.id !== "navegador" || ligado("navegador"));
  at = 0;
  created = [];
  draft = { name: "", path: "~/", color: COLORS[0], account: "" };
  root = document.createElement("div");
  root.className = "onboarding";
  root.innerHTML = `
    <header class="ob-top"><div class="ob-wrap">
      <span class="ob-brand"><i aria-hidden="true"></i>coliseu</span>
      <div class="ob-bar" id="ob-bar" aria-hidden="true"></div>
      <span class="ob-count" id="ob-count"></span>
      <button class="ob-link" type="button" id="ob-close" title="${t("Fechar e configurar depois")}">${t("Configurar depois")} ✕</button>
    </div></header>
    <main><div class="ob-wrap" id="ob-stage" aria-live="polite"></div></main>
    <footer class="ob-foot"><div class="ob-wrap">
      <button class="ob-btn ghost" id="ob-back" type="button">${t("Voltar")}</button>
      <span class="spacer"></span>
      <button class="ob-link" id="ob-skip" type="button">${t("Pular este passo")}</button>
      <button class="ob-btn primary" id="ob-next" type="button">${t("Continuar")}</button>
    </div></footer>`;
  // Atalhos do app (Ctrl+Shift+T…) não valem aqui; a digitação segue normal.
  root.addEventListener("keydown", (e) => e.stopPropagation());
  document.body.append(root);
  $("#ob-close", root).onclick = close;
  $("#ob-back", root).onclick = () => go(at - 1);
  $("#ob-skip", root).onclick = () => go(at + 1);
  $("#ob-next", root).onclick = () => {
    if (at < steps.length - 1) return go(at + 1);
    const g = created[0] ?? host.groups()[0];
    close();
    if (g) host.openTerminal(g.id);
  };
  // As verificações levam um instante (shell do usuário): rodam enquanto lê o boas-vindas.
  ready = Promise.all([refresh(), api.setupProjects().then((p) => (projects = p), () => {})]);
  void paint();
}
