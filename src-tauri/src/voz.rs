//! Voz (docs/AO_VIVO_SPEC.md): fala as respostas do Claude com as vozes do Piper.
//!
//! O motor (Piper 1.8, GPL-3) é um programa à parte, baixado ao ligar o recurso:
//! o Coliseu (MIT) só o chama por fora, nunca liga com ele. Fica aberto e
//! recebe uma frase por linha no stdin; para cada uma grava um WAV e escreve o
//! caminho no stdout. O áudio sai pelo servidor de som que está **rodando**
//! (ter o `pw-play` instalado não basta: com PulseAudio ele falha).
//!
//! Pastas (em `{coliseu}/voz`, ou `$COLISEU_VOZ_DIR` nos testes):
//!   motor/     bin/piper_exe, lib/, share/espeak-ng-data
//!   vozes/<id>/<id>.onnx + .onnx.json + MODEL_CARD
//!   tmp/       WAVs de passagem (apagados depois de tocar)

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, LazyLock,
    },
};
use tauri::{AppHandle, Emitter};

/// Pacote do motor publicado nas releases do Coliseu (compilado no CI a partir
/// do código oficial do Piper; ver `.github/workflows/voz-motor.yml`).
#[cfg(not(target_os = "macos"))]
const MOTOR_URL: &str = "https://github.com/kaleben/coliseu/releases/download/voz-motor-2/coliseu-voz-motor-linux-x86_64.tar.gz";
#[cfg(not(target_os = "macos"))]
const MOTOR_SHA256: &str = "95807f26be60d9e1415cb49154166f18b8884ea804c3cb9fd7a211816bc5b2f1";
/// macOS (Apple Silicon): `scripts/voz-motor-macos.sh`, mesmos commits do pacote de Linux.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const MOTOR_URL: &str = "https://github.com/kaleben/coliseu/releases/download/voz-motor-2/coliseu-voz-motor-macos-arm64.tar.gz";
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const MOTOR_SHA256: &str = "cc869bcf20d86eeb44fc514f6981cb8140ed7ee47c6cba40368405d5d4dea7e9";
/// Mac Intel: ainda sem pacote (o recurso avisa que não foi publicado).
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const MOTOR_URL: &str = "";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const MOTOR_SHA256: &str = "";
/// Versão do pacote que este Coliseu espera (arquivo `VERSAO` do pacote; o 1 não
/// tinha). Mais velho: baixa de novo. A 2 trouxe o reconhecimento de fala.
pub const MOTOR_VERSAO: u32 = 2;
/// Vozes: o repositório oficial do Piper.
const VOZES_BASE: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/main/";

pub fn base() -> PathBuf {
    match std::env::var_os("COLISEU_VOZ_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => crate::accounts::base().join("voz"),
    }
}
pub fn motor_dir() -> PathBuf {
    base().join("motor")
}
fn vozes_dir() -> PathBuf {
    base().join("vozes")
}
fn tmp_dir() -> PathBuf {
    base().join("tmp")
}
fn exe() -> PathBuf {
    motor_dir().join("bin/piper_exe")
}

pub fn motor_versao() -> u32 {
    fs::read_to_string(motor_dir().join("VERSAO")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1)
}

fn motor_ok() -> bool {
    exe().is_file() && motor_versao() >= MOTOR_VERSAO
}

/// Programa no PATH.
fn no_path(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// Id de voz seguro para virar nome de pasta (as do catálogo: `pt_BR-faber-medium`).
fn id_valido(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && !id.starts_with('.') && id.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c))
}

// ---------- Estado ----------

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VozInstalada {
    pub id: String,
    pub idioma: String,
    pub tamanho: u64,
    /// Tem MODEL_CARD (as do catálogo); as adicionadas de arquivo podem não ter.
    pub ficha: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Estado {
    /// Motor instalado e na versão que este Coliseu espera.
    pub motor: bool,
    /// Há um motor, mas mais velho (precisa baixar de novo).
    pub motor_velho: bool,
    /// Modelo do reconhecimento de fala (modo ao vivo) baixado.
    pub ouvido: bool,
    pub vozes: Vec<VozInstalada>,
    /// "pulse" | "pipewire" | "alsa" | "mac" | null (sem saída de som)
    pub audio: Option<String>,
    /// Voz do sistema disponível (`spd-say` no Linux, `say` no Mac).
    pub sistema: bool,
    /// Tamanho de tudo que foi baixado (bytes).
    pub ocupado: u64,
}

pub fn estado() -> Estado {
    Estado {
        motor: motor_ok(),
        motor_velho: exe().is_file() && !motor_ok(),
        ouvido: crate::vivo::modelo_instalado(),
        vozes: instaladas(),
        audio: saida().map(|s| s.nome.to_string()),
        sistema: sistema_ok(),
        ocupado: tamanho_pasta(&base()),
    }
}

fn tamanho_pasta(p: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => tamanho_pasta(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

fn instaladas() -> Vec<VozInstalada> {
    let Ok(rd) = fs::read_dir(vozes_dir()) else { return vec![] };
    let mut v: Vec<VozInstalada> = rd
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            let d = e.path();
            let onnx = d.join(format!("{id}.onnx"));
            let json = d.join(format!("{id}.onnx.json"));
            if !onnx.is_file() || !json.is_file() {
                return None;
            }
            let idioma = fs::read_to_string(&json)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|j| j.pointer("/language/code").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            Some(VozInstalada { tamanho: tamanho_pasta(&d), ficha: d.join("MODEL_CARD").is_file(), id, idioma })
        })
        .collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

// ---------- Saída de som ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Saida {
    pub nome: &'static str,
    pub tocar: &'static str,
}

const PULSE: Saida = Saida { nome: "pulse", tocar: "paplay" };
const PIPEWIRE: Saida = Saida { nome: "pipewire", tocar: "pw-play" };
const ALSA: Saida = Saida { nome: "alsa", tocar: "aplay" };
/// macOS: o `afplay` vem no sistema e toca pelo CoreAudio.
const MAC: Saida = Saida { nome: "mac", tocar: "/usr/bin/afplay" };

/// Voz do sistema: `spd-say` (speech-dispatcher) no Linux, `say` no Mac.
fn sistema_ok() -> bool {
    if cfg!(target_os = "macos") {
        Path::new("/usr/bin/say").is_file()
    } else {
        no_path("spd-say")
    }
}

/// Servidor de som rodando agora. O `pactl info` responde com PulseAudio e com
/// PipeWire que tem a camada Pulse (o comum): aí o `paplay` funciona nos dois.
pub fn saida() -> Option<Saida> {
    if cfg!(target_os = "macos") {
        return Path::new(MAC.tocar).is_file().then_some(MAC);
    }
    let ok = |cmd: &str, args: &[&str]| {
        Command::new(cmd)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    escolher_saida(no_path, |c| match c {
        "paplay" => ok("pactl", &["info"]),
        "pw-play" => ok("pw-cli", &["info", "0"]),
        _ => true,
    })
}

/// A primeira que está instalada e cujo servidor responde.
fn escolher_saida(instalado: impl Fn(&str) -> bool, responde: impl Fn(&str) -> bool) -> Option<Saida> {
    [PULSE, PIPEWIRE, ALSA].into_iter().find(|s| instalado(s.tocar) && responde(s.tocar))
}

// ---------- Motor (Piper) ----------

/// Valores da voz (`inference` no .onnx.json); a velocidade é do usuário.
fn ruidos(json: &Path) -> (f64, f64) {
    let j: Value = fs::read_to_string(json).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    let n = |k: &str, padrao: f64| j.pointer(&format!("/inference/{k}")).and_then(Value::as_f64).unwrap_or(padrao);
    (n("noise_scale", 0.667), n("noise_w", 0.8))
}

struct Piper {
    filho: Child,
    entrada: ChildStdin,
    saida: BufReader<ChildStdout>,
    voz: String,
    escala: f64,
}

impl Piper {
    fn abrir(voz: &str, escala: f64) -> Result<Piper, String> {
        if !exe().is_file() {
            return Err("o motor de voz não está instalado".into());
        }
        if motor_versao() < MOTOR_VERSAO {
            return Err("o motor de voz precisa ser atualizado (Configurações → Voz)".into());
        }
        let d = vozes_dir().join(voz);
        let onnx = d.join(format!("{voz}.onnx"));
        let json = d.join(format!("{voz}.onnx.json"));
        if !onnx.is_file() || !json.is_file() {
            return Err(format!("voz não instalada: {voz}"));
        }
        let (ns, nw) = ruidos(&json);
        let tmp = tmp_dir();
        fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let mut filho = Command::new(exe())
            .env("LD_LIBRARY_PATH", motor_dir().join("lib"))
            .arg("-m")
            .arg(&onnx)
            .arg("-c")
            .arg(&json)
            .arg("--espeak_data")
            .arg(motor_dir().join("share/espeak-ng-data"))
            .args(["--length_scale", &escala.to_string(), "--noise_scale", &ns.to_string(), "--noise_w", &nw.to_string()])
            .arg("-d")
            .arg(&tmp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("não deu para abrir o motor de voz: {e}"))?;
        let entrada = filho.stdin.take().ok_or("sem stdin")?;
        let saida = BufReader::new(filho.stdout.take().ok_or("sem stdout")?);
        Ok(Piper { filho, entrada, saida, voz: voz.to_owned(), escala })
    }

    /// Uma frase → caminho do WAV.
    fn sintetizar(&mut self, frase: &str) -> Result<PathBuf, String> {
        let linha = frase.replace(['\n', '\r'], " ");
        writeln!(self.entrada, "{}", linha.trim()).and_then(|_| self.entrada.flush()).map_err(|e| format!("motor de voz parou: {e}"))?;
        let mut s = String::new();
        if self.saida.read_line(&mut s).map_err(|e| e.to_string())? == 0 {
            return Err("motor de voz parou".into());
        }
        let p = PathBuf::from(s.trim());
        if !p.is_file() {
            return Err(format!("motor de voz não gerou o áudio ({})", s.trim()));
        }
        normalizar_wav(&p)?;
        Ok(p)
    }
}

impl Drop for Piper {
    fn drop(&mut self) {
        let _ = self.filho.kill();
        let _ = self.filho.wait();
    }
}

/// Como o Piper em Python (a referência das vozes): leva o pico da frase a 1,0
/// e grava em PCM de 16 bits. O programa em C++ entrega float sem normalizar,
/// com metade do volume.
fn normalizar_wav(p: &Path) -> Result<(), String> {
    let b = fs::read(p).map_err(|e| e.to_string())?;
    let (taxa, amostras) = ler_wav(&b).ok_or("WAV do motor de voz inválido")?;
    let pico = amostras.iter().fold(0f32, |m, x| m.max(x.abs()));
    let escala = if pico < 1e-8 { 0.0 } else { 1.0 / pico };
    let falado = aparar(taxa, &amostras, pico);
    fs::write(p, wav_pcm16(taxa, falado.iter().map(|x| (x * escala).clamp(-1.0, 1.0)))).map_err(|e| e.to_string())
}

/// Tira o silêncio das pontas da frase (o Piper põe ~230 ms antes e ~260 ms depois,
/// e entre frases isso somava meio segundo parado), deixando uma pausa natural.
fn aparar(taxa: u32, a: &[f32], pico: f32) -> &[f32] {
    let limiar = pico * 0.02;
    let (Some(ini), Some(fim)) = (a.iter().position(|x| x.abs() > limiar), a.iter().rposition(|x| x.abs() > limiar)) else {
        return a;
    };
    let ms = |m: u32| (taxa as usize * m as usize) / 1000;
    &a[ini.saturating_sub(ms(40))..(fim + 1 + ms(120)).min(a.len())]
}

/// WAV mono (float 32 ou PCM 16) → taxa e amostras em -1..1.
pub fn ler_wav(b: &[u8]) -> Option<(u32, Vec<f32>)> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let u16_ = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32_ = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let (mut i, mut fmt, mut dados) = (12usize, None, None);
    while i + 8 <= b.len() {
        let tam = u32_(i + 4)? as usize;
        let corpo = b.get(i + 8..(i + 8 + tam).min(b.len()))?;
        match &b[i..i + 4] {
            b"fmt " => fmt = Some((u16_(i + 8)?, u16_(i + 10)?, u32_(i + 12)?, u16_(i + 22)?)),
            b"data" => dados = Some(corpo),
            _ => {}
        }
        i += 8 + tam + (tam & 1);
    }
    let (tipo, canais, taxa, bits) = fmt?;
    let dados = dados?;
    if canais != 1 {
        return None;
    }
    let amostras = match (tipo, bits) {
        (3, 32) => dados.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect(),
        (1, 16) => dados.chunks_exact(2).map(|c| i16::from_le_bytes(c.try_into().unwrap()) as f32 / 32768.0).collect(),
        _ => return None,
    };
    Some((taxa, amostras))
}

pub fn wav_pcm16(taxa: u32, amostras: impl Iterator<Item = f32>) -> Vec<u8> {
    let pcm: Vec<u8> = amostras.flat_map(|x| ((x * 32767.0).round() as i16).to_le_bytes()).collect();
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&taxa.to_le_bytes());
    w.extend_from_slice(&(taxa * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    w
}

// ---------- Fila de fala ----------

#[derive(Debug)]
struct Pedido {
    geracao: u64,
    frases: Vec<String>,
    /// Id da voz ou "sistema".
    voz: String,
    escala: f64,
    term: Option<String>,
}

static GERACAO: AtomicU64 = AtomicU64::new(0);
static FILA: LazyLock<Mutex<Option<mpsc::Sender<Pedido>>>> = LazyLock::new(|| Mutex::new(None));
/// O que está tocando agora (para o Parar matar na hora).
static TOCANDO: LazyLock<Mutex<Option<Tocando>>> = LazyLock::new(|| Mutex::new(None));

enum Tocando {
    /// `paplay`/`pw-play`/`aplay` ou a voz do sistema.
    Processo(Child),
    /// macOS: tocando pelo próprio app (sem abrir um `afplay` por frase).
    #[cfg(target_os = "macos")]
    Interno(std::sync::Arc<som_mac::Reproducao>),
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Aviso {
    falando: bool,
    term: Option<String>,
    erro: Option<String>,
}

fn avisar(app: &AppHandle, falando: bool, term: Option<String>, erro: Option<String>) {
    let _ = app.emit("voz", Aviso { falando, term, erro });
}

/// Divide o texto em frases (uma por linha para o motor): a primeira toca
/// enquanto a próxima é gerada. Só corta no fim da frase (. ! ?), como o Piper
/// em Python: cortar em ":" ou ";" muda a entonação.
pub fn frases(texto: &str) -> Vec<String> {
    let mut out = vec![];
    for linha in texto.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut atual = String::new();
        let cs: Vec<char> = linha.chars().collect();
        for (i, &c) in cs.iter().enumerate() {
            atual.push(c);
            let fim = matches!(c, '.' | '!' | '?' | '…') && cs.get(i + 1).is_none_or(|n| n.is_whitespace());
            if fim && atual.trim().chars().count() >= 12 {
                out.push(atual.trim().to_owned());
                atual.clear();
            }
        }
        if !atual.trim().is_empty() {
            out.push(atual.trim().to_owned());
        }
    }
    out
}

/// Fala `texto` (substitui o que estiver falando).
pub fn falar(app: &AppHandle, texto: &str, voz: &str, escala: f64, term: Option<String>) -> Result<(), String> {
    let fr = frases(texto);
    if fr.is_empty() {
        return Ok(());
    }
    if voz != "sistema" && !id_valido(voz) {
        return Err("voz inválida".into());
    }
    // A geração nova (a que o parar acabou de abrir): o que for de antes é descartado.
    let geracao = parar_interno();
    let pedido = Pedido { geracao, frases: fr, voz: voz.to_owned(), escala: escala.clamp(0.5, 2.0), term };
    let mut fila = FILA.lock();
    if fila.is_none() {
        let (tx, rx) = mpsc::channel::<Pedido>();
        let a = app.clone();
        std::thread::spawn(move || trabalhar(a, rx));
        *fila = Some(tx);
    }
    fila.as_ref().unwrap().send(pedido).map_err(|e| e.to_string())
}

/// Para a fala atual e o que estava na fila.
pub fn parar() {
    parar_interno();
}

/// Devolve a geração nova.
fn parar_interno() -> u64 {
    let g = GERACAO.fetch_add(1, Ordering::SeqCst) + 1;
    match TOCANDO.lock().take() {
        Some(Tocando::Processo(mut c)) => {
            let _ = c.kill();
            let _ = c.wait();
        }
        #[cfg(target_os = "macos")]
        Some(Tocando::Interno(r)) => r.parar(),
        None => {}
    }
    // Nos testes de unidade, não mexe no speech-dispatcher da máquina.
    if !cfg!(test) && !cfg!(target_os = "macos") && no_path("spd-say") {
        let _ = Command::new("spd-say").arg("-C").stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    g
}

fn vale(g: u64) -> bool {
    GERACAO.load(Ordering::SeqCst) == g
}

fn trabalhar(app: AppHandle, rx: mpsc::Receiver<Pedido>) {
    let mut piper: Option<Piper> = None;
    for p in rx {
        if !vale(p.geracao) {
            continue;
        }
        avisar(&app, true, p.term.clone(), None);
        let r = if p.voz == "sistema" { falar_sistema(&p) } else { falar_piper(&mut piper, &p) };
        if let Err(e) = &r {
            eprintln!("[coliseu] voz: {e}");
            piper = None; // abre de novo na próxima
        }
        // Só avisa o fim se nada mais novo começou (senão o botão piscaria).
        if vale(p.geracao) {
            avisar(&app, false, p.term.clone(), r.err());
        }
    }
}

fn falar_piper(piper: &mut Option<Piper>, p: &Pedido) -> Result<(), String> {
    if piper.as_ref().is_none_or(|x| x.voz != p.voz || (x.escala - p.escala).abs() > 1e-6) {
        *piper = None;
        *piper = Some(Piper::abrir(&p.voz, p.escala)?);
    }
    let m = piper.as_mut().unwrap();
    let mut proxima = Some(m.sintetizar(&p.frases[0])?);
    for i in 0..p.frases.len() {
        let Some(wav) = proxima.take() else { break };
        if !vale(p.geracao) {
            let _ = fs::remove_file(&wav);
            break;
        }
        let tocando = tocar(&wav);
        // Gera a próxima enquanto esta toca.
        if let Some(f) = p.frases.get(i + 1) {
            proxima = Some(m.sintetizar(f)?);
        }
        let r = tocando.and_then(|_| esperar_tocar());
        let _ = fs::remove_file(&wav);
        r?;
    }
    if let Some(w) = proxima {
        let _ = fs::remove_file(w);
    }
    Ok(())
}

/// Começa a tocar (ou, no teste, copia o WAV para `$COLISEU_TESTE_VOZ`).
fn tocar(wav: &Path) -> Result<(), String> {
    if let Some(d) = teste_dir() {
        let n = fs::read_dir(&d).map(|r| r.count()).unwrap_or(0);
        fs::copy(wav, d.join(format!("{n:03}.wav"))).map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let (taxa, amostras) = ler_wav(&fs::read(wav).map_err(|e| e.to_string())?).ok_or("WAV inválido")?;
        *TOCANDO.lock() = Some(Tocando::Interno(som_mac::tocar(taxa, amostras)?));
        return Ok(());
    }
    #[allow(unreachable_code)]
    let s = saida().ok_or("nenhuma saída de som (PulseAudio, PipeWire ou ALSA) respondeu")?;
    let filho = Command::new(s.tocar)
        .arg(wav)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", s.tocar))?;
    *TOCANDO.lock() = Some(Tocando::Processo(filho));
    Ok(())
}

fn esperar_tocar() -> Result<(), String> {
    loop {
        {
            let mut t = TOCANDO.lock();
            match t.as_mut() {
                None => return Ok(()), // parado
                Some(Tocando::Processo(c)) => match c.try_wait() {
                    Ok(Some(_)) => {
                        *t = None;
                        return Ok(());
                    }
                    Ok(None) => {}
                    Err(e) => return Err(e.to_string()),
                },
                #[cfg(target_os = "macos")]
                Some(Tocando::Interno(r)) => {
                    if r.acabou() {
                        let erro = r.erro();
                        *t = None;
                        return erro.map_or(Ok(()), Err);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// macOS: toca o WAV pelo CoreAudio dentro do app. Abrir um `afplay` por frase
/// custava 0,5–1 s entre uma frase e outra.
#[cfg(target_os = "macos")]
mod som_mac {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use parking_lot::Mutex;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    };
    use std::time::Duration;

    #[derive(Default)]
    pub struct Reproducao {
        parar: AtomicBool,
        tocou_tudo: AtomicBool,
        fim: AtomicBool,
        erro: Mutex<Option<String>>,
    }

    impl Reproducao {
        pub fn parar(&self) {
            self.parar.store(true, Ordering::SeqCst);
        }
        pub fn acabou(&self) -> bool {
            self.fim.load(Ordering::SeqCst)
        }
        pub fn erro(&self) -> Option<String> {
            self.erro.lock().clone()
        }
    }

    /// Começa a tocar `amostras` (mono, `taxa` Hz) na saída padrão. O stream do cpal
    /// não troca de thread: fica numa thread própria até tocar tudo ou o Parar.
    pub fn tocar(taxa: u32, amostras: Vec<f32>) -> Result<Arc<Reproducao>, String> {
        let r = Arc::new(Reproducao::default());
        let r2 = r.clone();
        let (pronto_tx, pronto_rx) = mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || match abrir(taxa, amostras, r2.clone()) {
            Err(e) => {
                r2.fim.store(true, Ordering::SeqCst);
                let _ = pronto_tx.send(Err(e));
            }
            Ok(stream) => {
                let _ = pronto_tx.send(Ok(()));
                while !r2.parar.load(Ordering::SeqCst) && !r2.tocou_tudo.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !r2.parar.load(Ordering::SeqCst) {
                    // O que já foi entregue ao dispositivo ainda está saindo no alto-falante.
                    std::thread::sleep(Duration::from_millis(30));
                }
                drop(stream);
                r2.fim.store(true, Ordering::SeqCst);
            }
        });
        pronto_rx.recv().map_err(|_| "a saída de som não abriu".to_string())??;
        Ok(r)
    }

    fn abrir(taxa: u32, amostras: Vec<f32>, r: Arc<Reproducao>) -> Result<cpal::Stream, String> {
        let dev = cpal::default_host().default_output_device().ok_or("nenhuma saída de som")?;
        let cfg = dev.default_output_config().map_err(|e| format!("saída de som: {e}"))?;
        if cfg.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("formato da saída de som não suportado: {:?}", cfg.sample_format()));
        }
        let canais = cfg.channels() as usize;
        let dados = reamostrar(&amostras, taxa, cfg.sample_rate().0);
        let mut i = 0usize;
        let r2 = r.clone();
        let stream = dev
            .build_output_stream(
                &cfg.into(),
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let parado = r2.parar.load(Ordering::Relaxed);
                    for q in out.chunks_mut(canais.max(1)) {
                        let v = if !parado && i < dados.len() {
                            i += 1;
                            dados[i - 1]
                        } else {
                            0.0
                        };
                        q.fill(v);
                    }
                    if i >= dados.len() {
                        r2.tocou_tudo.store(true, Ordering::SeqCst);
                    }
                },
                move |e| *r.erro.lock() = Some(format!("saída de som: {e}")),
                None,
            )
            .map_err(|e| format!("saída de som: {e}"))?;
        stream.play().map_err(|e| format!("saída de som: {e}"))?;
        Ok(stream)
    }

    /// Reamostragem linear (a voz sai em 22 050 Hz; a saída costuma ser 44,1 ou 48 kHz).
    pub fn reamostrar(a: &[f32], de: u32, para: u32) -> Vec<f32> {
        if de == para || a.is_empty() {
            return a.to_vec();
        }
        let passo = de as f64 / para as f64;
        let n = ((a.len() as f64) / passo).floor() as usize;
        (0..n)
            .map(|k| {
                let p = k as f64 * passo;
                let i = p.floor() as usize;
                let f = (p - i as f64) as f32;
                let x = a[i];
                let y = *a.get(i + 1).unwrap_or(&x);
                x + (y - x) * f
            })
            .collect()
    }
}

fn teste_dir() -> Option<PathBuf> {
    std::env::var_os("COLISEU_TESTE_VOZ").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Voz do sistema (speech-dispatcher). `-w` espera terminar; o Parar usa `spd-say -C`.
fn falar_sistema(p: &Pedido) -> Result<(), String> {
    let texto = p.frases.join(" ");
    if let Some(d) = teste_dir() {
        let n = fs::read_dir(&d).map(|r| r.count()).unwrap_or(0);
        return fs::write(d.join(format!("{n:03}.txt")), texto).map_err(|e| e.to_string());
    }
    let mut c;
    if cfg!(target_os = "macos") {
        // `say` espera terminar sozinho; o Parar mata o processo. -r: palavras por minuto
        // (175 é o normal; escala maior = mais lenta).
        let ppm = ((175.0 / p.escala.max(0.1)).round() as i64).clamp(80, 400);
        c = Command::new("/usr/bin/say");
        c.args(["-v", "Luciana", "-r", &ppm.to_string(), "--"]);
    } else {
        // -r: -100..100; escala 1,0 = 0; mais lenta (escala maior) = negativo.
        let rate = (((1.0 - p.escala) * 100.0).round() as i64).clamp(-100, 100);
        c = Command::new("spd-say");
        c.args(["-w", "-l", "pt", "-r", &rate.to_string(), "--"]);
    }
    let filho = c
        .arg(&texto)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("voz do sistema: {e}"))?;
    *TOCANDO.lock() = Some(Tocando::Processo(filho));
    esperar_tocar()
}

// ---------- Downloads ----------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Progresso {
    /// "motor" | id da voz
    item: String,
    feito: u64,
    total: u64,
}

pub async fn baixar(app: &AppHandle, item: &str, url: &str, destino: &Path) -> Result<u64, String> {
    let mut r = reqwest::Client::new()
        .get(url)
        .header("User-Agent", "coliseu")
        .send()
        .await
        .map_err(|e| format!("falha ao baixar: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("falha ao baixar ({}): {url}", r.status()));
    }
    let total = r.content_length().unwrap_or(0);
    let tmp = destino.with_extension("parcial");
    let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut feito = 0u64;
    let mut ultimo = 0u64;
    while let Some(c) = r.chunk().await.map_err(|e| format!("falha ao baixar: {e}"))? {
        f.write_all(&c).map_err(|e| e.to_string())?;
        feito += c.len() as u64;
        if feito - ultimo > 512 * 1024 || feito == total {
            ultimo = feito;
            let _ = app.emit("voz-progresso", Progresso { item: item.to_owned(), feito, total });
        }
    }
    drop(f);
    fs::rename(&tmp, destino).map_err(|e| e.to_string())?;
    Ok(feito)
}

pub fn sha256(p: &Path) -> Result<String, String> {
    let mut f = fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// URL e SHA-256 do pacote do motor. Nos builds de teste dá para trocar
/// (`COLISEU_VOZ_MOTOR_URL` / `COLISEU_VOZ_MOTOR_SHA256`).
fn motor_origem() -> (String, String) {
    if cfg!(debug_assertions) {
        if let (Ok(u), Ok(s)) = (std::env::var("COLISEU_VOZ_MOTOR_URL"), std::env::var("COLISEU_VOZ_MOTOR_SHA256")) {
            return (u, s);
        }
    }
    (MOTOR_URL.into(), MOTOR_SHA256.into())
}

pub async fn instalar_motor(app: &AppHandle) -> Result<(), String> {
    let (url, sha) = motor_origem();
    if sha.is_empty() {
        return Err("o motor de voz ainda não foi publicado para esta versão".into());
    }
    let b = base();
    fs::create_dir_all(&b).map_err(|e| e.to_string())?;
    let arq = b.join("motor.tar.gz");
    let r = async {
        if let Some(local) = url.strip_prefix("file://").filter(|_| cfg!(debug_assertions)) {
            fs::copy(local, &arq).map_err(|e| e.to_string())?;
        } else {
            baixar(app, "motor", &url, &arq).await?;
        }
        let tem = sha256(&arq)?;
        if !tem.eq_ignore_ascii_case(&sha) {
            return Err("o pacote do motor de voz veio diferente do esperado (SHA-256)".into());
        }
        let novo = b.join("motor.novo");
        let _ = fs::remove_dir_all(&novo);
        extrair(&arq, &novo)?;
        if !novo.join("bin/piper_exe").is_file() {
            let _ = fs::remove_dir_all(&novo);
            return Err("pacote do motor de voz incompleto".into());
        }
        let _ = fs::remove_dir_all(motor_dir());
        fs::rename(&novo, motor_dir()).map_err(|e| e.to_string())
    }
    .await;
    let _ = fs::remove_file(&arq);
    r
}

/// tar.gz → pasta. Recusa caminhos que saem dela (`..`, absolutos) e links para fora.
fn extrair(arq: &Path, destino: &Path) -> Result<(), String> {
    let f = fs::File::open(arq).map_err(|e| e.to_string())?;
    let mut t = tar::Archive::new(flate2::read::GzDecoder::new(f));
    t.set_preserve_permissions(true);
    fs::create_dir_all(destino).map_err(|e| e.to_string())?;
    for e in t.entries().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        // unpack_in já recusa `..` e caminhos absolutos; links simbólicos só para dentro.
        if let Ok(Some(alvo)) = e.link_name() {
            if alvo.is_absolute() || alvo.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                return Err("pacote do motor com link para fora".into());
            }
        }
        if !e.unpack_in(destino).map_err(|e| e.to_string())? {
            return Err("pacote do motor com caminho inválido".into());
        }
    }
    Ok(())
}

// ---------- Catálogo e vozes ----------

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VozCatalogo {
    pub id: String,
    pub nome: String,
    /// "pt_BR"
    pub idioma: String,
    /// "Português (Brazil)"
    pub idioma_nome: String,
    pub qualidade: String,
    pub tamanho: u64,
    /// Caminhos relativos a VOZES_BASE: .onnx, .onnx.json, MODEL_CARD.
    #[serde(skip)]
    arquivos: Vec<(String, u64)>,
}

static CATALOGO: LazyLock<Mutex<Option<Vec<VozCatalogo>>>> = LazyLock::new(|| Mutex::new(None));

pub fn ler_catalogo(json: &str) -> Result<Vec<VozCatalogo>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("catálogo inválido: {e}"))?;
    let obj = v.as_object().ok_or("catálogo inválido")?;
    let mut out: Vec<VozCatalogo> = obj
        .iter()
        .filter_map(|(id, x)| {
            if !id_valido(id) {
                return None;
            }
            let arquivos: Vec<(String, u64)> = x
                .get("files")?
                .as_object()?
                .iter()
                .filter(|(p, _)| p.ends_with(".onnx") || p.ends_with(".onnx.json") || p.ends_with("MODEL_CARD"))
                .map(|(p, f)| (p.clone(), f.get("size_bytes").and_then(Value::as_u64).unwrap_or(0)))
                .collect();
            // Os caminhos não podem sair do repositório.
            if arquivos.iter().any(|(p, _)| p.starts_with('/') || p.split('/').any(|s| s == "..")) {
                return None;
            }
            let tem = |suf: &str| arquivos.iter().any(|(p, _)| p.ends_with(&format!("{id}{suf}")));
            if !tem(".onnx") || !tem(".onnx.json") {
                return None;
            }
            let l = x.get("language")?;
            let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_owned();
            Some(VozCatalogo {
                id: id.clone(),
                nome: s(x.get("name")),
                idioma: s(l.get("code")),
                idioma_nome: format!("{} ({})", s(l.get("name_native")), s(l.get("country_english"))),
                qualidade: s(x.get("quality")),
                tamanho: arquivos.iter().map(|a| a.1).sum(),
                arquivos,
            })
        })
        .collect();
    out.sort_by(|a, b| a.idioma.cmp(&b.idioma).then(a.id.cmp(&b.id)));
    Ok(out)
}

pub async fn catalogo() -> Result<Vec<VozCatalogo>, String> {
    if let Some(c) = CATALOGO.lock().clone() {
        return Ok(c);
    }
    let txt = reqwest::Client::new()
        .get(format!("{VOZES_BASE}voices.json"))
        .header("User-Agent", "coliseu")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("não deu para ler o catálogo de vozes: {e}"))?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let c = ler_catalogo(&txt)?;
    *CATALOGO.lock() = Some(c.clone());
    Ok(c)
}

pub async fn instalar_voz(app: &AppHandle, id: &str) -> Result<(), String> {
    let c = catalogo().await?;
    let v = c.iter().find(|v| v.id == id).ok_or_else(|| format!("voz fora do catálogo: {id}"))?;
    let novo = vozes_dir().join(format!(".{id}.novo"));
    let _ = fs::remove_dir_all(&novo);
    fs::create_dir_all(&novo).map_err(|e| e.to_string())?;
    let r = async {
        for (p, tam) in &v.arquivos {
            let nome = p.rsplit('/').next().unwrap_or(p);
            let feito = baixar(app, id, &format!("{VOZES_BASE}{p}"), &novo.join(nome)).await?;
            if *tam > 0 && feito != *tam {
                return Err(format!("{nome} veio com tamanho diferente do catálogo"));
            }
        }
        let d = vozes_dir().join(id);
        let _ = fs::remove_dir_all(&d);
        fs::rename(&novo, &d).map_err(|e| e.to_string())
    }
    .await;
    let _ = fs::remove_dir_all(&novo);
    r
}

/// Voz de arquivo: o `.onnx` escolhido e o `.onnx.json` ao lado, copiados para
/// `vozes/<nome>/`. Só fica se o motor conseguir gerar uma frase com ela.
pub fn adicionar_voz(onnx: &Path) -> Result<String, String> {
    let nome = onnx.file_name().and_then(|n| n.to_str()).ok_or("arquivo inválido")?;
    let id = nome.strip_suffix(".onnx").ok_or("escolha o arquivo .onnx da voz")?;
    if !id_valido(id) {
        return Err("nome de arquivo inválido para voz (use letras, números, _ - .)".into());
    }
    let json = onnx.with_file_name(format!("{nome}.json"));
    if !json.is_file() {
        return Err(format!("falta o {nome}.json ao lado do .onnx"));
    }
    serde_json::from_str::<Value>(&fs::read_to_string(&json).map_err(|e| e.to_string())?).map_err(|_| format!("{nome}.json inválido"))?;
    let d = vozes_dir().join(id);
    if d.exists() {
        return Err(format!("já existe uma voz chamada {id}"));
    }
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let r = (|| {
        fs::copy(onnx, d.join(nome)).map_err(|e| e.to_string())?;
        fs::copy(&json, d.join(format!("{nome}.json"))).map_err(|e| e.to_string())?;
        let card = onnx.with_file_name("MODEL_CARD");
        if card.is_file() {
            let _ = fs::copy(card, d.join("MODEL_CARD"));
        }
        let mut p = Piper::abrir(id, 1.0)?;
        let wav = p.sintetizar("Teste de voz.").map_err(|e| format!("o motor não conseguiu usar esta voz: {e}"))?;
        let _ = fs::remove_file(wav);
        Ok(id.to_owned())
    })();
    if r.is_err() {
        let _ = fs::remove_dir_all(&d);
    }
    r
}

pub fn ficha(id: &str) -> Result<String, String> {
    if !id_valido(id) {
        return Err("voz inválida".into());
    }
    fs::read_to_string(vozes_dir().join(id).join("MODEL_CARD")).map_err(|_| "esta voz não tem ficha (MODEL_CARD)".into())
}

pub fn remover_voz(id: &str) -> Result<(), String> {
    if !id_valido(id) {
        return Err("voz inválida".into());
    }
    parar();
    fs::remove_dir_all(vozes_dir().join(id)).map_err(|e| e.to_string())
}

pub fn remover_tudo() -> Result<(), String> {
    parar();
    *FILA.lock() = None; // a thread termina e fecha o motor
    match fs::remove_dir_all(base()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

// ---------- Última resposta do Claude ----------

/// Texto da última resposta da sessão: os blocos de texto das mensagens do
/// Claude **depois** da última ferramenta usada no turno (a resposta final, sem
/// o "vou ler o arquivo…" do meio). None: o turno não terminou com texto.
pub fn ultima_resposta(session_id: &str) -> Option<String> {
    let p = crate::context::transcript(session_id)?;
    let txt = ler_fim(&p, 2 * 1024 * 1024)?;
    resposta_do_fim(&txt)
}

pub fn ler_fim(p: &Path, max: u64) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut f = fs::File::open(p).ok()?;
    let tam = f.metadata().ok()?.len();
    let ini = tam.saturating_sub(max);
    f.seek(SeekFrom::Start(ini)).ok()?;
    let mut b = vec![];
    f.read_to_end(&mut b).ok()?;
    let s = String::from_utf8_lossy(&b).into_owned();
    // Começou no meio de uma linha: descarta o pedaço.
    Some(if ini > 0 { s.split_once('\n').map(|x| x.1.to_owned()).unwrap_or_default() } else { s })
}

pub fn resposta_do_fim(jsonl: &str) -> Option<String> {
    let mut textos: Vec<String> = vec![];
    for l in jsonl.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let tipo = v.get("type").and_then(Value::as_str).unwrap_or("");
        let content = v.pointer("/message/content");
        match tipo {
            "assistant" => {
                let Some(blocos) = content.and_then(Value::as_array) else { continue };
                if blocos.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use")) {
                    break; // antes disso é o meio do turno
                }
                for b in blocos.iter().rev() {
                    if b.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(t) = b.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                            textos.push(t.to_owned());
                        }
                    }
                }
            }
            // Pedido do usuário (texto, não resultado de ferramenta): começo do turno.
            "user" => {
                let pedido = match content {
                    Some(Value::String(_)) => true,
                    Some(Value::Array(a)) => a.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("text")),
                    _ => false,
                };
                if pedido {
                    break;
                }
                if content.and_then(Value::as_array).is_some_and(|a| a.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))) {
                    break;
                }
            }
            _ => {}
        }
    }
    if textos.is_empty() {
        return None;
    }
    textos.reverse();
    Some(textos.join("\n\n"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn frases_curtas_por_linha() {
        let f = frases("Boa tarde. Terminei os testes: dois falharam.\n\nQuer que eu corrija? Sim.");
        assert_eq!(f, vec!["Boa tarde. Terminei os testes: dois falharam.", "Quer que eu corrija?", "Sim."]);
        // Ponto no meio de número/arquivo não corta.
        assert_eq!(frases("Versão 0.8.1 publicada hoje."), vec!["Versão 0.8.1 publicada hoje."]);
        assert!(frases("  \n \n").is_empty());
    }

    #[test]
    fn saida_rodando_nao_so_instalada() {
        // Máquina do usuário: pw-play instalado, mas o servidor é o PulseAudio.
        let todos = |_: &str| true;
        assert_eq!(escolher_saida(todos, |c| c != "pw-play"), Some(PULSE));
        // PipeWire puro (sem a camada Pulse).
        assert_eq!(escolher_saida(todos, |c| c != "paplay"), Some(PIPEWIRE));
        // Só ALSA instalado.
        assert_eq!(escolher_saida(|c| c == "aplay", todos), Some(ALSA));
        assert_eq!(escolher_saida(|_| false, todos), None);
    }

    #[test]
    fn geracao_do_pedido_vale_ate_o_proximo_parar() {
        // O pedido leva a geração aberta pelo seu próprio parar: vale até alguém parar de novo.
        let g = parar_interno();
        assert!(vale(g));
        parar();
        assert!(!vale(g));
    }

    #[test]
    fn apara_o_silencio_das_pontas() {
        // 22 050 Hz: 300 ms de silêncio, 100 ms de fala, 300 ms de silêncio.
        let taxa = 22_050;
        let ms = |m: usize| taxa as usize * m / 1000;
        let mut a = vec![0.0f32; ms(300)];
        a.extend(std::iter::repeat(0.5f32).take(ms(100)));
        a.extend(vec![0.0f32; ms(300)]);
        let b = aparar(taxa, &a, 0.5);
        // Sobram 40 ms antes e 120 ms depois da fala.
        assert_eq!(b.len(), ms(40) + ms(100) + ms(120));
        assert_eq!(aparar(taxa, &[0.0; 10], 0.0).len(), 10); // só silêncio: não mexe
    }

    #[test]
    fn normaliza_como_o_piper_em_python() {
        // WAV float 32 (o que o motor entrega), pico 0,5 → PCM 16 com pico no máximo.
        let amostras = [0.0f32, 0.25, -0.5, 0.1];
        let dados: Vec<u8> = amostras.iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend_from_slice(&16u32.to_le_bytes());
        for v in [3u16, 1] {
            w.extend_from_slice(&v.to_le_bytes());
        }
        w.extend_from_slice(&22050u32.to_le_bytes());
        w.extend_from_slice(&(22050u32 * 4).to_le_bytes());
        w.extend_from_slice(&4u16.to_le_bytes());
        w.extend_from_slice(&32u16.to_le_bytes());
        w.extend_from_slice(b"LIST\x02\0\0\0ab"); // pedaço desconhecido no meio
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(dados.len() as u32).to_le_bytes());
        w.extend_from_slice(&dados);
        let p = std::env::temp_dir().join(format!("coliseu-voz-norm-{}.wav", std::process::id()));
        fs::write(&p, &w).unwrap();
        normalizar_wav(&p).unwrap();
        let (taxa, x) = ler_wav(&fs::read(&p).unwrap()).unwrap();
        let _ = fs::remove_file(&p);
        assert_eq!(taxa, 22050);
        let i: Vec<i32> = x.iter().map(|v| (v * 32768.0).round() as i32).collect();
        assert_eq!(i, vec![0, 16384, -32767, 6553]);
        // Silêncio não divide por zero.
        let s = wav_pcm16(22050, [0.0f32; 3].into_iter());
        assert_eq!(ler_wav(&s).unwrap().1, vec![0.0; 3]);
    }

    #[test]
    fn ids_de_voz() {
        assert!(id_valido("pt_BR-faber-medium"));
        assert!(!id_valido("../x"));
        assert!(!id_valido("a/b"));
        assert!(!id_valido(".escondida"));
        assert!(!id_valido(""));
    }

    #[test]
    fn catalogo_le_e_filtra() {
        let j = r#"{
          "pt_BR-faber-medium": {"key":"pt_BR-faber-medium","name":"faber","language":{"code":"pt_BR","name_native":"Português","country_english":"Brazil"},"quality":"medium",
            "files":{"pt/pt_BR/faber/medium/pt_BR-faber-medium.onnx":{"size_bytes":63201294},"pt/pt_BR/faber/medium/pt_BR-faber-medium.onnx.json":{"size_bytes":4890},"pt/pt_BR/faber/medium/MODEL_CARD":{"size_bytes":300}}},
          "sem-json": {"name":"x","language":{"code":"en_US"},"quality":"low","files":{"en/x/sem-json.onnx":{"size_bytes":1}}},
          "../fora": {"name":"x","language":{"code":"en_US"},"files":{"a/../fora.onnx":{"size_bytes":1},"a/../fora.onnx.json":{"size_bytes":1}}},
          "sai": {"name":"x","language":{"code":"en_US"},"files":{"../sai.onnx":{"size_bytes":1},"x/sai.onnx.json":{"size_bytes":1}}}
        }"#;
        let c = ler_catalogo(j).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, "pt_BR-faber-medium");
        assert_eq!(c[0].idioma_nome, "Português (Brazil)");
        assert_eq!(c[0].tamanho, 63201294 + 4890 + 300);
        assert_eq!(c[0].arquivos.len(), 3);
    }

    fn linha(v: serde_json::Value) -> String {
        v.to_string() + "\n"
    }

    #[test]
    fn ultima_resposta_so_o_fim_do_turno() {
        use serde_json::json;
        let mut s = String::new();
        s += &linha(json!({"type":"user","message":{"role":"user","content":"rode os testes"}}));
        s += &linha(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Vou rodar."},{"type":"tool_use","name":"Bash"}]}}));
        s += &linha(json!({"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}));
        s += &linha(json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":""}]}}));
        s += &linha(json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent"}]}}));
        s += &linha(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Todos passaram."}]}}));
        s += &linha(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Quer que eu faça o commit?"}]}}));
        s += &linha(json!({"type":"system","subtype":"stop_hook_summary"}));
        s += "{linha quebrada\n";
        assert_eq!(resposta_do_fim(&s).as_deref(), Some("Todos passaram.\n\nQuer que eu faça o commit?"));
        // Turno que terminou numa ferramenta (ex.: interrompido): nada a falar.
        let t = linha(json!({"type":"user","message":{"content":"x"}})) + &linha(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}));
        assert_eq!(resposta_do_fim(&t), None);
        // Resposta direta, sem ferramenta.
        let d = linha(json!({"type":"user","message":{"content":[{"type":"text","text":"oi"}]}})) + &linha(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Olá!"}]}}));
        assert_eq!(resposta_do_fim(&d).as_deref(), Some("Olá!"));
    }

    #[test]
    fn extrair_recusa_link_para_fora() {
        let d = std::env::temp_dir().join(format!("coliseu-voz-teste-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let arq = d.join("p.tar.gz");
        {
            let f = fs::File::create(&arq).unwrap();
            let mut b = tar::Builder::new(flate2::write::GzEncoder::new(f, flate2::Compression::fast()));
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            b.append_link(&mut h, "lib/x.so", "../../../etc/passwd").unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        assert!(extrair(&arq, &d.join("out")).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    pub(crate) fn tests_extrair(tgz: &Path) {
        extrair(tgz, &motor_dir()).unwrap();
    }

    pub(crate) fn tests_sintetizar(voz: &str, frase: &str) -> PathBuf {
        Piper::abrir(voz, 1.0).unwrap().sintetizar(frase).unwrap()
    }

    /// Motor de verdade: `COLISEU_TESTE_MOTOR_TGZ=<pacote> COLISEU_TESTE_VOZ_ONNX=<voz.onnx>
    /// cargo test --lib voz::tests::motor_real -- --ignored`
    #[test]
    #[ignore]
    fn motor_real() {
        let tgz = PathBuf::from(std::env::var("COLISEU_TESTE_MOTOR_TGZ").unwrap());
        let onnx = PathBuf::from(std::env::var("COLISEU_TESTE_VOZ_ONNX").unwrap());
        let d = std::env::temp_dir().join(format!("coliseu-voz-real-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        // SAFETY: teste ignorado, rodado sozinho (nenhuma outra thread lê o ambiente).
        unsafe { std::env::set_var("COLISEU_VOZ_DIR", &d) };
        extrair(&tgz, &motor_dir()).unwrap();
        assert!(exe().is_file());
        // Voz de arquivo: copia, testa uma frase e aparece na lista.
        let id = adicionar_voz(&onnx).unwrap();
        assert_eq!(instaladas().iter().map(|v| v.id.clone()).collect::<Vec<_>>(), vec![id.clone()]);
        assert!(adicionar_voz(&onnx).unwrap_err().contains("já existe"));
        // Frases seguidas no mesmo processo, com a velocidade pedida.
        let mut p = Piper::abrir(&id, 1.12).unwrap();
        let a = p.sintetizar("Boa tarde. Terminei de rodar os testes.").unwrap();
        let b = p.sintetizar("Quer que eu corrija?").unwrap();
        // Amostra para ouvir: o mesmo caminho do app (frases, motor, normalização).
        if let Some(dir) = std::env::var_os("COLISEU_TESTE_AMOSTRA") {
            let texto = "Boa tarde. Terminei de rodar os testes: dois falharam no cálculo do frete. Já sei o motivo. Quer que eu corrija?";
            let mut tudo = vec![];
            for f in frases(texto) {
                let w = p.sintetizar(&f).unwrap();
                tudo.extend(ler_wav(&fs::read(&w).unwrap()).unwrap().1);
                let _ = fs::remove_file(w);
            }
            fs::write(PathBuf::from(dir).join("amostra-app.wav"), wav_pcm16(22050, tudo.into_iter())).unwrap();
        }
        for w in [&a, &b] {
            let tam = fs::metadata(w).unwrap().len();
            assert!(tam > 20_000, "{w:?}: {tam}");
            assert_eq!(&fs::read(w).unwrap()[..4], b"RIFF");
        }
        drop(p);
        remover_voz(&id).unwrap();
        assert!(instaladas().is_empty());
        remover_tudo().unwrap();
        assert!(!d.exists());
    }
}
