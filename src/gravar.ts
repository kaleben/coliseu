// Painel de "Gravar etapas": tela congelada e escurecida, escolha entre Seleção,
// Tela e Janela, e o botão de começar. Uma janela desta por monitor; o painel de
// botões só aparece na do monitor do mouse. Ver docs/GRAVACAO_SPEC.md.
import "./gravar.css";
import "@fontsource-variable/inter";
import { invoke } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { AppWindow, Eye, Monitor, SquareDashed, X, createElement } from "lucide";
import { t } from "./i18n";

type Ret = { x: number; y: number; w: number; h: number };
type Modo = "selecao" | "tela" | "janela";
type Estado = { modo: Modo; ret: Ret | null };
/** `escolher`: só escolhe a área da visão do modo ao vivo (não grava). */
type Painel = { monitor: Ret; monitores: Ret[]; painel: boolean; escolher: boolean };

const MODO_KEY = "coliseu-gravar-modo";
const MINIMO = 16;
const idx = Number(new URLSearchParams(location.search).get("m") ?? "0");
const svg = (i: Parameters<typeof createElement>[0], s = 30) => {
  const el = createElement(i);
  el.setAttribute("width", String(s));
  el.setAttribute("height", String(s));
  return el.outerHTML;
};

let info: Painel;
/** No Mac ainda não há o modo Janela (acompanhar a janela em foco): só Seleção e Tela. */
const MAC = /Mac OS X/.test(navigator.userAgent);
let est: Estado = { modo: lerModo(), ret: null };
let arrasto: { x: number; y: number } | null = null;
let iniciando = false;

function lerModo(): Modo {
  try {
    const m = localStorage.getItem(MODO_KEY);
    if (m === "selecao" || m === "tela" || (m === "janela" && !MAC)) return m;
  } catch {
    /* sem armazenamento: começa em Seleção */
  }
  return "selecao";
}

function salvarModo(m: Modo) {
  try {
    localStorage.setItem(MODO_KEY, m);
  } catch {
    /* sem armazenamento */
  }
}

const $ = <T extends HTMLElement = HTMLElement>(s: string) => document.querySelector<T>(s)!;
/** Pixels da tela por pixel CSS desta janela. */
const escala = () => info.monitor.w / innerWidth;
/** Ponto do mouse na área de todos os monitores. */
const ponto = (e: MouseEvent) => ({ x: Math.round(info.monitor.x + e.clientX * escala()), y: Math.round(info.monitor.y + e.clientY * escala()) });

function normaliza(a: { x: number; y: number }, b: { x: number; y: number }): Ret {
  return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), w: Math.abs(a.x - b.x), h: Math.abs(a.y - b.y) };
}

/** Parte do retângulo que cai neste monitor (em pixels CSS), ou null. */
function aqui(r: Ret) {
  const m = info.monitor;
  const x0 = Math.max(r.x, m.x), y0 = Math.max(r.y, m.y);
  const x1 = Math.min(r.x + r.w, m.x + m.w), y1 = Math.min(r.y + r.h, m.y + m.h);
  if (x1 <= x0 || y1 <= y0) return null;
  const s = escala();
  return { left: (x0 - m.x) / s, top: (y0 - m.y) / s, width: (x1 - x0) / s, height: (y1 - y0) / s };
}

const mesmo = (a: Ret | null, b: Ret) => !!a && a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;

function painelHtml() {
  const modo = (m: Modo, icone: string, nome: string) =>
    `<button class="modo" data-modo="${m}" type="button">${icone}<span>${nome}</span></button>`;
  const botao = info.escolher
    ? `<button class="usar" data-a="iniciar" type="button" title="Enter">${svg(Eye, 18)}<span>${t("Ver esta área")}</span></button>`
    : `<button class="rec" data-a="iniciar" type="button" title="${t("Começar a gravar (Enter)")}"><i></i></button>`;
  return `<div class="painel" role="dialog" aria-label="${info.escolher ? t("O que o Claude vai ver") : t("Gravar etapas")}">
    <button class="fechar" data-a="cancelar" type="button" title="${t("Cancelar (Esc)")}">${svg(X, 18)}</button>
    <div class="modos">
      ${modo("selecao", svg(SquareDashed), t("Seleção"))}
      ${modo("tela", svg(Monitor), t("Tela"))}
      ${MAC ? "" : modo("janela", svg(AppWindow), t("Janela"))}
    </div>
    <div class="rodape">
      <p class="dica"></p>
      ${botao}
    </div>
  </div>`;
}

function dica() {
  if (info.escolher) {
    if (est.modo === "janela") return t("O Claude vê a janela em foco quando você termina de falar.");
    if (est.modo === "tela") return est.ret ? t("Tela escolhida. Clique em outra para trocar.") : t("Clique na tela que o Claude vai ver.");
    return est.ret ? t("Área de {w} × {h}. Arraste de novo para mudar.", { w: est.ret.w, h: est.ret.h }) : t("Arraste para escolher o que o Claude vai ver.");
  }
  if (est.modo === "janela") return t("Grava a janela em foco e acompanha quando você trocar de janela.");
  if (est.modo === "tela") return est.ret ? t("Tela escolhida. Clique em outra para trocar.") : t("Clique na tela que quer gravar.");
  return est.ret ? t("Área de {w} × {h}. Arraste de novo para mudar.", { w: est.ret.w, h: est.ret.h }) : t("Arraste para escolher a área, em qualquer tela.");
}

const pronto = () => est.modo === "janela" || !!est.ret;

function desenhaSel(r: Ret | null) {
  const sel = $(".sel");
  const p = r && aqui(r);
  sel.hidden = !p;
  $(".veu").hidden = !!p;
  if (!p || !r) return;
  Object.assign(sel.style, { left: `${p.left}px`, top: `${p.top}px`, width: `${p.width}px`, height: `${p.height}px` });
  $(".tam").textContent = `${r.w} × ${r.h}`;
}

function render() {
  // Classe, não data-modo: o clique procura [data-modo] nos botões e não pode achar o body.
  document.body.className = `modo-${est.modo}`;
  const alvo = est.modo === "tela" && mesmo(est.ret, info.monitor);
  $(".tela-alvo").hidden = !alvo;
  if (est.modo === "selecao") desenhaSel(est.ret);
  else {
    $(".sel").hidden = true;
    $(".veu").hidden = alvo;
  }
  if (!info.painel) return;
  document.querySelectorAll<HTMLElement>(".modo").forEach((b) => b.classList.toggle("on", b.dataset.modo === est.modo));
  $(".dica").textContent = dica();
  $<HTMLButtonElement>("[data-a=iniciar]").disabled = !pronto() || iniciando;
}

function muda(novo: Estado) {
  est = novo;
  render();
  void emit("gravacao-painel", est);
}

async function iniciar() {
  if (!pronto() || iniciando) return;
  iniciando = true;
  render();
  const area = est.modo === "janela" || !est.ret ? { modo: "janela" } : { modo: "retangulo", ...est.ret, tela: est.modo === "tela" };
  if (info.escolher) {
    // A janela principal (vivo.ts) recebe a área; o painel fecha.
    await emit("vivo-area", area);
    cancelar();
    return;
  }
  try {
    await invoke("gravacao_iniciar", { area });
  } catch (e) {
    iniciando = false;
    render();
    $(".dica").textContent = String(e);
  }
}

const cancelar = () => void invoke("gravacao_cancelar");

function bind() {
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") cancelar();
    if (e.key === "Enter") void iniciar();
  });
  const painel = document.querySelector<HTMLElement>(".painel");
  painel?.addEventListener("mousedown", (e) => e.stopPropagation());
  painel?.addEventListener("click", (e) => {
    const t = e.target as HTMLElement;
    const m = t.closest<HTMLElement>(".modo[data-modo]")?.dataset.modo as Modo | undefined;
    if (m) {
      salvarModo(m);
      muda({ modo: m, ret: null });
    }
    const a = t.closest<HTMLElement>("[data-a]")?.dataset.a;
    if (a === "cancelar") cancelar();
    if (a === "iniciar") void iniciar();
  });
  document.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (est.modo === "selecao") arrasto = ponto(e);
    if (est.modo === "tela") muda({ ...est, ret: { ...info.monitor } });
  });
  document.addEventListener("mousemove", (e) => {
    if (arrasto) desenhaSel(normaliza(arrasto, ponto(e)));
  });
  document.addEventListener("mouseup", (e) => {
    if (!arrasto) return;
    const r = normaliza(arrasto, ponto(e));
    arrasto = null;
    // Clique sem arrastar: mantém a seleção anterior.
    if (r.w >= MINIMO && r.h >= MINIMO) muda({ ...est, ret: r });
    else render();
  });
}

async function boot() {
  info = await invoke<Painel>("gravacao_painel", { monitor: idx });
  const png = await invoke<ArrayBuffer>("gravacao_fundo", { monitor: idx });
  const url = URL.createObjectURL(new Blob([png], { type: "image/png" }));
  document.body.innerHTML = `<img class="fundo" src="${url}" alt="" draggable="false">
    <div class="veu"></div>
    <div class="sel" hidden><span class="tam"></span></div>
    <div class="tela-alvo" hidden></div>
    ${info.painel ? painelHtml() : ""}`;
  // A janela nasce escondida: só aparece com o print congelado já desenhado (sem piscar cinza).
  await $<HTMLImageElement>(".fundo").decode().catch(() => {});
  bind();
  render();
  await invoke("gravacao_mostrar", { monitor: idx });
  await listen<Estado>("gravacao-painel", (e) => {
    est = e.payload;
    render();
  });
  // O painel abre com o modo lembrado: as outras janelas seguem.
  if (info.painel) void emit("gravacao-painel", est);
  window.focus();
}

void boot().catch(() => cancelar());
