import { icon } from "./icons";
import { t } from "./i18n";
import { esc } from "./labels";
import { api } from "./transport";

export interface LogSource {
  key: string;
  title: string;
  subtitle: string;
  fetch: () => Promise<string>;
  toWindow: () => void;
}

type Geometry = { x: number; y: number; w: number; h: number };

interface LogWin {
  src: LogSource;
  el: HTMLElement;
  pre: HTMLPreElement;
  text: string | null;
  filter: string;
  floating: boolean;
  timer: ReturnType<typeof setInterval>;
}

const wins = new Map<string, LogWin>();
let backdrop: HTMLElement | null = null;
let toast: (msg: string) => void = () => {};

const GEO_KEY = "coliseu.logs.float";

function savedGeometry(): Geometry {
  const fallback = { x: window.innerWidth - 580, y: window.innerHeight - 380, w: 540, h: 320 };
  try {
    const g = JSON.parse(localStorage.getItem(GEO_KEY) ?? "null") as Geometry | null;
    return g && g.w > 200 && g.h > 120 ? g : fallback;
  } catch {
    return fallback;
  }
}

function saveGeometry(el: HTMLElement) {
  const r = el.getBoundingClientRect();
  try {
    localStorage.setItem(GEO_KEY, JSON.stringify({ x: r.left, y: r.top, w: r.width, h: r.height }));
  } catch {
    return;
  }
}

function clamp(g: Geometry): Geometry {
  const w = Math.min(g.w, window.innerWidth - 16);
  const h = Math.min(g.h, window.innerHeight - 16);
  return { w, h, x: Math.max(8, Math.min(g.x, window.innerWidth - w - 8)), y: Math.max(8, Math.min(g.y, window.innerHeight - h - 8)) };
}

export function setLogToast(fn: (msg: string) => void) {
  toast = fn;
}

function head(w: LogWin) {
  const f = w.floating;
  return `<div class="lw-title"><b>${esc(w.src.title)}</b><small>${esc(w.src.subtitle)}</small></div>
    <span class="spacer"></span>
    <label class="lw-filter">${icon("search", 12)}<input type="search" placeholder="${t("Filtrar linhas")}" value="${esc(w.filter)}" spellcheck="false" /></label>
    <button class="icon" data-lw="copy" title="${t("Copiar logs")}">${icon("copy", 13)}</button>
    <button class="icon" data-lw="window" title="${t("Adicionar às Janelas (ao vivo, com docker logs -f)")}">${icon("terminal", 13)}</button>
    ${
      f
        ? `<button class="icon" data-lw="modal" title="${t("Expandir")}">${icon("maximize", 13)}</button>`
        : `<button class="icon" data-lw="float" title="${t("Deixar flutuando enquanto você usa o resto do app")}">${icon("float", 13)}</button>`
    }
    <button class="icon" data-lw="close" title="${t("Fechar (Esc)")}">${icon("x", 14)}</button>`;
}

function paint(w: LogWin) {
  const atBottom = w.pre.scrollHeight - w.pre.scrollTop - w.pre.clientHeight < 24;
  const q = w.filter.toLowerCase();
  const all = w.text ?? "";
  const text = q ? all.split("\n").filter((l) => l.toLowerCase().includes(q)).join("\n") : all;
  w.pre.textContent = text || (q ? t("Nenhuma linha com esse filtro.") : t("Sem logs."));
  if (atBottom) w.pre.scrollTop = w.pre.scrollHeight;
}

async function refresh(w: LogWin) {
  const text = await w.src.fetch().catch((e) => String(e));
  if (text === w.text) return;
  w.text = text;
  paint(w);
}

function onKey(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  const modal = [...wins.values()].find((w) => !w.floating);
  if (!modal) return;
  e.preventDefault();
  e.stopPropagation();
  close(modal.src.key);
}

function layout(w: LogWin) {
  w.el.className = `lw ${w.floating ? "floating" : "modal-mode"}`;
  w.el.querySelector<HTMLElement>(".lw-head")!.innerHTML = head(w);
  if (w.floating) {
    backdrop?.remove();
    backdrop = null;
    const others = [...wins.values()].filter((x) => x !== w && x.floating).length;
    const g = clamp(savedGeometry());
    Object.assign(w.el.style, { left: `${g.x - others * 24}px`, top: `${g.y - others * 24}px`, width: `${g.w}px`, height: `${g.h}px` });
    document.body.appendChild(w.el);
  } else {
    w.el.removeAttribute("style");
    backdrop ??= document.createElement("div");
    backdrop.className = "backdrop lw-backdrop";
    backdrop.onclick = (e) => e.target === backdrop && close(w.src.key);
    backdrop.appendChild(w.el);
    document.body.appendChild(backdrop);
  }
  requestAnimationFrame(() => (w.pre.scrollTop = w.pre.scrollHeight));
}

function drag(w: LogWin, e: MouseEvent) {
  if (!w.floating || (e.target as HTMLElement).closest("button, input, label")) return;
  e.preventDefault();
  const r = w.el.getBoundingClientRect();
  const dx = e.clientX - r.left;
  const dy = e.clientY - r.top;
  const move = (ev: MouseEvent) => {
    const g = clamp({ x: ev.clientX - dx, y: ev.clientY - dy, w: r.width, h: r.height });
    w.el.style.left = `${g.x}px`;
    w.el.style.top = `${g.y}px`;
  };
  const up = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    saveGeometry(w.el);
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}

function close(key: string) {
  const w = wins.get(key);
  if (!w) return;
  clearInterval(w.timer);
  if (!w.floating) {
    backdrop?.remove();
    backdrop = null;
  }
  w.el.remove();
  wins.delete(key);
  if (![...wins.values()].some((x) => !x.floating)) document.removeEventListener("keydown", onKey, true);
}

export function openLogs(src: LogSource) {
  const existing = wins.get(src.key);
  if (existing) {
    existing.el.classList.remove("flash");
    void existing.el.offsetWidth;
    existing.el.classList.add("flash");
    return;
  }
  const modal = [...wins.values()].find((w) => !w.floating);
  if (modal) close(modal.src.key);
  const el = document.createElement("div");
  el.innerHTML = `<header class="lw-head"></header><pre class="lw-log">${t("Carregando logs…")}</pre>`;
  const w: LogWin = { src, el, pre: el.querySelector("pre")!, text: null, filter: "", floating: false, timer: setInterval(() => void refresh(w), 2000) };
  wins.set(src.key, w);
  el.addEventListener("mousedown", (e) => {
    if ((e.target as HTMLElement).closest(".lw-head")) drag(w, e);
    document.querySelectorAll(".lw.floating").forEach((x) => x.classList.toggle("front", x === el));
  });
  new ResizeObserver(() => w.floating && el.isConnected && saveGeometry(el)).observe(el);
  el.addEventListener("input", (e) => {
    const input = e.target as HTMLInputElement;
    if (!input.closest(".lw-filter")) return;
    w.filter = input.value;
    paint(w);
  });
  el.addEventListener("click", (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-lw]")?.dataset.lw;
    if (act === "close") return close(src.key);
    if (act === "copy") {
      void api.clipboardWrite(w.pre.textContent ?? "");
      return toast(t("Logs copiados"));
    }
    if (act === "window") {
      close(src.key);
      return src.toWindow();
    }
    if (act === "float" || act === "modal") {
      if (act === "modal") {
        const other = [...wins.values()].find((x) => x !== w && !x.floating);
        if (other) close(other.src.key);
      }
      w.floating = act === "float";
      layout(w);
      if (!w.floating) document.addEventListener("keydown", onKey, true);
      else if (![...wins.values()].some((x) => !x.floating)) document.removeEventListener("keydown", onKey, true);
    }
  });
  layout(w);
  document.addEventListener("keydown", onKey, true);
  void refresh(w);
}
