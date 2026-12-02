import { onLangChange, t } from "./i18n";
import { dockerMark, icon } from "./icons";
import { esc } from "./labels";
import { openLogs, setLogToast } from "./logviewer";
import { api, type Config, type DockerContainer, type DockerState } from "./transport";

type Verb = "start" | "stop" | "restart" | "pause" | "unpause" | "rm";

export interface DockerHost {
  cfg: () => Config;
  activeGroupId: () => string | undefined;
  toast: (msg: string) => void;
  confirm: (html: string) => Promise<boolean>;
  visible: () => boolean;
  onChange: () => void;
  openWindow: (groupId: string, cwd: string, cmd: string, name: string) => void;
}

let host: DockerHost | undefined;
let root: HTMLElement;
let data: DockerState | null = null;
let filter = "all";
let query = "";
let timer: ReturnType<typeof setTimeout> | undefined;
const busy = new Set<string>();

const read = (k: string) => {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
};
const store = (k: string, v: string | null) => {
  try {
    if (v === null) localStorage.removeItem(k);
    else localStorage.setItem(k, v);
  } catch {
    return;
  }
};

const shortPath = (p: string) => p.replace(/^\/(Users|home)\/[^/]+/, "~");
const isUp = (c: DockerContainer) => c.state === "running" || c.state === "restarting";
const isCollapsed = (key: string) => read(`coliseu.docker.closed.${key}`) === "1";
const groupOf = (id?: string | null) => (id ? host?.cfg().groups.find((g) => g.id === id) : undefined);

export const dockerAvailable = () => data?.installed ?? true;
export const dockerRunningCount = () => data?.containers.filter((c) => c.state === "running").length ?? 0;

export function initDocker(h: DockerHost) {
  host = h;
  setLogToast(h.toast);
  root = document.querySelector<HTMLElement>("#docker-view")!;
  root.innerHTML = `<div class="run-bar dk-bar"></div><div class="dk-list"></div>`;
  root.addEventListener("click", (e) => void onClick(e));
  onLangChange(() => {
    root.querySelector(".dk-bar")!.innerHTML = "";
    renderDocker();
  });
  root.addEventListener("input", (e) => {
    const el = e.target as HTMLInputElement;
    if (!el.matches(".dk-search")) return;
    query = el.value.trim().toLowerCase();
    renderList();
  });
  void poll();
}

export function dockerShown() {
  renderDocker();
  void poll();
}

async function poll() {
  clearTimeout(timer);
  if (api.dockerList && host) {
    const next = await api.dockerList().catch((e) => ({ installed: true, running: false, error: String(e), containers: [] }) as DockerState);
    data = next;
    host.onChange();
    if (host.visible()) renderDocker();
  }
  timer = setTimeout(() => void poll(), host?.visible() ? 2500 : 15000);
}

function visibleContainers() {
  const all = data?.containers ?? [];
  return all.filter((c) => {
    if (filter === "running" && !isUp(c)) return false;
    if (filter !== "all" && filter !== "running" && c.groupId !== filter) return false;
    if (!query) return true;
    return [c.name, c.image, c.project ?? "", c.service ?? ""].some((s) => s.toLowerCase().includes(query));
  });
}

function chips() {
  const all = data?.containers ?? [];
  const up = all.filter(isUp).length;
  const gids = [...new Set(all.map((c) => c.groupId).filter((g): g is string => !!g))];
  const groups = gids.map(groupOf).filter((g) => !!g);
  if (filter !== "all" && filter !== "running" && !gids.includes(filter)) filter = "all";
  const chip = (key: string, label: string, n: number, dot = "") =>
    `<button class="run-group ${filter === key ? "on" : ""}" data-filter="${esc(key)}">${dot}${label}<small>${n}</small></button>`;
  return [
    chip("all", t("Todos"), all.length),
    chip("running", t("Rodando"), up),
    ...groups.map((g) =>
      chip(g!.id, esc(g!.name), all.filter((c) => c.groupId === g!.id).length, `<span class="proj-dot" style="background:${esc(g!.color)}"></span>`),
    ),
  ].join("");
}

function renderBar() {
  const bar = root.querySelector<HTMLElement>(".dk-bar")!;
  if (!bar.querySelector(".dk-search")) {
    bar.innerHTML = `<div class="run-groups"></div><span class="spacer"></span>
      <label class="dk-search-wrap">${icon("search", 13)}<input class="dk-search" type="search" placeholder="${t("Filtrar containers")}" spellcheck="false" /></label>
      <button class="icon" data-act="refresh" title="${t("Atualizar")}">${icon("refresh", 14)}</button>`;
  }
  bar.querySelector<HTMLElement>(".run-groups")!.innerHTML = data?.running ? chips() : "";
  bar.querySelector<HTMLElement>(".dk-search-wrap")!.hidden = !data?.running;
}

function stateClass(c: DockerContainer) {
  if (c.state === "running") return "running";
  if (c.state === "paused") return "paused";
  if (c.state === "restarting") return "restarting";
  if (c.state === "exited" && !/Exited \(0\)/.test(c.status)) return "failed";
  return "off";
}

function actionButton(act: Verb | "shell", key: string, title: string, ic: Parameters<typeof icon>[0], extra = "") {
  const loading = busy.has(key);
  return `<button class="icon ${extra}" data-act="${act}" title="${title}" ${loading ? "disabled" : ""}>${icon(loading ? "loader" : ic, 13)}</button>`;
}

function row(c: DockerContainer) {
  const up = isUp(c);
  const k = `c:${c.id}`;
  const ports = c.ports
    .map((p) => `<a class="run-port" data-port="${p}" title="${t("Abrir http://localhost:{port}", { port: p })}">:${p} ${icon("external", 10)}</a>`)
    .join("");
  const main = up
    ? actionButton("stop", k, t("Parar"), "stop") + actionButton("restart", k, t("Reiniciar"), "restart")
    : c.state === "paused"
      ? actionButton("unpause", k, t("Retomar"), "play")
      : actionButton("start", k, t("Iniciar"), "play", "go");
  const extra =
    (c.state === "running" ? actionButton("pause", k, t("Pausar"), "pause") + actionButton("shell", k, t("Abrir terminal no container"), "terminal") : "") +
    `<button class="btn sm dk-logs-btn" data-act="logs" title="${t("Ver os logs")}">${icon("logs", 12)} Logs</button>` +
    (!up ? actionButton("rm", k, t("Remover container"), "trash", "danger") : "");
  return `<div class="dk-row" data-id="${esc(c.id)}" title="${t("Clique para ver os logs")}">
    <span class="run-dot ${stateClass(c)}" title="${esc(c.state)}"></span>
    <div class="dk-name"><b title="${esc(c.name)}">${esc(c.service ?? c.name)}</b><small title="${esc(c.image)}">${esc(c.image)}</small></div>
    <span class="dk-status">${esc(c.status)}</span>
    <div class="dk-ports">${ports}</div>
    <div class="dk-actions">${main}${extra}</div>
  </div>`;
}

function section(key: string, title: string, list: DockerContainer[]) {
  const up = list.filter(isUp).length;
  const first = list[0];
  const g = groupOf(first?.groupId);
  const closed = isCollapsed(key);
  const k = `p:${key}`;
  const bulk = first?.project
    ? `<div class="dk-actions">
        <button class="btn sm dk-logs-btn" data-act="logs" title="${t("Logs de todos os serviços")}">${icon("logs", 12)} Logs</button>
        ${up < list.length ? actionButton("start", k, t("Iniciar todos"), "play", "go") : ""}
        ${up ? actionButton("stop", k, t("Parar todos"), "stop") + actionButton("restart", k, t("Reiniciar todos"), "restart") : ""}
      </div>`
    : "";
  return `<section class="dk-section ${closed ? "closed" : ""}" data-section="${esc(key)}">
    <header class="dk-head">
      <button class="dk-toggle" data-act="toggle">${icon(closed ? "chevronRight" : "chevronDown", 14)}</button>
      ${first?.project ? dockerMark(14) : ""}
      <b>${esc(title)}</b>
      ${g ? `<span class="dk-proj"><span class="proj-dot" style="background:${esc(g.color)}"></span>${esc(g.name)}</span>` : ""}
      ${first?.workdir ? `<small title="${esc(first.workdir)}">${esc(shortPath(first.workdir))}</small>` : ""}
      <span class="spacer"></span>
      <span class="dk-count ${up ? "up" : ""}">${t("{up}/{total} rodando", { up, total: list.length })}</span>
      ${bulk}
    </header>
    ${closed ? "" : `<div class="dk-rows">${list.map(row).join("")}</div>`}
  </section>`;
}

function emptyState() {
  if (!data) return `<div class="run-empty">${icon("loader", 22)}<p>${t("Consultando o Docker…")}</p></div>`;
  if (!data.installed) {
    return `<div class="run-empty">${dockerMark(26)}<h3>${t("Docker não encontrado")}</h3>
      <p>${t("Instale o Docker Desktop (ou o docker CLI) e reabra o Coliseu para gerenciar os containers por aqui.")}</p></div>`;
  }
  if (!data.running) {
    const mac = navigator.userAgent.includes("Mac");
    return `<div class="run-empty">${dockerMark(26)}<h3>${t("O Docker não está rodando")}</h3>
      <p>${esc(data.error?.split("\n")[0] ?? t("Não deu para falar com o daemon do Docker."))}</p>
      <div class="run-empty-actions">${mac && api.dockerOpen ? `<button class="btn primary" data-act="open-desktop">${icon("play", 14)} ${t("Abrir o Docker Desktop")}</button>` : ""}
      <button class="btn" data-act="refresh">${icon("refresh", 14)} ${t("Tentar de novo")}</button></div></div>`;
  }
  if (!data.containers.length) {
    return `<div class="run-empty">${dockerMark(26)}<h3>${t("Nenhum container")}</h3>
      <p>${t("Suba algo com <code>docker compose up</code> numa Janela do projeto e ele aparece aqui.")}</p></div>`;
  }
  return `<div class="run-empty"><p>${t("Nenhum container neste filtro.")}</p></div>`;
}

function renderList() {
  const list = root.querySelector<HTMLElement>(".dk-list")!;
  const scroll = list.scrollTop;
  const items = visibleContainers();
  if (!items.length) {
    list.innerHTML = emptyState();
    return;
  }
  const byProject = new Map<string, DockerContainer[]>();
  for (const c of items) {
    const key = c.project ?? "";
    byProject.set(key, [...(byProject.get(key) ?? []), c]);
  }
  const active = host?.activeGroupId();
  const keys = [...byProject.keys()].sort((a, b) => {
    if (!a !== !b) return a ? -1 : 1;
    const ga = byProject.get(a)![0].groupId === active ? 0 : 1;
    const gb = byProject.get(b)![0].groupId === active ? 0 : 1;
    const ua = byProject.get(a)!.some(isUp) ? 0 : 1;
    const ub = byProject.get(b)!.some(isUp) ? 0 : 1;
    return ga - gb || ua - ub || a.localeCompare(b);
  });
  list.innerHTML = keys.map((k) => section(k || "_solo", k || t("Containers avulsos"), byProject.get(k)!.sort((x, y) => (x.service ?? x.name).localeCompare(y.service ?? y.name)))).join("");
  list.scrollTop = scroll;
}

export function renderDocker() {
  if (!root || !host) return;
  renderBar();
  renderList();
}

async function run(key: string, ids: string[], verb: Verb, label: string) {
  if (!api.dockerAct || busy.has(key)) return;
  busy.add(key);
  renderList();
  try {
    await api.dockerAct(ids, verb);
  } catch (e) {
    host?.toast(`${label}: ${String(e).split("\n")[0]}`);
  } finally {
    busy.delete(key);
    await poll();
  }
}

function containerLogs(c: DockerContainer) {
  const label = c.service ?? c.name;
  openLogs({
    key: `c:${c.id}`,
    title: label,
    subtitle: c.project ? `${c.project} · ${c.image}` : c.image,
    fetch: () => api.dockerLogs!(c.id, 1000),
    toWindow: () => openWindow(c, `docker logs -f --tail 200 ${c.name}`, `${label} · logs`),
  });
}

function projectLogs(project: string, first: DockerContainer) {
  openLogs({
    key: `p:${project}`,
    title: project,
    subtitle: t("todos os serviços"),
    fetch: () => api.dockerLogs!(project, 1000, true),
    toWindow: () => openWindow(first, `docker compose -p ${project} logs -f --tail 100`, `${project} · logs`),
  });
}

function openWindow(c: DockerContainer, cmd: string, label: string) {
  if (!host) return;
  const gid = c.groupId ?? host.activeGroupId() ?? host.cfg().groups[0]?.id;
  if (!gid) return host.toast(t("Crie um projeto primeiro para abrir a janela."));
  host.openWindow(gid, c.workdir ?? groupOf(gid)?.cwd ?? "~/", cmd, label);
}

async function onClick(e: MouseEvent) {
  const el = e.target as HTMLElement;
  const f = el.closest<HTMLElement>("[data-filter]")?.dataset.filter;
  if (f) {
    filter = f;
    return renderDocker();
  }
  const port = el.closest<HTMLElement>("[data-port]")?.dataset.port;
  if (port) return api.openUrl(`http://localhost:${port}`);
  let act = el.closest<HTMLElement>("[data-act]")?.dataset.act;
  if (!act && el.closest(".dk-row")) act = "logs";
  if (!act) return;
  if (act === "refresh") return void poll();
  if (act === "open-desktop") {
    await api.dockerOpen?.().catch((err) => host?.toast(String(err)));
    host?.toast(t("Abrindo o Docker Desktop…"));
    return;
  }
  const id = el.closest<HTMLElement>("[data-id]")?.dataset.id;
  const sec = el.closest<HTMLElement>("[data-section]");
  if (id) {
    const c = data?.containers.find((x) => x.id === id);
    if (!c) return;
    const label = c.service ?? c.name;
    if (act === "logs") return containerLogs(c);
    if (act === "shell") return openWindow(c, `docker exec -it ${c.name} sh -c 'command -v bash >/dev/null && exec bash || exec sh'`, `${label} · shell`);
    if (act === "rm") {
      const ok = await host!.confirm(t("Remover o container <b>{name}</b>? Os dados que não estão em volume se perdem.", { name: esc(c.name) }));
      if (!ok) return;
    }
    return void run(`c:${c.id}`, [c.id], act as Verb, label);
  }
  if (sec) {
    const key = sec.dataset.section!;
    if (act === "toggle") {
      store(`coliseu.docker.closed.${key}`, isCollapsed(key) ? null : "1");
      return renderList();
    }
    const all = (data?.containers ?? []).filter((c) => (c.project ?? "_solo") === key);
    if (act === "logs" && all[0]?.project) return projectLogs(all[0].project, all[0]);
    const ids = all.filter((c) => (act === "start" ? !isUp(c) : isUp(c))).map((c) => c.id);
    if (ids.length) return void run(`p:${key}`, ids, act as Verb, key);
  }
}
