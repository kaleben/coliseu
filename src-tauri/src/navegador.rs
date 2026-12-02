//! Navegador: deixa o Claude controlar o Chrome do usuário pelo Chrome DevTools
//! MCP (caminho principal, independe da conta) e confere a extensão Claude in
//! Chrome (opcional). Ver docs/NAVEGADOR_SPEC.md.
use crate::i18n::{tr, trf};
use crate::config::home;
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

/// Versão mínima para o `--autoConnect` (conectar ao Chrome já aberto).
const VERSAO_MIN: u32 = 144;
const EXTENSAO: &str = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
const MCP_NOME: &str = "chrome-devtools";
const MCP_CMD: &str = "claude mcp add chrome-devtools --scope user -- npx chrome-devtools-mcp@latest --autoConnect";
/// Binários do Chrome e a pasta de dados de cada um.
#[cfg(not(target_os = "macos"))]
const CHROMES: &[(&str, &str)] = &[
    ("google-chrome", "google-chrome"),
    ("google-chrome-stable", "google-chrome"),
    ("chromium", "chromium"),
    ("chromium-browser", "chromium"),
];
#[cfg(target_os = "macos")]
const CHROMES: &[(&str, &str)] = &[
    ("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "Google/Chrome"),
    ("/Applications/Chromium.app/Contents/MacOS/Chromium", "Chromium"),
];
#[cfg(not(target_os = "macos"))]
const PROCESSOS: &[&str] = &["chrome", "chromium"];
#[cfg(target_os = "macos")]
const PROCESSOS: &[&str] = &["Google Chrome", "Chromium"];

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    /// Binário do Chrome encontrado (None: não instalado).
    pub chrome: Option<String>,
    pub versao: Option<String>,
    /// 144 ou mais novo.
    pub versao_ok: bool,
    pub aberto: bool,
    /// Depuração remota ligada (chrome://inspect/#remote-debugging).
    pub depuracao: bool,
    /// chrome-devtools no ~/.claude.json.
    pub mcp: bool,
    /// O MCP está com --autoConnect (usa o Chrome já aberto).
    pub mcp_auto: bool,
    pub node: bool,
    /// Extensão Claude in Chrome instalada (opcional).
    pub extensao: bool,
    /// Conector da extensão com o Claude Code (criado pelo /chrome).
    pub conector: bool,
    /// Comando para ligar o MCP (para copiar).
    pub comando: String,
}

fn chrome() -> Option<(&'static str, &'static str, String)> {
    CHROMES.iter().find_map(|(bin, pasta)| {
        let o = Command::new(bin).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        o.status.success().then(|| (*bin, *pasta, String::from_utf8_lossy(&o.stdout).trim().to_owned()))
    })
}

/// "Google Chrome 158.0.8127.88" → 158
fn maior(versao: &str) -> Option<u32> {
    versao.split_whitespace().find(|p| p.chars().next().is_some_and(|c| c.is_ascii_digit()))?.split('.').next()?.parse().ok()
}

#[cfg(not(target_os = "macos"))]
fn dados(pasta: &str) -> PathBuf {
    home().join(".config").join(pasta)
}

#[cfg(target_os = "macos")]
fn dados(pasta: &str) -> PathBuf {
    home().join("Library/Application Support").join(pasta)
}

/// O Chrome grava a porta em DevToolsActivePort; o arquivo pode sobrar, então confere a porta.
fn depuracao(pasta: &str) -> bool {
    let Ok(s) = fs::read_to_string(dados(pasta).join("DevToolsActivePort")) else { return false };
    let Some(porta) = s.lines().next().and_then(|l| l.trim().parse::<u16>().ok()) else { return false };
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], porta)), Duration::from_millis(400)).is_ok()
}

fn mcp() -> (bool, bool) {
    let v: Value = fs::read_to_string(home().join(".claude.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let s = &v["mcpServers"][MCP_NOME];
    if s.is_null() {
        return (false, false);
    }
    let auto = s["args"].as_array().is_some_and(|a| a.iter().any(|x| x == "--autoConnect"));
    (true, auto)
}

fn extensao(pasta: &str) -> bool {
    let Ok(rd) = fs::read_dir(dados(pasta)) else { return false };
    rd.flatten().any(|p| p.path().join("Extensions").join(EXTENSAO).is_dir())
}

pub fn check() -> Check {
    let mut c = Check { comando: MCP_CMD.into(), ..Default::default() };
    let pasta = match chrome() {
        Some((bin, pasta, versao)) => {
            c.versao_ok = maior(&versao).is_some_and(|m| m >= VERSAO_MIN);
            c.chrome = Some(bin.into());
            c.versao = Some(versao);
            pasta
        }
        None => CHROMES[0].1,
    };
    c.aberto = PROCESSOS
        .iter()
        .any(|n| Command::new("pgrep").args(["-x", n]).stdout(Stdio::null()).status().is_ok_and(|s| s.success()));
    c.depuracao = depuracao(pasta);
    (c.mcp, c.mcp_auto) = mcp();
    c.node = crate::onboard::tem("npx");
    c.extensao = extensao(pasta);
    c.conector = dados(pasta).join("NativeMessagingHosts/com.anthropic.claude_code_browser_extension.json").is_file();
    c
}

/// Abre a tela da depuração remota no Chrome já aberto (é onde se liga).
pub fn abrir_depuracao() -> Result<(), String> {
    let (bin, _, _) = chrome().ok_or_else(|| tr("Chrome não encontrado"))?;
    abrir_no_chrome(bin, "chrome://inspect/#remote-debugging")
}

#[cfg(not(target_os = "macos"))]
fn abrir_no_chrome(bin: &str, url: &str) -> Result<(), String> {
    Command::new(bin)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// No Mac o executável de dentro do .app abriria outra instância: o `open -a` entrega a URL ao Chrome já aberto.
#[cfg(target_os = "macos")]
fn abrir_no_chrome(bin: &str, url: &str) -> Result<(), String> {
    let app = bin.split_once(".app/").map_or(bin.to_owned(), |(a, _)| format!("{a}.app"));
    Command::new("open")
        .args(["-a", &app, url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Liga o Chrome DevTools MCP no Claude Code (vale para todas as contas).
pub fn mcp_add() -> Result<(), String> {
    if mcp().0 {
        return Ok(());
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let o = crate::platform::output_timeout(Command::new(&shell).args(["-lic", &format!("{MCP_CMD} 2>&1")]), Duration::from_secs(60))
        .ok_or_else(|| tr("o claude não respondeu em 60 s"))?;
    if mcp().0 {
        return Ok(());
    }
    let saida = String::from_utf8_lossy(&o.stdout);
    let ultima = saida.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| tr("o claude não respondeu"));
    Err(trf("não deu para ligar: {ultima}", &[("ultima", &ultima)]))
}

// ---------- o Claude está usando o navegador? ----------

/// Ferramentas de navegador: (prefixo, caminho).
const FERRAMENTAS: &[(&str, &str)] = &[("mcp__chrome-devtools__", "devtools"), ("mcp__claude-in-chrome__", "extensao")];

/// Última ferramenta da sessão, quando é de navegador.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Uso {
    /// "devtools" | "extensao"
    pub via: &'static str,
    /// Nome da ferramenta sem o prefixo (ex.: "list_network_requests").
    pub acao: String,
}

/// Cache por arquivo: (tamanho lido, resultado).
static CACHE: parking_lot::Mutex<Option<std::collections::HashMap<String, (u64, Option<Uso>)>>> = parking_lot::Mutex::new(None);

/// A última ferramenta que o Claude chamou nesta sessão é de navegador?
/// Lê só o fim do arquivo da conversa, e só quando ele muda.
pub fn uso(session_id: &str) -> Option<Uso> {
    use std::io::{Read, Seek, SeekFrom};
    if session_id.is_empty() {
        return None;
    }
    let path = crate::context::transcript_status(session_id)?;
    let tam = fs::metadata(&path).ok()?.len();
    let chave = path.to_string_lossy().into_owned();
    if let Some((lido, r)) = CACHE.lock().get_or_insert_with(Default::default).get(&chave) {
        if *lido == tam {
            return r.clone();
        }
    }
    let inicio = tam.saturating_sub(256 * 1024);
    let mut texto = String::new();
    if let Ok(mut f) = fs::File::open(&path) {
        if f.seek(SeekFrom::Start(inicio)).is_ok() {
            let mut buf = vec![];
            let _ = f.take(tam - inicio).read_to_end(&mut buf);
            texto = String::from_utf8_lossy(&buf).into_owned();
        }
    }
    let r = ultima_ferramenta(&texto);
    let mut c = CACHE.lock();
    let c = c.get_or_insert_with(Default::default);
    if c.len() > 500 {
        c.clear();
    }
    c.insert(chave, (tam, r.clone()));
    r
}

/// De trás para frente: a primeira chamada de ferramenta encontrada decide.
fn ultima_ferramenta(texto: &str) -> Option<Uso> {
    for linha in texto.lines().rev() {
        if !linha.contains("\"tool_use\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(linha) else { continue };
        let Some(blocos) = v["message"]["content"].as_array() else { continue };
        if let Some(nome) = blocos.iter().rev().filter(|b| b["type"] == "tool_use").find_map(|b| b["name"].as_str()) {
            return FERRAMENTAS
                .iter()
                .find_map(|(prefixo, via)| nome.strip_prefix(prefixo).map(|acao| Uso { via, acao: acao.to_owned() }));
        }
    }
    None
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn versao_do_chrome() {
        assert_eq!(maior("Google Chrome 158.0.8127.88"), Some(158));
        assert_eq!(maior("Chromium 143.0.1 snap"), Some(143));
        assert_eq!(maior("sem versão"), None);
    }

    fn chamada(nome: &str) -> String {
        format!(r#"{{"message":{{"content":[{{"type":"tool_use","id":"t","name":"{nome}","input":{{}}}}]}}}}"#)
    }

    #[test]
    fn ultima_ferramenta_decide() {
        let rede = chamada("mcp__chrome-devtools__list_network_requests");
        assert_eq!(ultima_ferramenta(&rede), Some(Uso { via: "devtools", acao: "list_network_requests".into() }));
        let ext = chamada("mcp__claude-in-chrome__navigate");
        assert_eq!(ultima_ferramenta(&format!("{rede}\n{ext}\n")).map(|u| u.via), Some("extensao"));
        // Depois do navegador, o Claude foi editar um arquivo: não está mais navegando.
        assert_eq!(ultima_ferramenta(&format!("{rede}\n{}\n", chamada("Edit"))), None);
        assert_eq!(ultima_ferramenta(""), None);
    }
}

/// Manual: `cargo test --lib navegador::real -- --ignored --nocapture [COLISEU_SESSAO=<id>]`.
#[cfg(test)]
mod real {
    #[test]
    #[ignore]
    fn nesta_maquina() {
        let c = super::check();
        println!("{}", serde_json::to_string_pretty(&c).unwrap());
        if let Ok(s) = std::env::var("COLISEU_SESSAO") {
            println!("navegador em {s}: {:?}", super::uso(&s));
        }
    }
}
