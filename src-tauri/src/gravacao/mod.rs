//! Gravar etapas: prints da janela ativa quando algo muda, para o Claude abrir
//! só o que precisar. Gatilhos no modelo do Screenpipe, filtro de repetidos por
//! dHash. Ver docs/GRAVACAO_SPEC.md.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod x11;

use crate::i18n::tr;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const MAX_ETAPAS: usize = 60;
const MAX_TEMPO: Duration = Duration::from_secs(30 * 60);
const MAX_ESPERA: Duration = Duration::from_secs(2);
const OCIOSO: Duration = Duration::from_secs(5);
const ENTRE_PRINTS: Duration = Duration::from_secs(1);
const LARGURA: u32 = 1280;
/// Filtro de repetidos: compara miniaturas em cinza desta largura...
const MINI: u32 = 640;
/// ...e conta os pontos que mudaram mais que isto (0–255)...
const DIF_PONTO: u8 = 24;
/// ...guardando só se mudou mais que esta fração (por 10 mil) da imagem.
/// Cursor piscando ≈ 0,01%; uma palavra digitada ≈ 0,07%.
const DIF_TELA: usize = 3;
const GUARDAR_DIAS: u64 = 7;
/// Quantas imagens guardadas o filtro lembra (voltar a uma tela já vista não gera imagem nova).
const LEMBRAR: usize = 8;
/// Janelas que não são gravadas: título ou app sugere senha, token ou chave.
const SENSIVEL: &[&str] = &[
    "token", "senha", "password", "passwd", "secret", "segredo", "credencia", "credential", "api key", "chave de api",
    "2fa", "two-factor", "recovery code", "código de recupera", "1password", "bitwarden", "keepass", "lastpass",
];

fn sensivel(app: &str, titulo: &str) -> bool {
    let t = format!("{app} {titulo}").to_lowercase();
    SENSIVEL.iter().any(|p| t.contains(p))
}

/// Num print com vários eventos, fica o rótulo mais informativo.
fn peso(gatilho: &str) -> u8 {
    match gatilho {
        "início" => 5,
        "janela" => 4,
        "clique" => 3,
        "digitação" => 2,
        "scroll" => 1,
        _ => 0,
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Etapa {
    pub n: usize,
    pub hora: String,
    pub gatilho: &'static str,
    pub app: String,
    pub titulo: String,
    /// "" quando a etapa não tem imagem (repetida ou não gravada: ver `nota`).
    pub arquivo: String,
    pub nota: Option<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Estado {
    pub ativa: bool,
    /// Painel aberto (telas congeladas), esperando o modo e o ●.
    pub preparando: bool,
    pub etapas: usize,
    pub limite: bool,
    /// Parou sozinha (30 min): a interface chama `parar` e cola o índice.
    pub expirou: bool,
}

/// O que gravar (escolhido no painel).
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(tag = "modo", rename_all = "lowercase")]
pub enum Area {
    /// Acompanha a janela ativa.
    Janela,
    /// Retângulo fixo (Seleção ou Tela), na área de todos os monitores.
    Retangulo {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        /// Escolhido como monitor inteiro (modo Tela), não arrastado.
        #[serde(default)]
        tela: bool,
    },
}

impl Area {
    /// Para o cabeçalho do índice: quem lê sabe o que foi gravado.
    fn descricao(&self) -> String {
        match *self {
            Area::Janela => "Janela (acompanha a janela em foco)".into(),
            Area::Retangulo { x, y, w, h, tela } => format!("{} — {w}×{h} em {x},{y}", if tela { "Tela" } else { "Seleção" }),
        }
    }
}

#[derive(Serialize, Clone, Copy)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Serialize)]
pub struct Painel {
    pub monitor: Monitor,
    pub monitores: Vec<Monitor>,
    /// O painel de botões fica neste monitor (o do mouse).
    pub painel: bool,
    /// Só escolher a área (visão do modo ao vivo), sem gravar.
    pub escolher: bool,
}

/// Telas congeladas enquanto o painel está aberto.
struct Preparo {
    tela: image::RgbImage,
    /// Pixel (0,0) de `tela` na área dos monitores (no Mac pode ser negativo).
    origem: (i32, i32),
    monitores: Vec<Monitor>,
    painel: usize,
    escolher: bool,
}

static PREPARO: Mutex<Option<Preparo>> = Mutex::new(None);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resultado {
    pub pasta: String,
    pub etapas: usize,
    /// Linha para colar no terminal ("" se não gravou nada).
    pub linha: String,
}

struct Sessao {
    parar: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    pasta: PathBuf,
    inicio: chrono::DateTime<chrono::Local>,
    etapas: Arc<Mutex<Vec<Etapa>>>,
    area: Area,
}

static SESSAO: Mutex<Option<Sessao>> = Mutex::new(None);

fn cache() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| crate::config::home().join(".cache")).join(crate::config::instance_name())
}

fn raiz() -> PathBuf {
    cache().join("gravacoes")
}

/// Apaga gravações antigas e prints da visão que sobraram (ao abrir o app).
pub fn limpar() {
    let _ = std::fs::remove_dir_all(raiz_visao());
    let Ok(rd) = std::fs::read_dir(raiz()) else { return };
    let limite = std::time::SystemTime::now() - Duration::from_secs(GUARDAR_DIAS * 86_400);
    for e in rd.flatten() {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < limite) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn emitir(app: &AppHandle, e: Estado) {
    let _ = app.emit("gravacao", e);
}

pub fn estado() -> Estado {
    match SESSAO.lock().as_ref() {
        Some(s) => {
            let n = s.etapas.lock().len();
            Estado { ativa: !s.thread.is_finished(), etapas: n, limite: n >= MAX_ETAPAS, ..Default::default() }
        }
        None => Estado { preparando: PREPARO.lock().is_some(), ..Default::default() },
    }
}

/// Congela as telas e abre o painel (uma janela por monitor). `escolher`: só
/// escolhe a área para a visão do modo ao vivo (o painel emite "vivo-area").
#[cfg(target_os = "linux")]
pub fn preparar(app: &AppHandle, escolher: bool) -> Result<(), String> {
    if !escolher && SESSAO.lock().as_ref().is_some_and(|s| !s.thread.is_finished()) {
        return Err(tr("já está gravando"));
    }
    if PREPARO.lock().is_some() {
        return Ok(());
    }
    let x = x11::X11::conectar()?;
    let tela = x.tudo()?;
    let (mx, my) = x.mouse();
    let mut monitores: Vec<Monitor> = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| Monitor { x: m.position().x, y: m.position().y, w: m.size().width as i32, h: m.size().height as i32 })
        .collect();
    // Só para testes: simula vários monitores ("x,y,w,h;x,y,w,h").
    if let Ok(v) = std::env::var("COLISEU_TESTE_MONITORES") {
        monitores = v
            .split(';')
            .filter_map(|m| match m.split(',').map(|n| n.trim().parse().ok()).collect::<Option<Vec<i32>>>()?[..] {
                [x, y, w, h] => Some(Monitor { x, y, w, h }),
                _ => None,
            })
            .collect();
    }
    if monitores.is_empty() {
        monitores.push(Monitor { x: 0, y: 0, w: tela.width() as i32, h: tela.height() as i32 });
    }
    let painel = monitores.iter().position(|m| mx >= m.x && mx < m.x + m.w && my >= m.y && my < m.y + m.h).unwrap_or(0);
    *PREPARO.lock() = Some(Preparo { tela, origem: (0, 0), monitores: monitores.clone(), painel, escolher });
    for (i, m) in monitores.iter().enumerate() {
        let url = tauri::WebviewUrl::App(format!("gravar.html?m={i}").into());
        let janela = tauri::WebviewWindowBuilder::new(app, format!("gravar-{i}"), url)
            .title(tr("Coliseu — gravar etapas"))
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .position(m.x as f64, m.y as f64)
            .inner_size(m.w as f64, m.h as f64)
            .focused(i == painel)
            // Escondida até o print congelado aparecer (senão pisca cinza): ver `mostrar`.
            .visible(false)
            // Fundo preto: o primeiro quadro, antes do navegador desenhar, não pisca branco.
            .background_color(tauri::window::Color(0, 0, 0, 255))
            .build();
        match janela {
            Ok(j) => {
                let _ = j.set_fullscreen(true);
            }
            Err(e) => {
                cancelar(app);
                return Err(crate::i18n::trf("não deu para abrir o painel: {e}", &[("e", &e)]));
            }
        }
    }
    if !escolher {
        emitir(app, Estado { preparando: true, ..Default::default() });
    }
    Ok(())
}

/// macOS: só a escolha da área da visão (Tela ou Seleção); gravar etapas ainda é do Linux.
#[cfg(target_os = "macos")]
pub fn preparar(app: &AppHandle, escolher: bool) -> Result<(), String> {
    if !escolher {
        return Err(tr("a gravação de etapas ainda só funciona no Linux (X11)"));
    }
    if PREPARO.lock().is_some() {
        return Ok(());
    }
    mac::permissao()?;
    let ms = mac::monitores(app);
    if ms.is_empty() {
        return Err("nenhum monitor encontrado".into());
    }
    let (tela, origem) = mac::tudo(&ms)?;
    let monitores: Vec<Monitor> = ms.iter().map(|(m, _)| *m).collect();
    // O painel de botões fica no monitor do mouse.
    let painel = app
        .cursor_position()
        .ok()
        .and_then(|c| monitores.iter().position(|m| c.x >= m.x as f64 && c.x < (m.x + m.w) as f64 && c.y >= m.y as f64 && c.y < (m.y + m.h) as f64))
        .unwrap_or(0);
    *PREPARO.lock() = Some(Preparo { tela, origem, monitores: monitores.clone(), painel, escolher });
    for (i, (m, esc)) in ms.iter().enumerate() {
        let url = tauri::WebviewUrl::App(format!("gravar.html?m={i}").into());
        // O construtor usa pontos (pixel ÷ escala do monitor).
        let janela = tauri::WebviewWindowBuilder::new(app, format!("gravar-{i}"), url)
            .title(tr("Coliseu — gravar etapas"))
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .position(m.x as f64 / esc, m.y as f64 / esc)
            .inner_size(m.w as f64 / esc, m.h as f64 / esc)
            .focused(i == painel)
            .visible(false)
            .background_color(tauri::window::Color(0, 0, 0, 255))
            .build();
        if let Err(e) = janela {
            cancelar(app);
            return Err(crate::i18n::trf("não deu para abrir o painel: {e}", &[("e", &e)]));
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn preparar(_app: &AppHandle, _escolher: bool) -> Result<(), String> {
    Err(tr("a gravação de etapas ainda só funciona no Linux (X11)"))
}

fn fechar_paineis(app: &AppHandle) {
    for (rotulo, j) in app.webview_windows() {
        if rotulo.starts_with("gravar-") {
            let _ = j.close();
        }
    }
}

/// Fecha o painel sem gravar.
pub fn cancelar(app: &AppHandle) {
    fechar_paineis(app);
    // Escolha da visão: a gravação (que pode estar rodando) não muda.
    if PREPARO.lock().take().is_some_and(|p| !p.escolher) {
        emitir(app, Estado::default());
    }
}

/// A janela do painel já desenhou o print congelado: pode aparecer.
pub fn mostrar(app: &AppHandle, monitor: usize) {
    if let Some(j) = app.get_webview_window(&format!("gravar-{monitor}")) {
        let _ = j.show();
        // No Mac, a tela cheia normal abre um Space novo (com animação); a "simples" cobre
        // o monitor na hora, por cima da barra de menus e do Dock.
        #[cfg(target_os = "macos")]
        let _ = j.set_simple_fullscreen(true);
        #[cfg(not(target_os = "macos"))]
        let _ = j.set_fullscreen(true);
        if PREPARO.lock().as_ref().is_some_and(|p| p.painel == monitor) {
            let _ = j.set_focus();
        }
    }
}

pub fn painel(monitor: usize) -> Result<Painel, String> {
    let p = PREPARO.lock();
    let p = p.as_ref().ok_or_else(|| tr("o painel já foi fechado"))?;
    let m = *p.monitores.get(monitor).ok_or_else(|| tr("monitor inexistente"))?;
    Ok(Painel { monitor: m, monitores: p.monitores.clone(), painel: monitor == p.painel, escolher: p.escolher })
}

/// Print congelado de um monitor, em PNG.
pub fn fundo(monitor: usize) -> Result<Vec<u8>, String> {
    let recorte = {
        let p = PREPARO.lock();
        let p = p.as_ref().ok_or_else(|| tr("o painel já foi fechado"))?;
        let m = *p.monitores.get(monitor).ok_or_else(|| tr("monitor inexistente"))?;
        let (w, h) = (p.tela.width() as i32, p.tela.height() as i32);
        let (mx, my) = (m.x - p.origem.0, m.y - p.origem.1);
        let (x0, y0) = (mx.clamp(0, w), my.clamp(0, h));
        let (x1, y1) = ((mx + m.w).clamp(0, w), (my + m.h).clamp(0, h));
        image::imageops::crop_imm(&p.tela, x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32).to_image()
    };
    use image::ImageEncoder;
    let mut png = vec![];
    image::codecs::png::PngEncoder::new_with_quality(&mut png, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Sub)
        .write_image(recorte.as_raw(), recorte.width(), recorte.height(), image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(png)
}

#[cfg(target_os = "linux")]
pub fn iniciar(app: AppHandle, area: Area) -> Result<Estado, String> {
    fechar_paineis(&app);
    PREPARO.lock().take();
    let mut slot = SESSAO.lock();
    if slot.as_ref().is_some_and(|s| !s.thread.is_finished()) {
        return Err(tr("já está gravando"));
    }
    let tela = x11::X11::conectar()?;
    let inicio = chrono::Local::now();
    let pasta = raiz().join(inicio.format("%Y-%m-%d-%H%M%S").to_string());
    std::fs::create_dir_all(&pasta).map_err(|e| e.to_string())?;
    let parar = Arc::new(AtomicBool::new(false));
    let etapas: Arc<Mutex<Vec<Etapa>>> = Default::default();
    let (p, e, d, a) = (parar.clone(), etapas.clone(), pasta.clone(), app.clone());
    let thread = std::thread::spawn(move || {
        if let Err(err) = gravar(tela, area, &a, &d, &e, &p) {
            eprintln!("[coliseu] gravação: {err}");
        }
        // Parou por conta própria (tempo máximo ou erro): avisa a interface.
        if !p.load(Ordering::SeqCst) {
            let n = e.lock().len();
            emitir(&a, Estado { etapas: n, limite: n >= MAX_ETAPAS, expirou: true, ..Default::default() });
        }
    });
    *slot = Some(Sessao { parar, thread, pasta, inicio, etapas, area });
    let st = Estado { ativa: true, ..Default::default() };
    emitir(&app, st.clone());
    Ok(st)
}

#[cfg(not(target_os = "linux"))]
pub fn iniciar(_app: AppHandle, _area: Area) -> Result<Estado, String> {
    Err(tr("a gravação de etapas ainda só funciona no Linux (X11)"))
}

pub fn parar(app: &AppHandle) -> Result<Resultado, String> {
    let s = SESSAO.lock().take().ok_or_else(|| tr("não está gravando"))?;
    s.parar.store(true, Ordering::SeqCst);
    let _ = s.thread.join();
    let etapas = s.etapas.lock().clone();
    emitir(app, Estado { etapas: etapas.len(), ..Default::default() });
    let pasta = s.pasta.to_string_lossy().into_owned();
    if etapas.is_empty() {
        let _ = std::fs::remove_dir_all(&s.pasta);
        return Ok(Resultado { pasta, etapas: 0, linha: String::new() });
    }
    let indice = s.pasta.join("indice.md");
    std::fs::write(&indice, montar_indice(&s.inicio, &etapas, &s.area)).map_err(|e| e.to_string())?;
    let home = crate::config::home().to_string_lossy().into_owned();
    let mostra = indice.to_string_lossy().replacen(&home, "~", 1);
    let n = etapas.len();
    let linha = format!("Gravei {n} {} da tela em {mostra} (abra só as imagens que precisar)", if n == 1 { "etapa" } else { "etapas" });
    Ok(Resultado { pasta, etapas: n, linha })
}

fn montar_indice(inicio: &chrono::DateTime<chrono::Local>, etapas: &[Etapa], area: &Area) -> String {
    let fim = etapas.last().map(|e| e.hora.as_str()).unwrap_or("");
    let mut s = format!(
        "# Etapas gravadas — {} a {} ({} {})\nModo: {}. Imagens nesta pasta. Abra só as que precisar.\n\n| # | Hora | Gatilho | App | Título da janela | Arquivo |\n|---|------|---------|-----|------------------|---------|\n",
        inicio.format("%d/%m %H:%M:%S"),
        fim,
        etapas.len(),
        if etapas.len() == 1 { "etapa" } else { "etapas" },
        area.descricao()
    );
    for e in etapas {
        let cel = |t: &str| t.replace('|', "/").replace('\n', " ");
        let arquivo = e.nota.as_deref().map(|n| format!("— ({n})")).unwrap_or_else(|| e.arquivo.clone());
        s += &format!("| {} | {} | {} | {} | {} | {} |\n", e.n, e.hora, e.gatilho, cel(&e.app), cel(&e.titulo), arquivo);
    }
    s
}

/// Miniatura em cinza para comparar prints.
fn mini(img: &image::RgbImage) -> image::GrayImage {
    let g = image::imageops::grayscale(img);
    let h = (g.height() * MINI / g.width().max(1)).max(1);
    image::imageops::resize(&g, MINI, h, image::imageops::FilterType::Triangle)
}

/// A tela mudou de verdade (não só o cursor piscando)?
fn mudou(a: &image::GrayImage, b: &image::GrayImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return true;
    }
    // Ignora a borda direita: a barra de rolagem aparece ao rolar e some depois.
    let util = a.width() - a.width() * 3 / 200;
    let n = a
        .enumerate_pixels()
        .zip(b.pixels())
        .filter(|((x, _, p), q)| *x < util && p[0].abs_diff(q[0]) > DIF_PONTO)
        .count();
    n * 10_000 > (util * a.height()) as usize * DIF_TELA
}

/// Print agendado: espera um pouco depois do evento; eventos seguidos
/// reagendam, mas nunca além de MAX_ESPERA desde o primeiro.
struct Agenda {
    gatilho: &'static str,
    quando: Instant,
    primeiro: Instant,
}

/// O que o filtro lembra entre os prints.
#[derive(Default)]
struct Memoria {
    /// Tela da última linha do índice (imagem nova ou "igual à etapa N").
    atual: Option<image::GrayImage>,
    /// Últimas imagens guardadas: (etapa, miniatura).
    vistas: std::collections::VecDeque<(usize, image::GrayImage)>,
    /// Título da janela sensível da última linha (para não repetir o aviso).
    sensivel: Option<String>,
    ultima_linha: Option<Instant>,
}

#[cfg(target_os = "linux")]
fn gravar(mut tela: x11::X11, area: Area, app: &AppHandle, pasta: &std::path::Path, etapas: &Mutex<Vec<Etapa>>, parar: &AtomicBool) -> Result<(), String> {
    use x11::Sinal;
    let comeco = Instant::now();
    let meu_pid = std::process::id();
    // O primeiro print espera o painel fechar (senão grava o próprio painel).
    let mut agenda: Option<Agenda> = Some(Agenda { gatilho: "início", quando: comeco + Duration::from_millis(600), primeiro: comeco });
    let mut ultimo_evento = comeco;
    let mut ultima_tentativa = comeco;
    let mut mem = Memoria::default();
    let agendar = |agenda: &mut Option<Agenda>, gatilho: &'static str, espera: u64| {
        let agora = Instant::now();
        let quando = agora + Duration::from_millis(espera);
        match agenda {
            Some(a) => {
                if peso(gatilho) >= peso(a.gatilho) {
                    a.gatilho = gatilho;
                }
                a.quando = quando.min(a.primeiro + MAX_ESPERA);
            }
            None => *agenda = Some(Agenda { gatilho, quando, primeiro: agora }),
        }
    };
    while !parar.load(Ordering::SeqCst) {
        if comeco.elapsed() >= MAX_TEMPO {
            return Ok(());
        }
        for s in tela.sinais()? {
            ultimo_evento = Instant::now();
            match s {
                Sinal::Janela => agendar(&mut agenda, "janela", 300),
                Sinal::Clique => agendar(&mut agenda, "clique", 400),
                Sinal::Tecla => agendar(&mut agenda, "digitação", 500),
                Sinal::Scroll => agendar(&mut agenda, "scroll", 400),
            }
        }
        let agora = Instant::now();
        if agenda.is_none() && agora.duration_since(ultimo_evento.max(ultima_tentativa)) >= OCIOSO {
            agendar(&mut agenda, "tempo", 0);
        }
        let cheio = etapas.lock().len() >= MAX_ETAPAS;
        if let Some(a) = agenda.as_mut().filter(|a| a.quando <= agora) {
            // Intervalo mínimo entre etapas.
            if let Some(t) = mem.ultima_linha.filter(|t| agora.duration_since(*t) < ENTRE_PRINTS) {
                a.quando = t + ENTRE_PRINTS;
            } else {
                let gatilho = a.gatilho;
                agenda = None;
                ultima_tentativa = agora;
                if !cheio && capturar(&tela, area, meu_pid, gatilho, pasta, etapas, &mut mem) {
                    mem.ultima_linha = Some(Instant::now());
                    let n = etapas.lock().len();
                    emitir(app, Estado { ativa: true, etapas: n, limite: n >= MAX_ETAPAS, ..Default::default() });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

/// Tira o print da janela ativa e, se for etapa nova, põe no índice. Devolve se acrescentou uma linha.
#[cfg(target_os = "linux")]
fn capturar(tela: &x11::X11, area: Area, meu_pid: u32, gatilho: &'static str, pasta: &std::path::Path, etapas: &Mutex<Vec<Etapa>>, mem: &mut Memoria) -> bool {
    let Some(j) = tela.janela() else { return false };
    // O painel de escolha nunca entra (pode ainda estar fechando).
    if j.pid == meu_pid && j.titulo.contains("gravar etapas") {
        return false;
    }
    // Modo Janela: o Coliseu (este ou outro aberto) é onde você escreve o pedido, não entra.
    if matches!(area, Area::Janela) && (j.pid == meu_pid || j.app.to_lowercase().contains("coliseu")) {
        return false;
    }
    let hora = chrono::Local::now().format("%H:%M:%S").to_string();
    let linha = |nota: Option<String>, arquivo: String| {
        let mut lista = etapas.lock();
        let n = lista.len() + 1;
        lista.push(Etapa { n, hora: hora.clone(), gatilho, app: j.app.clone(), titulo: j.titulo.clone(), arquivo, nota });
        n
    };
    // Senha, token, chave: nem tira o print. Fica só a linha no índice.
    if sensivel(&j.app, &j.titulo) {
        if mem.sensivel.as_deref() == Some(j.titulo.as_str()) {
            return false;
        }
        linha(Some("não gravada: a janela parece ter senha ou token".into()), String::new());
        mem.sensivel = Some(j.titulo.clone());
        mem.atual = None;
        return true;
    }
    mem.sensivel = None;
    let print = match area {
        Area::Janela => tela.print(j.id),
        Area::Retangulo { x, y, w, h, .. } => tela.ret(x, y, w, h),
    };
    let Ok(mut img) = print else { return false };
    if img.width() > LARGURA {
        let h = img.height() * LARGURA / img.width();
        img = image::imageops::resize(&img, LARGURA, h, image::imageops::FilterType::Triangle);
    }
    let m = mini(&img);
    if mem.atual.as_ref().is_some_and(|a| !mudou(a, &m)) {
        return false;
    }
    // Voltou a uma tela já gravada: linha sem imagem, apontando a etapa igual.
    if let Some(igual) = mem.vistas.iter().find(|(_, v)| !mudou(v, &m)).map(|(n, _)| *n) {
        linha(Some(format!("igual à etapa {igual}")), String::new());
        mem.atual = Some(m);
        return true;
    }
    let n = etapas.lock().len() + 1;
    let arquivo = format!("{n:02}.png");
    if img.save(pasta.join(&arquivo)).is_err() {
        return false;
    }
    linha(None, arquivo);
    mem.vistas.push_back((n, m.clone()));
    if mem.vistas.len() > LEMBRAR {
        mem.vistas.pop_front();
    }
    mem.atual = Some(m);
    true
}

// ---------- Visão do modo ao vivo (docs/AO_VIVO_SPEC.md, passo 3) ----------
// Um print da área escolhida a cada fala; o caminho vai no texto enviado e o
// Claude abre se precisar. Pasta temporária, apagada ao encerrar o modo.

fn raiz_visao() -> PathBuf {
    cache().join("vivo")
}

struct Visao {
    pasta: PathBuf,
    n: usize,
    /// Miniatura do último print enviado (não manda outro igual).
    ultima: Option<image::GrayImage>,
}

static VISAO: Mutex<Option<Visao>> = Mutex::new(None);

#[derive(Serialize, Debug, PartialEq)]
pub struct PrintVivo {
    /// Caminho do print novo (com ~), ou None.
    pub caminho: Option<String>,
    /// Sem print novo: "igual" (a tela não mudou), "sensivel" (senha/token) ou
    /// "coliseu" (modo Janela com o Coliseu em foco).
    pub motivo: Option<&'static str>,
}

/// Tira o print da área para a fala que vai ser enviada.
#[cfg(target_os = "linux")]
pub fn print_vivo(area: Area) -> Result<PrintVivo, String> {
    let tela = x11::X11::conectar()?;
    let j = tela.janela();
    let pulado = |motivo| Ok(PrintVivo { caminho: None, motivo: Some(motivo) });
    if let Some(j) = &j {
        if sensivel(&j.app, &j.titulo) {
            return pulado("sensivel");
        }
        if matches!(area, Area::Janela) && (j.pid == std::process::id() || j.app.to_lowercase().contains("coliseu")) {
            return pulado("coliseu");
        }
    }
    let img = match area {
        Area::Janela => tela.print(j.ok_or("nenhuma janela em foco")?.id)?,
        Area::Retangulo { x, y, w, h, .. } => tela.ret(x, y, w, h)?,
    };
    guardar_vivo(img)
}

/// macOS: Tela ou Seleção (o modo Janela ainda é do Linux).
#[cfg(target_os = "macos")]
pub fn print_vivo(area: Area) -> Result<PrintVivo, String> {
    match area {
        Area::Janela => Err("no Mac a visão usa Tela ou Seleção (o modo Janela ainda é do Linux)".into()),
        Area::Retangulo { x, y, w, h, .. } => {
            mac::permissao()?;
            guardar_vivo(mac::ret(x, y, w, h)?)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn print_vivo(_area: Area) -> Result<PrintVivo, String> {
    Err("a visão ainda só funciona no Linux (X11)".into())
}

/// Reduz, compara com o último e guarda na pasta da sessão.
fn guardar_vivo(mut img: image::RgbImage) -> Result<PrintVivo, String> {
    if img.width() > LARGURA {
        let h = img.height() * LARGURA / img.width();
        img = image::imageops::resize(&img, LARGURA, h, image::imageops::FilterType::Triangle);
    }
    let m = mini(&img);
    let mut slot = VISAO.lock();
    let v = slot.get_or_insert_with(|| Visao {
        pasta: raiz_visao().join(chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string()),
        n: 0,
        ultima: None,
    });
    if v.ultima.as_ref().is_some_and(|u| !mudou(u, &m)) {
        return Ok(PrintVivo { caminho: None, motivo: Some("igual") });
    }
    std::fs::create_dir_all(&v.pasta).map_err(|e| e.to_string())?;
    v.n += 1;
    let arquivo = v.pasta.join(format!("{:02}.png", v.n));
    img.save(&arquivo).map_err(|e| e.to_string())?;
    v.ultima = Some(m);
    let home = crate::config::home().to_string_lossy().into_owned();
    Ok(PrintVivo { caminho: Some(arquivo.to_string_lossy().replacen(&home, "~", 1)), motivo: None })
}

/// Fim do modo ao vivo: apaga os prints.
pub fn limpar_vivo() {
    if let Some(v) = VISAO.lock().take() {
        let _ = std::fs::remove_dir_all(v.pasta);
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Página clara de 1200×800 com "texto" (blocos escuros), como um print real.
    fn pagina() -> image::RgbImage {
        let mut img = image::RgbImage::from_pixel(1200, 800, image::Rgb([235, 245, 230]));
        for (x, y, w, h) in [(48, 70, 460, 40), (48, 150, 200, 20), (48, 260, 250, 28)] {
            for yy in y..y + h {
                for xx in x..x + w {
                    img.put_pixel(xx, yy, image::Rgb([20, 20, 20]));
                }
            }
        }
        img
    }

    fn pinta(img: &mut image::RgbImage, x: u32, y: u32, w: u32, h: u32) {
        for yy in y..y + h {
            for xx in x..x + w {
                img.put_pixel(xx, yy, image::Rgb([10, 10, 10]));
            }
        }
    }

    #[test]
    fn cursor_piscando_nao_e_etapa() {
        let a = pagina();
        let mut b = a.clone();
        pinta(&mut b, 380, 120, 2, 24); // cursor de texto
        assert!(!mudou(&mini(&a), &mini(&b)));
    }

    #[test]
    fn barra_de_rolagem_nao_e_etapa() {
        let a = pagina();
        let mut b = a.clone();
        pinta(&mut b, 1190, 0, 8, 320); // barra de rolagem aparecendo na borda direita
        assert!(!mudou(&mini(&a), &mini(&b)));
    }

    #[test]
    fn palavra_digitada_e_etapa() {
        let a = pagina();
        let mut b = a.clone();
        // "pedido 889" num campo: ~10 letras de 12×18 px.
        for i in 0..10 {
            pinta(&mut b, 380 + i * 14, 124, 10, 18);
        }
        assert!(mudou(&mini(&a), &mini(&b)));
    }

    #[test]
    fn indice_escapa_barras_do_titulo() {
        let inicio = chrono::Local::now();
        let e = Etapa { n: 1, hora: "14:12:03".into(), gatilho: "clique", app: "Google-chrome".into(), titulo: "A | B".into(), arquivo: "01.png".into(), nota: None };
        let s = montar_indice(&inicio, &[e], &Area::Retangulo { x: 0, y: 0, w: 2560, h: 76, tela: false });
        assert!(s.contains("Modo: Seleção — 2560×76 em 0,0."));
        assert!(s.contains("| 1 | 14:12:03 | clique | Google-chrome | A / B | 01.png |"));
        assert!(s.contains("(1 etapa)"));
    }

    #[test]
    fn janelas_sensiveis() {
        assert!(sensivel("Google-chrome", "Personal Access Tokens (Classic) - Google Chrome"));
        assert!(sensivel("Google-chrome", "Alterar senha · Banco"));
        assert!(sensivel("KeePassXC", "Banco de dados"));
        assert!(!sensivel("Google-chrome", "Pedido #889 · acme"));
    }

    #[test]
    fn visao_nao_repete_print_igual_e_limpa() {
        let tmp = std::env::temp_dir().join(format!("coliseu-visao-{}", std::process::id()));
        *VISAO.lock() = Some(Visao { pasta: tmp.clone(), n: 0, ultima: None });
        let a = pagina();
        let p1 = guardar_vivo(a.clone()).unwrap();
        assert!(p1.caminho.as_deref().is_some_and(|c| c.ends_with("01.png")));
        // Só o cursor piscou: não manda outro.
        let mut b = a.clone();
        pinta(&mut b, 380, 120, 2, 24);
        assert_eq!(guardar_vivo(b).unwrap(), PrintVivo { caminho: None, motivo: Some("igual") });
        // Mudou de verdade: print novo.
        let mut c = a.clone();
        pinta(&mut c, 48, 400, 600, 200);
        assert!(guardar_vivo(c).unwrap().caminho.is_some_and(|c| c.ends_with("02.png")));
        assert!(tmp.join("02.png").exists());
        limpar_vivo();
        assert!(!tmp.exists());
        assert!(VISAO.lock().is_none());
    }

    #[test]
    fn rotulo_mais_informativo_vence() {
        assert!(peso("janela") > peso("scroll"));
        assert!(peso("clique") > peso("digitação"));
    }
}
