// Atualização pelo git: cartão no canto quando o GitHub tem versão nova. Ver docs/UPDATE_SPEC.md.
import { api, type UpdateInfo, type UpdateProgress } from "./transport";
import { esc } from "./labels";
import { localized, t } from "./i18n";
import { playAurora } from "./aurora";

const DISMISS_KEY = "coliseu-update-dismissed";
const FIRST_CHECK = 20_000;
const EVERY = 6 * 60 * 60 * 1000;
const STAGES: Record<"git" | "release", [UpdateProgress["stage"], string][]> = localized(() => ({
  git: [
    ["pull", t("Baixando a versão nova")],
    ["deps", t("Instalando dependências")],
    ["build", t("Compilando (leva uns minutos)")],
  ],
  release: [
    ["download", t("Baixando a versão nova")],
    ["install", t("Instalando (o sistema pode pedir sua senha)")],
  ],
}));
const stages = () => STAGES[info?.mode === "release" ? "release" : "git"];

let card: HTMLElement | null = null;
let info: UpdateInfo | null = null;
let running = false;

const lsGet = (k: string) => {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
};
const lsSet = (k: string, v: string) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* sem armazenamento: o cartão só volta a aparecer */
  }
};

function show(html: string) {
  if (!card) {
    card = document.createElement("div");
    card.className = "update-card";
    card.setAttribute("role", "status");
    document.body.appendChild(card);
  }
  card.innerHTML = html;
  delete card.dataset.stage;
  return card;
}

function hide() {
  card?.remove();
  card = null;
}

function offer(i: UpdateInfo) {
  const list = i.changes.slice(0, 5).map((c) => `<li>${esc(c)}</li>`).join("");
  const more = i.changes.length > 5 ? `<li class="more">${t("e mais {n}", { n: i.changes.length - 5 })}</li>` : "";
  const c = show(`
    <div class="uc-head"><b>${t("Nova versão do Coliseu")}${i.mode === "release" && i.latest ? ` (${esc(i.latest)})` : ""}</b><button class="uc-x" data-act="later" aria-label="${t("Fechar")}">✕</button></div>
    ${list ? `<ul class="uc-changes">${list}${more}</ul>` : ""}
    ${i.blocked ? `<p class="uc-note">${esc(i.blocked)}</p>` : ""}
    <div class="uc-actions">
      <button class="btn" data-act="later">${t("Depois")}</button>
      ${i.blocked ? "" : `<button class="btn primary" data-act="run">${t("Atualizar")}</button>`}
    </div>`);
  c.onclick = (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "later") {
      if (i.latest) lsSet(DISMISS_KEY, i.latest);
      hide();
    }
    if (act === "run") void start();
  };
}

function progress(p: UpdateProgress) {
  if (p.stage === "ready") return ready();
  if (p.stage === "error") return failed(p.error ?? "");
  // Mesma etapa: só troca a última linha do log.
  const line = card?.querySelector(".uc-line");
  if (line && card?.dataset.stage === p.stage) {
    if (p.line) line.textContent = p.line;
    return;
  }
  const list = stages();
  const at = list.findIndex(([s]) => s === p.stage);
  const steps = list.map(([, label], n) => `<li class="${n < at ? "done" : n === at ? "now" : ""}">${n < at ? "✓" : n === at ? "•" : "○"} ${label}</li>`).join("");
  const c = show(`
    <div class="uc-head"><b>${t("Atualizando o Coliseu…")}</b></div>
    <ul class="uc-steps">${steps}</ul>
    <div class="uc-line mono"></div>
    <p class="uc-note">${t("Pode continuar usando os terminais.")}</p>`);
  c.onclick = null;
  c.dataset.stage = p.stage;
  if (p.line) c.querySelector(".uc-line")!.textContent = p.line;
}

function ready() {
  running = false;
  const c = show(`
    <div class="uc-head"><b>${t("Coliseu atualizado ✓")}</b></div>
    <p class="uc-note">${t("Reinicie para usar a versão nova. Os terminais continuam onde estão.")}</p>
    <div class="uc-actions">
      <button class="btn" data-act="later">${t("Depois")}</button>
      <button class="btn primary" data-act="restart">${t("Reiniciar agora")}</button>
    </div>`);
  c.onclick = (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "later") hide();
    if (act === "restart") {
      c.querySelector<HTMLButtonElement>("[data-act=restart]")!.disabled = true;
      void playAurora().then(() => api.updateRestart().catch((err) => failed(String(err))));
    }
  };
}

function failed(log: string) {
  running = false;
  const c = show(`
    <div class="uc-head"><b>${t("Não deu para atualizar")}</b><button class="uc-x" data-act="close" aria-label="${t("Fechar")}">✕</button></div>
    <pre class="uc-log mono">${esc(log.split("\n").slice(-12).join("\n"))}</pre>
    <p class="uc-note">${t("O Coliseu continua na versão atual.")}</p>
    <div class="uc-actions">
      <button class="btn" data-act="copy">${t("Copiar log")}</button>
      <button class="btn" data-act="close">${t("Fechar")}</button>
    </div>`);
  c.onclick = (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "close") hide();
    if (act === "copy") void api.clipboardWrite(log);
  };
}

async function start() {
  if (running) return;
  running = true;
  progress({ stage: stages()[0][0], line: null, error: null });
  try {
    await api.updateRun();
  } catch (e) {
    failed(String(e));
  }
}

/** Confere no GitHub. `manual`: veio do botão das configurações (ignora o "Depois" e responde sempre). */
export async function checkForUpdate(manual = false): Promise<UpdateInfo | null> {
  if (running) return info;
  try {
    info = await api.updateCheck(true);
  } catch {
    return null;
  }
  if (info.latest && (manual || lsGet(DISMISS_KEY) !== info.latest)) offer(info);
  return info;
}

/** Linha da versão para as configurações. */
export function versionLine(): string {
  if (!info) return "…";
  if (info.mode === "release") return t("Versão {version}.", { version: info.current });
  if (!info.supported) return info.current ? t("Commit {commit}. A atualização automática funciona no Coliseu instalado por pacote ou compilado a partir do código (git clone).", { commit: info.current }) : t("Versão de desenvolvimento. A atualização automática funciona no Coliseu instalado por pacote ou compilado a partir do código (git clone).");
  return t("Commit {commit}.", { commit: info.current });
}

export function initUpdates() {
  if (!api.native) return;
  api.onUpdateProgress(progress);
  void api.updateCheck(false).then((i) => (info ??= i)).catch(() => {});
  setTimeout(() => void checkForUpdate(), FIRST_CHECK);
  setInterval(() => void checkForUpdate(), EVERY);
}
