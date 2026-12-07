// Voz (docs/AO_VIVO_SPEC.md, passo 1): o Coliseu fala as respostas do Claude.
// Recurso nativo, desligado por padrão; ao ligar baixa o motor e a voz (com
// confirmação). O 🔊 na barra de abas liga a leitura do terminal ativo; quando
// o Claude dele termina, a última resposta é lida em voz alta.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as abrirDialogo } from "@tauri-apps/plugin-dialog";
import { avisar, confirmar, escolher } from "./dialogos";
import { localized, t } from "./i18n";
import { avisoEspera, limparParaFala, LIMITE_PADRAO } from "./fala";
import { icon } from "./icons";
import { esc, WAITING_LABEL } from "./labels";
import { definir, type Host, type Recurso } from "./recursos";
import { saveSettings, settings } from "./settings";
import { api } from "./transport";
import { alternarVivo, ligarVivo, vivoTerminal } from "./vivo";

export const VOZ_PADRAO = "pt_BR-faber-medium";
/** Velocidade (length_scale do Piper: maior = mais lenta). */
export const RITMOS: [number, string][] = localized(() => [
  [0.9, t("Rápida")],
  [1.0, t("Normal")],
  [1.12, t("Calma")],
  [1.25, t("Lenta")],
]);
const SISTEMA = "sistema";
const FRASE_TESTE = "Boa tarde. Terminei de rodar os testes: dois falharam no cálculo do frete. Quer que eu corrija?";

interface VozInstalada {
  id: string;
  idioma: string;
  tamanho: number;
  ficha: boolean;
}
export interface EstadoVoz {
  motor: boolean;
  motorVelho: boolean;
  ouvido: boolean;
  vozes: VozInstalada[];
  audio: string | null;
  sistema: boolean;
  ocupado: number;
}
interface VozCatalogo {
  id: string;
  nome: string;
  idioma: string;
  idiomaNome: string;
  qualidade: string;
  tamanho: number;
}

const estado = () => invoke<EstadoVoz>("voz_estado");
export const estadoVoz = estado;
const mb = (b: number) => `${Math.max(1, Math.round(b / 1e6))} MB`;
const noLinux = () => /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent);
const noMac = () => /Mac OS X/.test(navigator.userAgent) && !/iPhone|iPad/.test(navigator.userAgent);

/** Terminais com a leitura ligada (até fechar o app). */
const lendo = new Set<string>();
let falando = false;
let falandoTerm: string | null = null;
let h: Host | null = null;
let pararDeOuvir: (() => void) | null = null;
let pararVivo: (() => void) | null = null;
let escutando = false;

const vozAtual = () => settings.voz.voz;
const escalaDe = (voz: string) => settings.voz.velocidade[voz] ?? (voz === VOZ_PADRAO ? 1.25 : 1.0);

/** Fala um texto já limpo (substitui o que estiver falando). */
export function falar(texto: string, term: string | null, voz = vozAtual()) {
  return invoke("voz_falar", { texto, voz, escala: escalaDe(voz), term }).catch((e) => h?.toast(`Voz: ${e}`, 6000));
}

function parar() {
  void invoke("voz_parar");
  // O backend não avisa o fim de uma fala interrompida: zera aqui.
  falando = false;
  falandoTerm = null;
  h?.render();
}

/** Para a fala, se for deste terminal. */
export function pararFala(tid: string) {
  if (falandoTerm === tid) parar();
}

async function falarResposta(tid: string, sessionId: string) {
  const texto = await invoke<string | null>("claude_ultima_resposta", { sessionId }).catch(() => null);
  if (!texto || !lendo.has(tid)) return;
  void falar(limparParaFala(texto, settings.voz.limite || LIMITE_PADRAO), tid);
}

function botao() {
  if (!api.native || !h) return "";
  const id = h.activePaneId();
  if (!id || !h.status()[id]?.claude) return "";
  const vivo = vivoTerminal();
  const bVivo = `<button class="icon vivo ${vivo ? "on rec" : ""}" data-act="vivo" title="${
    vivo ? t("Encerrar o modo ao vivo (Ctrl+Alt+Espaço)") : t("Modo ao vivo: falar com o Claude (Ctrl+Alt+Espaço)")
  }">${icon("audioLines", 15)}</button>`;
  const aqui = falando && falandoTerm === id;
  const on = lendo.has(id);
  const titulo = aqui ? t("Parar a leitura") : on ? t("Parar de ler as respostas deste terminal") : t("Ler as respostas deste terminal em voz alta");
  return `${bVivo}<button class="icon voz ${on ? "on" : ""} ${aqui ? "rec" : ""}" data-act="voz-ler" title="${titulo}">${icon(on ? "volume" : "volumeOff", 15)}</button>`;
}

function alternar() {
  const id = h?.activePaneId();
  if (!id || !h) return;
  if (falando && falandoTerm === id) {
    parar();
    return;
  }
  if (lendo.delete(id)) {
    if (falandoTerm === id) parar();
  } else {
    lendo.add(id);
    h.toast(t("As respostas deste terminal serão lidas em voz alta."), 3000);
  }
  h.render();
}

/** Transições do status: terminou → lê; parou esperando → avisa; voltou a trabalhar → para. */
function aoStatus(antes: Record<string, import("./transport").TermStatus>, depois: Record<string, import("./transport").TermStatus>) {
  for (const tid of [...lendo]) {
    if (tid === vivoTerminal()) continue; // o modo ao vivo já fala as respostas dele
    const d = depois[tid];
    if (!d) {
      lendo.delete(tid); // terminal fechado
      continue;
    }
    const a = antes[tid]?.claude, b = d.claude;
    if (!a || !b) continue;
    if (b.status === "busy" && a.status !== "busy" && falandoTerm === tid) parar();
    const parou = b.status === "idle" || b.status === "shell";
    if (a.status === "busy" && parou && !b.subagents.some((s) => !s.finished)) void falarResposta(tid, b.sessionId);
    if (b.status === "waiting" && a.status !== "waiting") {
      const motivo = b.waitingFor ? (WAITING_LABEL[b.waitingFor] ?? b.waitingFor) : null;
      void falar(avisoEspera(motivo), tid);
    }
  }
}

// ---------- Ligar: baixar o que falta ----------

/** Barrinha de progresso do download (canto da tela). */
function progresso() {
  const el = document.createElement("div");
  el.className = "toast voz-prog";
  document.body.appendChild(el);
  return {
    texto: (t: string) => (el.textContent = t),
    fechar: () => el.remove(),
  };
}

export async function baixarComProgresso(rotulo: string, passos: { item: string; nome: string; fazer: () => Promise<unknown> }[]) {
  const p = progresso();
  const nomes = new Map(passos.map((x) => [x.item, x.nome]));
  const un = await listen<{ item: string; feito: number; total: number }>("voz-progresso", (e) => {
    const { item, feito, total } = e.payload;
    const pct = total ? ` ${Math.floor((feito / total) * 100)}%` : ` ${mb(feito)}`;
    p.texto(`${rotulo}: ${nomes.get(item) ?? item}${pct}`);
  });
  try {
    for (const x of passos) {
      p.texto(`${rotulo}: ${x.nome}…`);
      await x.fazer();
    }
  } finally {
    un();
    p.fechar();
  }
}

async function antesDeLigar(): Promise<boolean> {
  let e: EstadoVoz;
  try {
    e = await estado();
  } catch (err) {
    await avisar(t("Não deu para ver a voz: {error}", { error: String(err) }));
    return false;
  }
  const voz = vozAtual();
  const faltaMotor = !e.motor && voz !== SISTEMA;
  const faltaVoz = voz !== SISTEMA && !e.vozes.some((v) => v.id === voz);
  if (!faltaMotor && !faltaVoz) return true;
  const itens = [faltaMotor ? (e.motorVelho ? t("a versão nova do motor de voz (~25 MB)") : t("o motor de voz (~25 MB)")) : "", faltaVoz ? t("a voz <b>{name}</b> (~63 MB)", { name: esc(voz) }) : ""].filter(Boolean);
  const ok = await confirmar(
    t("<b>Baixar a voz?</b><br>Para falar as respostas, o Coliseu precisa baixar {itens}.", { itens: itens.join(t(" e ")) }) +
      " " +
      t("Fica em <code>~/.local/share/coliseu/voz</code> e roda só nesta máquina: nada do que é falado sai daqui."),
    t("Baixar"),
  );
  if (!ok) return false;
  try {
    await baixarComProgresso(t("Baixando"), [
      ...(faltaMotor ? [{ item: "motor", nome: t("motor de voz"), fazer: () => invoke("voz_instalar_motor") }] : []),
      ...(faltaVoz ? [{ item: voz, nome: voz, fazer: () => invoke("voz_instalar", { id: voz }) }] : []),
    ]);
  } catch (err) {
    await avisar(t("Não deu para baixar a voz: {error}", { error: String(err) }));
    return false;
  }
  h?.toast(t("Voz pronta. Use o 🔊 na barra de abas para ouvir as respostas de um terminal."), 6000);
  return true;
}

export const recursoVoz: Recurso = {
  id: "voz",
  get nome() {
    return t("Voz");
  },
  get descricao() {
    return t("Lê em voz alta as respostas do Claude (🔊) e o modo ao vivo: você fala, ele responde em voz (Ctrl+Alt+Espaço). Roda na sua máquina, sem custo.");
  },
  icone: "volume",
  padrao: false,
  disponivel: () => !!api.native && (noLinux() || noMac()),
  botao: { ordem: 35, html: botao },
  acao(act) {
    if (act === "vivo") {
      void alternarVivo();
      return true;
    }
    if (act !== "voz-ler") return false;
    alternar();
    return true;
  },
  antesDeLigar,
  ligar(host) {
    h = host;
    pararDeOuvir = host.aoStatus(aoStatus);
    pararVivo = ligarVivo(host);
    if (escutando) return;
    escutando = true;
    void listen<{ falando: boolean; term: string | null; erro: string | null }>("voz", (e) => {
      falando = e.payload.falando;
      falandoTerm = falando ? e.payload.term : null;
      if (e.payload.erro) h?.toast(`Voz: ${e.payload.erro}`, 6000);
      h?.render();
    });
  },
  desligar() {
    parar();
    pararDeOuvir?.();
    pararDeOuvir = null;
    pararVivo?.();
    pararVivo = null;
    lendo.clear();
    return true;
  },
};

// ---------- Aba "Voz" nas Configurações ----------

const ritmoSelect = (voz: string) => {
  const atual = escalaDe(voz);
  const opcoes = RITMOS.some(([v]) => Math.abs(v - atual) < 1e-6) ? RITMOS : [...RITMOS, [atual, `${atual}`] as [number, string]];
  return `<select data-voz-ritmo="${esc(voz)}" title="${t("Velocidade")}">${opcoes
    .map(([v, n]) => `<option value="${v}" ${Math.abs(v - atual) < 1e-6 ? "selected" : ""}>${n}</option>`)
    .join("")}</select>`;
};

function linhaVoz(id: string, titulo: string, detalhe: string, extras: string) {
  const on = vozAtual() === id;
  return `<div class="row voz-linha ${on ? "on" : ""}">
    <label class="voz-nome"><input type="radio" name="voz-ativa" data-voz-ativa="${esc(id)}" ${on ? "checked" : ""} />
      <span class="tl"><b>${esc(titulo)}</b><small>${esc(detalhe)}</small></span></label>
    <span class="voz-acoes">${ritmoSelect(id)}
      <button class="btn sm" data-voz-ouvir="${esc(id)}" title="${t("Ouvir uma frase")}">${icon("play", 13)} ${t("Ouvir")}</button>${extras}</span>
  </div>`;
}

function htmlVoz(e: EstadoVoz, catalogo: VozCatalogo[] | null, idioma: string) {
  const audio = { pulse: "PulseAudio", pipewire: "PipeWire", alsa: "ALSA", mac: "macOS" }[e.audio ?? ""] ?? null;
  const instaladas = e.vozes
    .map((v) =>
      linhaVoz(
        v.id,
        v.id,
        `${v.idioma || t("idioma ?")} · ${mb(v.tamanho)}`,
        `${v.ficha ? `<button class="btn sm" data-voz-ficha="${esc(v.id)}" title="${t("Licença e origem (MODEL_CARD)")}">${t("Ficha")}</button>` : ""}
         <button class="icon-btn" data-voz-remover="${esc(v.id)}" title="${t("Remover esta voz")}" ${vozAtual() === v.id ? "disabled" : ""}>${icon("trash", 14)}</button>`,
      ),
    )
    .join("");
  const sistemaDetalhe = noMac() ? t("Luciana, do macOS · sem download") : t("speech-dispatcher (spd-say) · robótica, sem download");
  const sistema = e.sistema ? linhaVoz(SISTEMA, t("Voz do sistema"), sistemaDetalhe, "") : "";
  const tem = new Set(e.vozes.map((v) => v.id));
  const idiomas = catalogo ? [...new Map(catalogo.map((v) => [v.idioma, v.idiomaNome])).entries()].sort((a, b) => a[1].localeCompare(b[1])) : [];
  const doIdioma = catalogo?.filter((v) => v.idioma === idioma) ?? [];
  return `
    <h3>${t("Voz")}</h3>
    <p class="hint" style="margin:0 0 8px">${t("O Coliseu lê as respostas do Claude com uma voz que roda nesta máquina. No terminal, ligue o 🔊 na barra de abas.")}</p>
    ${audio ? `<p class="hint">${t("Saída de som: <b>{audio}</b>.", { audio })}</p>` : `<p class="hint t-bad">${t("Nenhuma saída de som respondeu (PulseAudio, PipeWire ou ALSA).")}</p>`}
    ${
      e.motor
        ? ""
        : `<p class="hint t-bad">${e.motorVelho ? t("O motor de voz precisa ser atualizado.") : t("O motor de voz não está instalado.")}
           <button class="btn sm" data-voz-motor>${t("Baixar o motor (~25 MB)")}</button></p>`
    }
    <div class="field"><div class="label">${t("Vozes instaladas")}</div>
      <div class="group-box voz-lista">${instaladas || `<p class="hint">${t("Nenhuma voz baixada.")}</p>`}${sistema}</div></div>
    <div class="field"><div class="label">${t("Mais vozes")}</div>
      ${
        catalogo
          ? `<label style="width:260px"><span class="label">${t("Idioma")}</span><select data-voz-idioma>${idiomas
              .map(([c, n]) => `<option value="${esc(c)}" ${c === idioma ? "selected" : ""}>${esc(n)}</option>`)
              .join("")}</select></label>
             <div class="group-box voz-lista">${doIdioma
               .map(
                 (v) => `<div class="row voz-linha"><span class="tl"><b>${esc(v.id)}</b><small>${t("qualidade {q}", { q: esc(v.qualidade) })} · ${mb(v.tamanho)}</small></span>
                   <span class="voz-acoes">${tem.has(v.id) ? `<small>${t("instalada")}</small>` : `<button class="btn sm" data-voz-baixar="${esc(v.id)}">${t("Baixar")}</button>`}</span></div>`,
               )
               .join("")}</div>
             <p class="hint">${t("Do repositório oficial do Piper. Cada voz tem a sua licença: veja a <b>Ficha</b> depois de baixar.")}</p>`
          : `<button class="btn" data-voz-catalogo>${t("Ver o catálogo de vozes")}</button>`
      }
      <button class="btn" data-voz-arquivo style="margin-top:8px">${t("Adicionar de arquivo (.onnx)…")}</button>
      <p class="hint">${t("Vozes da comunidade ou treinadas por você: escolha o <code>.onnx</code> (o <code>.onnx.json</code> precisa estar ao lado).")}</p></div>
    <div class="field"><div class="label">Modo ao vivo</div>
      <p class="hint" style="margin:0">Você fala, o Coliseu escreve e envia ao Claude, e lê a resposta. Ligue pelo botão ao lado do 🔊 ou com <b>Ctrl+Alt+Espaço</b> de qualquer programa.
      Reconhecimento de fala: ${e.ouvido ? "<b>baixado</b> (Parakeet, ~416 MB)." : "baixa na primeira vez (Parakeet, ~416 MB)."}</p>
      <label class="row toggle" style="margin-top:8px">
        <span class="tl"><b>Ligar a visão ao começar</b><small>A cada fala, o Claude recebe um print da última área escolhida (o 👁 da janela ao vivo liga, desliga e troca a área).</small></span>
        <input type="checkbox" data-voz-visao ${settings.voz.visaoAoIniciar ? "checked" : ""} />
        <span class="sw"></span>
      </label></div>
    <div class="field"><label style="width:260px"><span class="label">${t("Ler no máximo")}</span>
      <select data-voz-limite>${[
        [300, t("{n} caracteres", { n: "300" })],
        [600, t("{n} caracteres", { n: "600" })],
        [1200, t("{n} caracteres", { n: t("1.200") })],
        [100000, t("A resposta inteira")],
      ]
        .map(([v, n]) => `<option value="${v}" ${settings.voz.limite === v ? "selected" : ""}>${n}</option>`)
        .join("")}</select></label>
      <p class="hint">${t("Código vira \"tem código no terminal\"; links e caminhos longos são encurtados.")}</p></div>
    <div class="field"><div class="label">${t("Arquivos baixados")}</div>
      <p class="hint" style="margin:0 0 8px">${t("{size} em <code>~/.local/share/coliseu/voz</code>.", { size: mb(e.ocupado) })}</p>
      <button class="btn voz-perigo" data-voz-remover-tudo style="align-self:flex-start">${t("Remover arquivos baixados")}</button></div>`;
}

/** Desenha a aba e trata os cliques (chamado ao abrir a aba "Voz"). */
export async function paginaVoz(box: HTMLElement, aoMudar: () => void) {
  let catalogo: VozCatalogo[] | null = null;
  let idioma = "pt_BR";
  const desenhar = async () => {
    try {
      box.innerHTML = htmlVoz(await estado(), catalogo, idioma);
    } catch (e) {
      box.innerHTML = `<p class="hint t-bad">${t("Não deu para ler a voz: {error}", { error: esc(String(e)) })}</p>`;
    }
  };
  box.innerHTML = `<div class="hint">${t("carregando…")}</div>`;
  await desenhar();
  const ocupado = (b: HTMLButtonElement | null, t: string) => {
    if (!b) return;
    b.disabled = true;
    b.textContent = t;
  };
  box.addEventListener("change", (ev) => {
    const el = ev.target as HTMLInputElement & HTMLSelectElement;
    if (el.dataset.vozAtiva) {
      settings.voz.voz = el.dataset.vozAtiva;
      saveSettings();
      void desenhar();
    } else if (el.dataset.vozRitmo) {
      settings.voz.velocidade[el.dataset.vozRitmo] = Number(el.value);
      saveSettings();
    } else if (el.dataset.vozLimite !== undefined) {
      settings.voz.limite = Number(el.value) || LIMITE_PADRAO;
      saveSettings();
    } else if (el.dataset.vozVisao !== undefined) {
      settings.voz.visaoAoIniciar = el.checked;
      saveSettings();
    } else if (el.dataset.vozIdioma !== undefined) {
      idioma = el.value;
      void desenhar();
    }
  });
  box.addEventListener("click", async (ev) => {
    const alvo = ev.target as HTMLElement;
    const b = <T extends string>(k: T) => alvo.closest<HTMLButtonElement>(`[data-voz-${k}]`);
    const ouvir = b("ouvir");
    if (ouvir) {
      void falar(FRASE_TESTE, null, ouvir.dataset.vozOuvir!);
      return;
    }
    const ficha = b("ficha");
    if (ficha) {
      const txt = await invoke<string>("voz_ficha", { id: ficha.dataset.vozFicha }).catch((e) => String(e));
      await escolher(`<pre class="voz-ficha">${esc(txt)}</pre>`, ["OK"]);
      return;
    }
    const rem = b("remover");
    if (rem) {
      const id = rem.dataset.vozRemover!;
      if (!(await confirmar(t("Remover a voz <b>{name}</b>?", { name: esc(id) }), t("Remover")))) return;
      await invoke("voz_remover", { id }).catch((e) => avisar(String(e)));
      await desenhar();
      return;
    }
    if (b("catalogo")) {
      ocupado(b("catalogo"), t("Carregando…"));
      try {
        catalogo = await invoke<VozCatalogo[]>("voz_catalogo");
      } catch (e) {
        await avisar(String(e));
      }
      await desenhar();
      return;
    }
    const baixar = b("baixar");
    if (baixar) {
      const id = baixar.dataset.vozBaixar!;
      ocupado(baixar, t("Baixando…"));
      await baixarComProgresso(t("Baixando"), [{ item: id, nome: id, fazer: () => invoke("voz_instalar", { id }) }]).catch((e) => avisar(t("Não deu para baixar: {error}", { error: String(e) })));
      await desenhar();
      return;
    }
    if (b("arquivo")) {
      const r = await abrirDialogo({ multiple: false, title: t("Escolha a voz (.onnx)"), filters: [{ name: t("Voz do Piper"), extensions: ["onnx"] }] });
      if (typeof r !== "string") return;
      try {
        const id = await invoke<string>("voz_adicionar", { caminho: r });
        h?.toast(t("Voz {name} adicionada.", { name: id }), 3000);
      } catch (e) {
        await avisar(t("Não deu para adicionar: {error}", { error: String(e) }));
      }
      await desenhar();
      return;
    }
    if (b("motor")) {
      ocupado(b("motor"), t("Baixando…"));
      await baixarComProgresso(t("Baixando"), [{ item: "motor", nome: t("motor de voz"), fazer: () => invoke("voz_instalar_motor") }]).catch((e) => avisar(t("Não deu para baixar: {error}", { error: String(e) })));
      await desenhar();
      return;
    }
    if (b("remover-tudo")) {
      if (!(await confirmar(t("Remover o motor e todas as vozes baixadas? A voz fica desligada; ao ligar de novo, baixa outra vez."), t("Remover")))) return;
      await invoke("voz_remover_tudo").catch((e) => avisar(String(e)));
      await definir("voz", false);
      aoMudar();
    }
  });
}
