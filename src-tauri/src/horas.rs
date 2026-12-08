use crate::{agents, chat, config, snapshot, tmux};
use chrono::{Local, TimeZone};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PASSO: Duration = Duration::from_secs(10);
const PAUSA_MS: i64 = 15 * 60 * 1000;

pub type Horas = BTreeMap<String, BTreeMap<String, u64>>;

static HORAS: LazyLock<Mutex<Horas>> = LazyLock::new(|| Mutex::new(carregar()));

fn arquivo() -> PathBuf {
    config::config_dir().join("horas.json")
}

fn arquivo_inicio() -> PathBuf {
    config::config_dir().join("horas-inicio")
}

fn arquivo_importado() -> PathBuf {
    config::config_dir().join("horas-importado")
}

fn carregar() -> Horas {
    fs::read_to_string(arquivo()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn gravar(h: &Horas) -> std::io::Result<()> {
    let path = arquivo();
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string(h)?)?;
    fs::rename(tmp, path)
}

fn agora_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn inicio_ms() -> i64 {
    if let Some(ms) = fs::read_to_string(arquivo_inicio()).ok().and_then(|s| s.trim().parse().ok()) {
        return ms;
    }
    let ms = agora_ms();
    if let Err(e) = fs::write(arquivo_inicio(), ms.to_string()) {
        eprintln!("[coliseu] início das horas não gravado: {e}");
    }
    ms
}

fn ocupados() -> HashSet<String> {
    let panes = tmux::panes();
    let agentes = agents::scan_panes(&panes);
    panes
        .keys()
        .filter_map(|s| {
            let id = s.strip_prefix("cs-")?;
            let c = chat::claude_info(id).or_else(|| agentes.get(s).cloned())?;
            (c.status == "busy" || c.subagents.iter().any(|a| !a.finished)).then(|| id.to_owned())
        })
        .collect()
}

fn somar(h: &mut Horas, grupos: &HashSet<String>, dia: &str, segundos: u64) {
    for g in grupos {
        *h.entry(g.clone()).or_default().entry(dia.to_owned()).or_default() += segundos;
    }
}

pub fn iniciar(cfg: Arc<Mutex<config::Config>>) {
    let inicio = inicio_ms();
    if !arquivo_importado().exists() {
        let cfg = cfg.clone();
        std::thread::spawn(move || importar(&cfg, inicio));
    }
    std::thread::spawn(move || {
        let mut antes = Instant::now();
        loop {
            std::thread::sleep(PASSO);
            let agora = Instant::now();
            let segundos = agora.duration_since(antes).min(PASSO * 2).as_secs_f64().round() as u64;
            antes = agora;
            let ocupados = ocupados();
            if ocupados.is_empty() {
                continue;
            }
            let grupos: HashSet<String> =
                cfg.lock().terminals.iter().filter(|t| ocupados.contains(&t.id)).map(|t| t.group_id.clone()).collect();
            if grupos.is_empty() {
                continue;
            }
            let dia = Local::now().format("%Y-%m-%d").to_string();
            let mut h = HORAS.lock();
            somar(&mut h, &grupos, &dia, segundos);
            if let Err(e) = gravar(&h) {
                eprintln!("[coliseu] horas não gravadas: {e}");
            }
        }
    });
}

pub fn todas() -> Horas {
    HORAS.lock().clone()
}

#[derive(Deserialize)]
struct Linha {
    #[serde(rename = "type")]
    tipo: String,
    timestamp: Option<String>,
    cwd: Option<String>,
    #[serde(default, rename = "isMeta")]
    meta: bool,
    message: Option<Mensagem>,
}

#[derive(Deserialize)]
struct Mensagem {
    content: Option<Value>,
}

struct Evento {
    t: i64,
    humano: bool,
    cwd: Option<String>,
}

fn tem_tool_result(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.iter().any(|x| x["type"] == "tool_result"))
}

fn ler_eventos(path: &Path, subagente: bool, out: &mut Vec<Evento>) {
    let Ok(f) = fs::File::open(path) else { return };
    for l in BufReader::new(f).lines().map_while(Result::ok) {
        if !(l.contains("\"type\":\"user\"") || l.contains("\"type\":\"assistant\"")) {
            continue;
        }
        let Ok(e) = serde_json::from_str::<Linha>(&l) else { continue };
        if e.tipo != "user" && e.tipo != "assistant" {
            continue;
        }
        let Some(t) = e.timestamp.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else {
            continue;
        };
        let humano = !subagente
            && e.tipo == "user"
            && !e.meta
            && !e.message.as_ref().and_then(|m| m.content.as_ref()).is_some_and(tem_tool_result);
        out.push(Evento { t: t.timestamp_millis(), humano, cwd: e.cwd });
    }
}

fn raiz(p: &str) -> String {
    let p = match p.strip_prefix('~') {
        Some(rest) => config::home().join(rest.trim_start_matches('/')).to_string_lossy().into_owned(),
        None => p.to_owned(),
    };
    p.trim_end_matches('/').to_owned()
}

fn grupo_da_pasta(raizes: &[(String, String)], cwd: &str) -> Option<String> {
    let c = format!("{}/", cwd.trim_end_matches('/'));
    raizes
        .iter()
        .filter(|(_, r)| r.len() > 1 && c.starts_with(&format!("{r}/")))
        .max_by_key(|(_, r)| r.len())
        .map(|(g, _)| g.clone())
}

fn intervalos(
    mut ev: Vec<Evento>,
    grupo_fixo: Option<&String>,
    raizes: &[(String, String)],
    ate: i64,
    out: &mut HashMap<String, Vec<(i64, i64)>>,
) {
    ev.sort_by_key(|e| e.t);
    let mut cwd: Option<&str> = None;
    for w in ev.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if let Some(c) = a.cwd.as_deref() {
            cwd = Some(c);
        }
        if b.humano || b.t - a.t > PAUSA_MS || a.t >= ate {
            continue;
        }
        let g = grupo_fixo.cloned().or_else(|| cwd.and_then(|c| grupo_da_pasta(raizes, c)));
        if let Some(g) = g {
            out.entry(g).or_default().push((a.t, b.t.min(ate)));
        }
    }
}

fn por_dia(mut iv: Vec<(i64, i64)>) -> BTreeMap<String, u64> {
    iv.sort_unstable();
    let mut uniao: Vec<(i64, i64)> = Vec::new();
    for (a, b) in iv {
        match uniao.last_mut() {
            Some(u) if a <= u.1 => u.1 = u.1.max(b),
            _ => uniao.push((a, b)),
        }
    }
    let mut ms: BTreeMap<String, i64> = BTreeMap::new();
    for (mut a, b) in uniao {
        while a < b {
            let Some(local) = Local.timestamp_millis_opt(a).single() else { break };
            let proximo = local
                .date_naive()
                .succ_opt()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .and_then(|d| Local.from_local_datetime(&d).earliest())
                .map(|d| d.timestamp_millis())
                .unwrap_or(b);
            let c = b.min(proximo.max(a + 1));
            *ms.entry(local.format("%Y-%m-%d").to_string()).or_default() += c - a;
            a = c;
        }
    }
    ms.into_iter().map(|(d, v)| (d, ((v + 500) / 1000) as u64)).filter(|(_, v)| *v > 0).collect()
}

fn jsonl(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect()
}

fn sessoes_dos_terminais() -> HashMap<String, String> {
    let mut m = snapshot::claude_sessions();
    for (s, c) in agents::scan_panes(&tmux::panes()) {
        if let Some(id) = s.strip_prefix("cs-") {
            m.insert(c.session_id, id.to_owned());
        }
    }
    m
}

fn calcular(cfg: &Mutex<config::Config>, inicio: i64) -> Horas {
    let (raizes, grupo_do_terminal) = {
        let c = cfg.lock();
        let raizes: Vec<(String, String)> = c
            .groups
            .iter()
            .flat_map(|g| {
                let pastas = if g.folders.is_empty() { vec![g.cwd.clone()] } else { g.folders.clone() };
                pastas.into_iter().map(|p| (g.id.clone(), raiz(&p)))
            })
            .collect();
        let termos: HashMap<String, String> = c.terminals.iter().map(|t| (t.id.clone(), t.group_id.clone())).collect();
        (raizes, termos)
    };
    let grupo_da_sessao: HashMap<String, String> = sessoes_dos_terminais()
        .into_iter()
        .filter_map(|(sid, tid)| Some((sid, grupo_do_terminal.get(&tid)?.clone())))
        .collect();

    let mut por_grupo: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    for home in agents::claude_homes() {
        for projeto in fs::read_dir(home.join("projects")).into_iter().flatten().flatten() {
            for arquivo in jsonl(&projeto.path()) {
                let Some(sid) = arquivo.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
                let mut ev = Vec::new();
                ler_eventos(&arquivo, false, &mut ev);
                for sub in jsonl(&projeto.path().join(&sid).join("subagents")) {
                    ler_eventos(&sub, true, &mut ev);
                }
                intervalos(ev, grupo_da_sessao.get(&sid), &raizes, inicio, &mut por_grupo);
            }
        }
    }

    por_grupo.into_iter().map(|(g, iv)| (g, por_dia(iv))).collect()
}

fn importar(cfg: &Mutex<config::Config>, inicio: i64) {
    let antigas = calcular(cfg, inicio);
    let mut h = HORAS.lock();
    for (g, dias) in antigas {
        for (dia, seg) in dias {
            *h.entry(g.clone()).or_default().entry(dia).or_default() += seg;
        }
    }
    if let Err(e) = gravar(&h).and_then(|_| fs::write(arquivo_importado(), inicio.to_string())) {
        eprintln!("[coliseu] horas antigas não importadas: {e}");
    }
}
