//! Modo ao vivo (docs/AO_VIVO_SPEC.md, passo 2): ouve o microfone, percebe o fim
//! da fala e transcreve com o Parakeet (o `parakeet-cli` do motor de voz, chamado
//! por fora, uma vez por fala, com o áudio pela entrada padrão: nada vai para o
//! disco). Quem decide quando ouvir (meio-duplex) e o que fazer com o texto é a
//! interface (`src/vivo.ts`); aqui só o áudio.
//!
//! Eventos:
//!   "vivo-nivel"  número 0..1 (nível do microfone, ~10 por segundo, só ouvindo)
//!   "vivo"        { fase: "entendendo" | "erro", erro? }
//!   "vivo-frase"  { texto }  (vazio: não era fala)

use crate::voz;
use serde::Serialize;
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tauri::{AppHandle, Emitter};

/// Parakeet TDT 0.6B v3, conversão oficial do ggml-org (MIT).
const MODELO_URL: &str = "https://huggingface.co/ggml-org/parakeet-GGUF/resolve/main/ggml-parakeet-tdt-0.6b-v3-q4_k.bin";
const MODELO_SHA256: &str = "8b205b8b39c6535e153de6fb11c51db46125d45c4f16ba496fe41a0fe71b885e";
const MODELO_TAMANHO: u64 = 415_611_879;

pub const TAXA: u32 = 16_000;
/// 30 ms por quadro.
const QUADRO: usize = 480;

pub fn modelo() -> PathBuf {
    voz::base().join("ouvir").join("ggml-parakeet-tdt-0.6b-v3-q4_k.bin")
}

pub fn modelo_instalado() -> bool {
    fs::metadata(modelo()).is_ok_and(|m| m.len() == MODELO_TAMANHO)
}

fn exe() -> PathBuf {
    voz::motor_dir().join("bin/parakeet-cli")
}

pub async fn instalar_modelo(app: &AppHandle) -> Result<(), String> {
    let d = modelo().parent().unwrap().to_path_buf();
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let tmp = d.join("modelo.baixando");
    let r = async {
        voz::baixar(app, "ouvido", MODELO_URL, &tmp).await?;
        if !voz::sha256(&tmp)?.eq_ignore_ascii_case(MODELO_SHA256) {
            return Err("o modelo de reconhecimento veio diferente do esperado (SHA-256)".into());
        }
        fs::rename(&tmp, modelo()).map_err(|e| e.to_string())
    }
    .await;
    let _ = fs::remove_file(&tmp);
    r
}

// ---------- Detector de fala ----------

/// Percebe o começo e o fim de uma fala pela energia de cada quadro de 30 ms,
/// com o limiar acompanhando o ruído de fundo.
pub struct Detector {
    piso: f32,
    falando: bool,
    acima: u32,
    silencio: u32,
    fala: Vec<i16>,
    antes: std::collections::VecDeque<Vec<i16>>,
}

/// Quadros seguidos acima do limiar para começar (90 ms).
const PARA_COMECAR: u32 = 3;
/// Silêncio que encerra a frase (~1 s).
const PARA_TERMINAR: u32 = 33;
/// O que entra antes do começo detectado (300 ms), para não cortar a primeira sílaba.
const ANTES: usize = 10;
/// Fala mínima (0,4 s) e máxima (30 s).
const MINIMO: usize = TAXA as usize * 4 / 10;
const MAXIMO: usize = TAXA as usize * 30;

impl Default for Detector {
    fn default() -> Self {
        Detector { piso: 0.01, falando: false, acima: 0, silencio: 0, fala: vec![], antes: Default::default() }
    }
}

pub fn rms(q: &[i16]) -> f32 {
    if q.is_empty() {
        return 0.0;
    }
    (q.iter().map(|&x| (x as f32 / 32768.0).powi(2)).sum::<f32>() / q.len() as f32).sqrt()
}

impl Detector {
    fn limiar(&self) -> f32 {
        (self.piso * 3.0).max(0.012)
    }

    /// Um quadro; devolve a fala inteira quando ela termina.
    pub fn empurrar(&mut self, q: &[i16]) -> Option<Vec<i16>> {
        let e = rms(q);
        let alto = e > self.limiar();
        if !self.falando {
            // O piso desce rápido e sobe devagar (segue o ruído, não a voz).
            self.piso = if e < self.piso { self.piso * 0.7 + e * 0.3 } else { self.piso * 0.995 + e * 0.005 };
            self.piso = self.piso.max(0.002);
            self.antes.push_back(q.to_vec());
            if self.antes.len() > ANTES {
                self.antes.pop_front();
            }
            self.acima = if alto { self.acima + 1 } else { 0 };
            if self.acima >= PARA_COMECAR {
                self.falando = true;
                self.silencio = 0;
                self.fala = self.antes.drain(..).flatten().collect();
            }
            return None;
        }
        self.fala.extend_from_slice(q);
        self.silencio = if alto { 0 } else { self.silencio + 1 };
        if self.silencio >= PARA_TERMINAR || self.fala.len() >= MAXIMO {
            self.falando = false;
            self.acima = 0;
            let fala = std::mem::take(&mut self.fala);
            // Tira o silêncio do fim (menos 300 ms).
            let corte = fala.len().saturating_sub(self.silencio.saturating_sub(ANTES as u32) as usize * QUADRO);
            let fala = fala[..corte].to_vec();
            return (fala.len() >= MINIMO + ANTES * QUADRO).then_some(fala);
        }
        None
    }

    pub fn zerar(&mut self) {
        let piso = self.piso;
        *self = Detector { piso, ..Default::default() };
    }
}

// ---------- Microfone ----------

static OUVINDO: AtomicBool = AtomicBool::new(false);
static GERACAO: AtomicU64 = AtomicU64::new(0);
/// Processo do microfone (para o parar() matar: a leitura bloqueia na thread).
static PID: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Clone)]
struct Fase {
    fase: &'static str,
    erro: Option<String>,
}

#[derive(Serialize, Clone)]
struct Frase {
    texto: String,
}

#[cfg(not(target_os = "macos"))]
fn comando_mic() -> Result<Command, String> {
    let s = voz::saida().ok_or("nenhum servidor de som respondeu (PulseAudio, PipeWire ou ALSA)")?;
    let taxa = TAXA.to_string();
    let mut c;
    match s.nome {
        "pulse" => {
            c = Command::new("parec");
            c.args(["--raw", "--format=s16le", "--channels=1", "--latency-msec=30", &format!("--rate={taxa}")]);
        }
        "pipewire" => {
            c = Command::new("pw-record");
            c.args(["--format", "s16", "--channels", "1", "--rate", &taxa, "-"]);
        }
        _ => {
            c = Command::new("arecord");
            c.args(["-q", "-f", "S16_LE", "-c", "1", "-r", &taxa, "-t", "raw"]);
        }
    }
    Ok(c)
}

/// Fonte do áudio: o microfone, ou no teste (`COLISEU_TESTE_MIC=<pasta>`) os
/// arquivos .raw da pasta (16 kHz mono s16), um por vez de ouvir, em tempo real.
enum Fonte {
    /// Linux: o programa do servidor de som (no Mac o microfone é o `Mac`).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Mic(Child),
    #[cfg(target_os = "macos")]
    Mac(mic_mac::Mic),
    Teste { arquivos: Vec<PathBuf>, atual: Option<(Vec<u8>, usize)> },
}

impl Fonte {
    fn abrir() -> Result<Fonte, String> {
        if let Some(d) = std::env::var_os("COLISEU_TESTE_MIC").filter(|_| cfg!(debug_assertions)) {
            let mut arquivos: Vec<PathBuf> = fs::read_dir(&d).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "raw")).collect();
            arquivos.sort();
            arquivos.reverse(); // pop() tira o primeiro
            return Ok(Fonte::Teste { arquivos, atual: None });
        }
        #[cfg(target_os = "macos")]
        return mic_mac::abrir().map(Fonte::Mac);
        #[cfg(not(target_os = "macos"))]
        let filho = comando_mic()?
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("não deu para abrir o microfone: {e}"))?;
        #[cfg(not(target_os = "macos"))]
        Ok(Fonte::Mic(filho))
    }

    /// Um quadro de 30 ms (None: o microfone fechou).
    fn quadro(&mut self, ouvindo: bool) -> Option<Vec<i16>> {
        let mut b = vec![0u8; QUADRO * 2];
        match self {
            Fonte::Mic(f) => {
                f.stdout.as_mut()?.read_exact(&mut b).ok()?;
            }
            #[cfg(target_os = "macos")]
            Fonte::Mac(m) => return m.quadro(),
            Fonte::Teste { arquivos, atual } => {
                std::thread::sleep(std::time::Duration::from_millis(30));
                if !ouvindo {
                    *atual = None; // o próximo arquivo começa quando voltar a ouvir
                    return Some(vec![0; QUADRO]);
                }
                if atual.is_none() {
                    *atual = arquivos.pop().and_then(|p| fs::read(p).ok()).map(|d| (d, 0));
                }
                if let Some((d, i)) = atual {
                    let fim = (*i + b.len()).min(d.len());
                    b[..fim - *i].copy_from_slice(&d[*i..fim]);
                    *i = fim;
                }
            }
        }
        Some(b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
    }
}

/// Microfone no macOS, pelo CoreAudio (cpal). O stream do cpal não pode trocar de
/// thread, então fica numa thread própria que manda as amostras já em 16 kHz mono;
/// o resto do modo ao vivo lê quadros como lê do `parec` no Linux.
#[cfg(target_os = "macos")]
mod mic_mac {
    use super::{QUADRO, TAXA};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SizedSample};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    };
    use std::time::Duration;

    pub struct Mic {
        rx: mpsc::Receiver<Vec<i16>>,
        buf: Vec<i16>,
        parar: Arc<AtomicBool>,
    }

    impl Drop for Mic {
        fn drop(&mut self) {
            self.parar.store(true, Ordering::SeqCst);
        }
    }

    impl Mic {
        /// Um quadro de 30 ms (None: o microfone parou de mandar áudio).
        pub fn quadro(&mut self) -> Option<Vec<i16>> {
            while self.buf.len() < QUADRO {
                self.buf.extend(self.rx.recv_timeout(Duration::from_secs(2)).ok()?);
            }
            Some(self.buf.drain(..QUADRO).collect())
        }
    }

    pub fn abrir() -> Result<Mic, String> {
        let (tx, rx) = mpsc::channel();
        let (pronto_tx, pronto_rx) = mpsc::channel::<Result<(), String>>();
        let parar = Arc::new(AtomicBool::new(false));
        let p = parar.clone();
        std::thread::spawn(move || {
            let stream = match abrir_stream(tx) {
                Ok(s) => s,
                Err(e) => {
                    let _ = pronto_tx.send(Err(e));
                    return;
                }
            };
            let _ = pronto_tx.send(Ok(()));
            while !p.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(stream);
        });
        pronto_rx.recv().map_err(|_| "o microfone não abriu".to_string())??;
        Ok(Mic { rx, buf: Vec::new(), parar })
    }

    fn abrir_stream(tx: mpsc::Sender<Vec<i16>>) -> Result<cpal::Stream, String> {
        let dev = cpal::default_host().default_input_device().ok_or("nenhum microfone encontrado")?;
        let cfg = dev.default_input_config().map_err(|e| format!("microfone: {e}"))?;
        let canais = cfg.channels() as usize;
        let conv = Conversor::new(cfg.sample_rate().0, TAXA);
        let sc: cpal::StreamConfig = cfg.clone().into();
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => construir::<f32>(&dev, &sc, canais, conv, tx),
            cpal::SampleFormat::I16 => construir::<i16>(&dev, &sc, canais, conv, tx),
            cpal::SampleFormat::I32 => construir::<i32>(&dev, &sc, canais, conv, tx),
            cpal::SampleFormat::U16 => construir::<u16>(&dev, &sc, canais, conv, tx),
            f => return Err(format!("formato do microfone não suportado: {f:?}")),
        }?;
        stream.play().map_err(|e| format!("microfone: {e}"))?;
        Ok(stream)
    }

    fn construir<T>(dev: &cpal::Device, sc: &cpal::StreamConfig, canais: usize, mut conv: Conversor, tx: mpsc::Sender<Vec<i16>>) -> Result<cpal::Stream, String>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        dev.build_input_stream(
            sc,
            move |d: &[T], _: &cpal::InputCallbackInfo| {
                let mono: Vec<f32> = d.chunks(canais.max(1)).map(|c| c.iter().map(|&x| x.to_sample::<f32>()).sum::<f32>() / c.len() as f32).collect();
                let _ = tx.send(conv.empurrar(&mono));
            },
            |e| eprintln!("[coliseu] microfone: {e}"),
            None,
        )
        .map_err(|e| format!("microfone: {e}"))
    }

    /// Reamostragem linear contínua entre blocos (taxa do microfone → 16 kHz).
    pub struct Conversor {
        passo: f64,
        /// Posição da próxima amostra de saída, em amostras de entrada do bloco atual.
        pos: f64,
        /// Última amostra do bloco anterior (índice -1 do bloco atual).
        ultimo: f32,
    }

    impl Conversor {
        pub fn new(de: u32, para: u32) -> Self {
            Conversor { passo: de as f64 / para as f64, pos: 0.0, ultimo: 0.0 }
        }

        pub fn empurrar(&mut self, mono: &[f32]) -> Vec<i16> {
            let n = mono.len();
            let mut out = Vec::with_capacity((n as f64 / self.passo) as usize + 1);
            if n == 0 {
                return out;
            }
            while self.pos < (n - 1) as f64 {
                let i = self.pos.floor();
                let f = (self.pos - i) as f32;
                let i = i as isize;
                let a = if i < 0 { self.ultimo } else { mono[i as usize] };
                let b = mono[(i + 1) as usize];
                out.push(((a + (b - a) * f).clamp(-1.0, 1.0) * 32767.0) as i16);
                self.pos += self.passo;
            }
            self.pos -= n as f64;
            self.ultimo = mono[n - 1];
            out
        }
    }
}

/// Liga o modo ao vivo: abre o microfone (ainda sem ouvir; ver `ouvir`).
pub fn iniciar(app: &AppHandle) -> Result<(), String> {
    if !exe().is_file() {
        return Err("o motor de voz precisa ser atualizado (falta o reconhecimento de fala)".into());
    }
    if !modelo_instalado() {
        return Err("falta o modelo de reconhecimento de fala".into());
    }
    parar();
    let g = GERACAO.load(Ordering::SeqCst);
    let fonte = Fonte::abrir()?;
    if let Fonte::Mic(f) = &fonte {
        PID.store(f.id() as u64, Ordering::SeqCst);
    }
    let a = app.clone();
    std::thread::spawn(move || ouvir_loop(a, fonte, g));
    Ok(())
}

fn ouvir_loop(app: AppHandle, mut fonte: Fonte, g: u64) {
    let vale = || GERACAO.load(Ordering::SeqCst) == g;
    let mut det = Detector::default();
    let mut estava = false;
    let mut nivel_n = 0u32;
    let mut nivel_max = 0f32;
    while vale() {
        let ouvindo = OUVINDO.load(Ordering::SeqCst);
        let Some(q) = fonte.quadro(ouvindo) else {
            if vale() {
                let _ = app.emit("vivo", Fase { fase: "erro", erro: Some("o microfone fechou".into()) });
            }
            break;
        };
        if !ouvindo {
            if estava {
                det.zerar();
            }
            estava = false;
            continue;
        }
        estava = true;
        nivel_max = nivel_max.max(rms(&q));
        nivel_n += 1;
        if nivel_n >= 3 {
            let _ = app.emit("vivo-nivel", (nivel_max * 8.0).min(1.0));
            nivel_n = 0;
            nivel_max = 0.0;
        }
        if let Some(fala) = det.empurrar(&q) {
            // Meio-duplex: para de ouvir enquanto entende; a interface volta a ligar.
            OUVINDO.store(false, Ordering::SeqCst);
            let _ = app.emit("vivo", Fase { fase: "entendendo", erro: None });
            let a = app.clone();
            std::thread::spawn(move || {
                let r = transcrever(&fala);
                if GERACAO.load(Ordering::SeqCst) != g {
                    return;
                }
                match r {
                    Ok(texto) => {
                        let _ = a.emit("vivo-frase", Frase { texto });
                    }
                    Err(e) => {
                        let _ = a.emit("vivo", Fase { fase: "erro", erro: Some(e) });
                    }
                }
            });
        }
    }
    if let Fonte::Mic(mut f) = fonte {
        let _ = f.kill();
        let _ = f.wait();
    }
}

/// Liga ou pausa a escuta (o microfone continua aberto enquanto o modo está ligado).
pub fn ouvir(on: bool) {
    OUVINDO.store(on, Ordering::SeqCst);
}

/// Desliga o modo ao vivo: fecha o microfone.
pub fn parar() {
    OUVINDO.store(false, Ordering::SeqCst);
    GERACAO.fetch_add(1, Ordering::SeqCst);
    let pid = PID.swap(0, Ordering::SeqCst);
    if pid > 0 {
        let _ = Command::new("kill").arg(pid.to_string()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

// ---------- Transcrição ----------

fn wav16(pcm: &[i16]) -> Vec<u8> {
    voz::wav_pcm16(TAXA, pcm.iter().map(|&x| x as f32 / 32767.0))
}

/// Uma fala → texto (vazio: não era fala).
pub fn transcrever(pcm: &[i16]) -> Result<String, String> {
    let fios = std::thread::available_parallelism().map(|n| n.get().clamp(1, 8)).unwrap_or(4);
    let mut f = Command::new(exe())
        .env("LD_LIBRARY_PATH", voz::motor_dir().join("lib"))
        .arg("-m")
        .arg(modelo())
        .args(["-t", &fios.to_string(), "-np", "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("não deu para abrir o reconhecimento de fala: {e}"))?;
    let wav = wav16(pcm);
    let mut entrada = f.stdin.take().ok_or("sem stdin")?;
    let escritor = std::thread::spawn(move || {
        let _ = entrada.write_all(&wav);
    });
    let mut s = String::new();
    f.stdout.take().ok_or("sem stdout")?.read_to_string(&mut s).map_err(|e| e.to_string())?;
    let _ = escritor.join();
    let st = f.wait().map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("o reconhecimento de fala falhou".into());
    }
    Ok(limpar_transcricao(&s))
}

/// Junta as linhas e tira o que o Parakeet devolve para ruído.
pub fn limpar_transcricao(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let so_pontuacao = t.chars().all(|c| !c.is_alphanumeric());
    if so_pontuacao { String::new() } else { t }
}

// ---------- Passos do Claude (para a janela) ----------

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Passos {
    /// Do turno atual, na ordem (o último é o de agora).
    pub itens: Vec<String>,
    /// A última coisa do turno foi texto ou raciocínio (não uma ferramenta).
    pub pensando: bool,
}

fn curto(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn arquivo(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_owned()
}

/// Uma ferramenta → frase curta em português.
pub fn descrever(nome: &str, e: &serde_json::Value) -> String {
    let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("");
    match nome {
        "Read" => format!("Leu {}", arquivo(s("file_path"))),
        "Edit" | "MultiEdit" => format!("Editou {}", arquivo(s("file_path"))),
        "Write" => format!("Escreveu {}", arquivo(s("file_path"))),
        "NotebookEdit" => format!("Editou {}", arquivo(s("notebook_path"))),
        "Bash" => format!("Rodando: {}", curto(s("command"), 48)),
        "Grep" => format!("Procurou \"{}\"", curto(s("pattern"), 40)),
        "Glob" => format!("Listou {}", curto(s("pattern"), 40)),
        "WebFetch" => format!("Abriu {}", s("url").split('/').nth(2).unwrap_or("uma página")),
        "WebSearch" => format!("Pesquisou \"{}\"", curto(s("query"), 40)),
        "Task" | "Agent" => format!("Subagent: {}", curto(s("description"), 40)),
        "TodoWrite" => "Atualizou a lista de tarefas".into(),
        n if n.starts_with("mcp__chrome-devtools__") || n.starts_with("mcp__claude-in-chrome__") => "Usou o navegador".into(),
        n if n.starts_with("mcp__") => format!("Usou {}", n.rsplit("__").next().unwrap_or(n)),
        n => format!("Usou {n}"),
    }
}

pub fn passos_do_fim(jsonl: &str) -> Passos {
    let mut itens = vec![];
    let mut pensando = None;
    for l in jsonl.lines().rev() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        if v.get("isSidechain").and_then(|x| x.as_bool()) == Some(true) {
            continue;
        }
        let content = v.pointer("/message/content");
        match v.get("type").and_then(|x| x.as_str()) {
            Some("assistant") => {
                let Some(blocos) = content.and_then(|c| c.as_array()) else { continue };
                for b in blocos.iter().rev() {
                    match b.get("type").and_then(|x| x.as_str()) {
                        Some("tool_use") => {
                            pensando.get_or_insert(false);
                            let nome = b.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                            itens.push(descrever(nome, b.get("input").unwrap_or(&serde_json::Value::Null)));
                        }
                        Some("text") | Some("thinking") => {
                            pensando.get_or_insert(true);
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                let pedido = match content {
                    Some(serde_json::Value::String(_)) => true,
                    Some(serde_json::Value::Array(a)) => a.iter().any(|b| b.get("type").and_then(|x| x.as_str()) == Some("text")),
                    _ => false,
                };
                if pedido {
                    break;
                }
            }
            _ => {}
        }
    }
    itens.reverse();
    Passos { itens, pensando: pensando.unwrap_or(true) }
}

pub fn passos(session_id: &str) -> Passos {
    crate::context::transcript(session_id)
        .and_then(|p| voz::ler_fim(&p, 2 * 1024 * 1024))
        .map(|t| passos_do_fim(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tom(ms: usize, amp: f32) -> Vec<i16> {
        (0..TAXA as usize * ms / 1000).map(|i| ((i as f32 * 0.07).sin() * amp * 32767.0) as i16).collect()
    }

    fn rodar(det: &mut Detector, pcm: &[i16]) -> Vec<Vec<i16>> {
        pcm.chunks(QUADRO).filter_map(|q| det.empurrar(q)).collect()
    }

    /// 48 kHz → 16 kHz: um terço das amostras, contínuo entre blocos de tamanhos
    /// quaisquer, e um tom de 440 Hz continua com a mesma frequência.
    #[cfg(target_os = "macos")]
    #[test]
    fn microfone_do_mac_reamostra_para_16k() {
        let mut c = super::mic_mac::Conversor::new(48_000, 16_000);
        let tom: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let mut out = Vec::new();
        for bloco in tom.chunks(517) {
            out.extend(c.empurrar(bloco));
        }
        assert!((out.len() as i64 - 16_000).abs() <= 2, "{} amostras", out.len());
        // Cruzamentos por zero subindo ≈ 440 em 1 s.
        let subidas = out.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        assert!((subidas as i64 - 440).abs() <= 2, "{subidas} subidas");
    }

    #[test]
    fn fala_com_pausa_curta_e_uma_frase_so() {
        let mut d = Detector::default();
        let mut pcm = tom(1000, 0.0005); // ruído de fundo baixo
        pcm.extend(tom(1200, 0.3));
        pcm.extend(tom(500, 0.0005)); // pausa curta no meio: continua a mesma fala
        pcm.extend(tom(800, 0.3));
        pcm.extend(tom(1500, 0.0005));
        let falas = rodar(&mut d, &pcm);
        assert_eq!(falas.len(), 1);
        let seg = falas[0].len() as f32 / TAXA as f32;
        // 1,2 + 0,5 + 0,8 de fala, mais até 0,3 s antes e 0,3 s depois.
        assert!((2.4..=3.3).contains(&seg), "{seg}");
    }

    #[test]
    fn duas_frases_com_pausa_longa() {
        let mut d = Detector::default();
        let mut pcm = tom(600, 0.0005);
        for _ in 0..2 {
            pcm.extend(tom(900, 0.3));
            pcm.extend(tom(1300, 0.0005));
        }
        assert_eq!(rodar(&mut d, &pcm).len(), 2);
    }

    #[test]
    fn estalo_curto_e_ruido_nao_viram_fala() {
        let mut d = Detector::default();
        let mut pcm = tom(800, 0.002);
        pcm.extend(tom(150, 0.4)); // estalo
        pcm.extend(tom(2000, 0.002));
        assert!(rodar(&mut d, &pcm).is_empty());
    }

    #[test]
    fn ruido_alto_constante_sobe_o_limiar() {
        let mut d = Detector::default();
        // Ventilador: ruído constante; depois a voz bem acima dele.
        let mut pcm = tom(3000, 0.02);
        assert!(rodar(&mut d, &pcm).is_empty() || d.piso > 0.005);
        pcm = tom(1000, 0.3);
        pcm.extend(tom(1500, 0.02));
        assert_eq!(rodar(&mut d, &pcm).len(), 1);
    }

    #[test]
    fn transcricao_vazia_para_ruido() {
        assert_eq!(limpar_transcricao("  Abre o arquivo.\n\n"), "Abre o arquivo.");
        assert_eq!(limpar_transcricao(" . \n"), "");
        assert_eq!(limpar_transcricao(""), "");
    }

    fn l(v: serde_json::Value) -> String {
        v.to_string() + "\n"
    }

    #[test]
    fn passos_do_turno_atual() {
        let mut s = String::new();
        s += &l(json!({"type":"user","message":{"content":"turno velho"}}));
        s += &l(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/x/velho.ts"}}]}}));
        s += &l(json!({"type":"user","message":{"content":[{"type":"text","text":"por que o frete falha?"}]}}));
        s += &l(json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":""}]}}));
        s += &l(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/p/src/pedidos.ts"}}]}}));
        s += &l(json!({"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}));
        s += &l(json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}));
        s += &l(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"calcularFrete"}},{"type":"tool_use","name":"Bash","input":{"command":"npm   test -- frete"}}]}}));
        let p = passos_do_fim(&s);
        assert_eq!(p.itens, vec!["Leu pedidos.ts", "Procurou \"calcularFrete\"", "Rodando: npm test -- frete"]);
        assert!(!p.pensando);
        // Depois da ferramenta, o Claude escreveu: está pensando/respondendo.
        s += &l(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Achei."}]}}));
        assert!(passos_do_fim(&s).pensando);
        // Turno recém-começado: nenhum passo ainda.
        let novo = l(json!({"type":"user","message":{"content":"oi"}}));
        assert_eq!(passos_do_fim(&novo), Passos { itens: vec![], pensando: true });
    }

    #[test]
    fn descricoes() {
        assert_eq!(descrever("Edit", &json!({"file_path":"/a/b/c.rs"})), "Editou c.rs");
        assert_eq!(descrever("WebFetch", &json!({"url":"https://docs.rs/x"})), "Abriu docs.rs");
        assert_eq!(descrever("mcp__chrome-devtools__click", &json!({})), "Usou o navegador");
        assert_eq!(descrever("mcp__github__create_issue", &json!({})), "Usou create_issue");
        assert_eq!(descrever("Bash", &json!({"command":"x".repeat(60)})).chars().count(), "Rodando: ".len() + 49);
    }

    /// Fala de verdade: a faber fala, o Parakeet transcreve. `COLISEU_TESTE_MOTOR_TGZ=<pacote 2>
    /// COLISEU_TESTE_VOZ_ONNX=<voz.onnx> COLISEU_TESTE_OUVIDO=<modelo.bin> cargo test --lib vivo::tests::ouvido_real -- --ignored`
    #[test]
    #[ignore]
    fn ouvido_real() {
        let d = std::env::temp_dir().join(format!("coliseu-vivo-real-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        // SAFETY: teste ignorado, rodado sozinho.
        unsafe { std::env::set_var("COLISEU_VOZ_DIR", &d) };
        let tgz = PathBuf::from(std::env::var("COLISEU_TESTE_MOTOR_TGZ").unwrap());
        crate::voz::tests::tests_extrair(&tgz);
        fs::create_dir_all(modelo().parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(std::env::var("COLISEU_TESTE_OUVIDO").unwrap(), modelo()).unwrap();
        assert!(modelo_instalado());
        let id = crate::voz::adicionar_voz(std::path::Path::new(&std::env::var("COLISEU_TESTE_VOZ_ONNX").unwrap())).unwrap();
        let wav = crate::voz::tests::tests_sintetizar(&id, "Roda os testes de novo e me mostra só os que falharam.");
        let (taxa, x) = crate::voz::ler_wav(&fs::read(&wav).unwrap()).unwrap();
        // 22050 → 16000 (linear, basta para o teste).
        let n = (x.len() as f64 * TAXA as f64 / taxa as f64) as usize;
        let pcm: Vec<i16> = (0..n)
            .map(|i| {
                let p = i as f64 * taxa as f64 / TAXA as f64;
                let (a, f) = (p as usize, (p - p.floor()) as f32);
                let v = x[a] * (1.0 - f) + x.get(a + 1).copied().unwrap_or(0.0) * f;
                (v * 32767.0) as i16
            })
            .collect();
        // O detector acha a fala no meio de silêncio.
        let mut det = Detector::default();
        let mut tudo = vec![0i16; TAXA as usize];
        tudo.extend(&pcm);
        tudo.extend(vec![0i16; TAXA as usize * 2]);
        let falas: Vec<_> = tudo.chunks(QUADRO).filter_map(|q| det.empurrar(q)).collect();
        assert_eq!(falas.len(), 1);
        let t0 = std::time::Instant::now();
        let texto = transcrever(&falas[0]).unwrap().to_lowercase();
        eprintln!("transcrito em {:?}: {texto}", t0.elapsed());
        for w in ["testes", "novo", "mostra", "falharam"] {
            assert!(texto.contains(w), "{texto}");
        }
        assert_eq!(transcrever(&vec![0i16; TAXA as usize]).unwrap(), "");
        let _ = fs::remove_dir_all(&d);
    }
}
