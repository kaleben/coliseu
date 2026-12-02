//! Atualização em dois modos (docs/UPDATE_SPEC.md):
//! - git: compilado a partir do código → pull + dependências + build.
//! - release: instalado por pacote (.deb, AppImage, .app) → baixa a versão
//!   assinada do GitHub Releases pelo plugin updater do Tauri.
use crate::i18n::tr;
use serde::Serialize;
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use tauri::{AppHandle, Emitter};

/// Commit de onde este executável foi compilado ("" fora de um clone git).
const BUILT: &str = env!("COLISEU_COMMIT");
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Versão encontrada no GitHub Releases, guardada entre a conferência e o "Atualizar".
static PENDING: Mutex<Option<tauri_plugin_updater::Update>> = Mutex::new(None);

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().map(PathBuf::from).unwrap_or_default()
}

/// Executável atual em …/release/<nome>: devolve (pasta target, nome).
fn exe() -> Option<(PathBuf, String)> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if dir.file_name()? != "release" {
        return None;
    }
    // No Linux, depois de recompilar, o link de /proc vira "coliseu (deleted)".
    let name = exe.file_name()?.to_string_lossy().trim_end_matches(" (deleted)").to_owned();
    Some((dir.parent()?.to_path_buf(), name))
}

fn git(args: &[&str]) -> Option<String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo())
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=15")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// "git" | "release" | "" (sem atualização: tauri dev, binário solto).
    pub mode: String,
    /// Commit curto (git) ou versão (release).
    pub current: String,
    /// Dá para conferir atualizações.
    pub supported: bool,
    /// Commit ou versão nova, se houver atualização.
    pub latest: Option<String>,
    /// Títulos dos commits novos (mais novo primeiro).
    pub changes: Vec<String>,
    /// Motivo para não atualizar sozinho (trabalho local que se perderia).
    pub blocked: Option<String>,
}

/// Compilado a partir de um clone git (o executável está no target do código).
fn git_mode() -> bool {
    !BUILT.is_empty() && !cfg!(debug_assertions) && exe().is_some() && repo().join(".git").exists()
}

pub async fn check(app: AppHandle, fetch: bool) -> Info {
    if git_mode() {
        return tauri::async_runtime::spawn_blocking(move || git_check(fetch)).await.unwrap_or_default();
    }
    let mut i = Info { current: app.package_info().version.to_string(), ..Default::default() };
    // Só pacotes instalados (deb, AppImage, app): é o tipo que diz o que baixar.
    if cfg!(debug_assertions) || tauri::utils::platform::bundle_type().is_none() {
        return i;
    }
    i.mode = "release".into();
    i.supported = true;
    if !fetch {
        return i;
    }
    use tauri_plugin_updater::UpdaterExt;
    let Ok(updater) = app.updater() else { return i };
    if let Ok(Some(u)) = updater.check().await {
        i.latest = Some(u.version.clone());
        i.changes = u
            .body
            .as_deref()
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().trim_start_matches(['-', '*', '•']).trim().to_owned())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .take(30)
            .collect();
        *PENDING.lock().unwrap() = Some(u);
    }
    i
}

fn git_check(fetch: bool) -> Info {
    let mut i = Info { current: BUILT.chars().take(7).collect(), ..Default::default() };
    if git(&["rev-parse", "--abbrev-ref", "@{u}"]).is_none() {
        return i;
    }
    i.mode = "git".into();
    i.supported = true;
    if fetch {
        let _ = git(&["-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=20", "fetch", "--quiet"]);
    }
    let Some(latest) = git(&["rev-parse", "@{u}"]) else { return i };
    // Só é atualização se o upstream vem depois do commit compilado.
    if latest == BUILT || git(&["merge-base", "--is-ancestor", BUILT, &latest]).is_none() {
        return i;
    }
    i.changes = git(&["log", "--no-merges", "--format=%s", &format!("{BUILT}..{latest}")])
        .map(|s| s.lines().take(30).map(str::to_owned).collect())
        .unwrap_or_default();
    if git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty()) {
        i.blocked = Some(tr("O código do Coliseu tem mudanças não commitadas. Atualize pelo terminal (git status)."));
    } else if git(&["merge-base", "--is-ancestor", "HEAD", &latest]).is_none() {
        i.blocked = Some(tr("O código local tem commits que não estão no GitHub. Atualize pelo terminal."));
    }
    i.latest = Some(latest);
    i
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// git: pull | deps | build — release: download | install — e ready | error
    pub stage: String,
    pub line: Option<String>,
    pub error: Option<String>,
}

/// PATH do shell de login interativo do usuário (é ele que acha pnpm, cargo, nvm).
fn user_path() -> String {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let own = std::env::var("PATH").unwrap_or_default();
    let found = Command::new(&shell)
        .args(["-lic", "printf '@@%s\\n' \"$PATH\""])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("@@").map(str::to_owned)))
        .unwrap_or_default();
    let cargo = crate::config::home().join(".cargo/bin");
    format!("{found}:{}:{own}", cargo.display())
}

fn finish(app: &AppHandle, r: Result<(), String>) {
    RUNNING.store(false, Ordering::SeqCst);
    let p = match r {
        Ok(()) => Progress { stage: "ready".into(), ..Default::default() },
        Err(e) => Progress { stage: "error".into(), error: Some(e), ..Default::default() },
    };
    let _ = app.emit("update-progress", p);
}

pub fn run(app: AppHandle) -> Result<(), String> {
    if git_mode() {
        let (target, _) = exe().ok_or_else(|| tr("executável não encontrado"))?;
        if RUNNING.swap(true, Ordering::SeqCst) {
            return Err(tr("a atualização já está rodando"));
        }
        std::thread::spawn(move || {
            let r = build(&app, &target);
            finish(&app, r);
        });
        return Ok(());
    }
    let u = PENDING.lock().unwrap().clone().ok_or_else(|| tr("procure a atualização de novo"))?;
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err(tr("a atualização já está rodando"));
    }
    tauri::async_runtime::spawn(async move {
        let emit = |app: &AppHandle, stage: &str, line: Option<String>| {
            let _ = app.emit("update-progress", Progress { stage: stage.into(), line, ..Default::default() });
        };
        emit(&app, "download", None);
        let (a1, a2) = (app.clone(), app.clone());
        let (mut got, mut shown) = (0u64, u64::MAX);
        let mb = |b: u64| format!("{:.1}", b as f64 / 1_048_576.0).replace('.', ",");
        let r = u
            .download_and_install(
                move |chunk, total| {
                    got += chunk as u64;
                    // Uma linha por MB, para não inundar a interface.
                    if got >> 20 != shown {
                        shown = got >> 20;
                        let of = total.map(|t| format!(" de {} MB", mb(t))).unwrap_or_default();
                        emit(&a1, "download", Some(format!("{} MB{of}", mb(got))));
                    }
                },
                move || emit(&a2, "install", None),
            )
            .await
            .map_err(|e| e.to_string());
        finish(&app, r);
    });
    Ok(())
}

fn build(app: &AppHandle, target: &std::path::Path) -> Result<(), String> {
    let script = r#"set -e
echo "@@stage pull"; git pull --ff-only
echo "@@stage deps"; pnpm install --frozen-lockfile
if [ -f sidecar/package.json ]; then pnpm --dir sidecar install --frozen-lockfile; fi
echo "@@stage build"; pnpm tauri build --no-bundle"#;
    let mut child = Command::new("bash")
        .args(["-c", &format!("{{\n{script}\n}} 2>&1")])
        .current_dir(repo())
        .env("PATH", user_path())
        .env("CARGO_TARGET_DIR", target)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=15")
        .env("CI", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut log = std::fs::File::create(crate::config::config_dir().join("update.log")).ok();
    let mut tail: std::collections::VecDeque<String> = Default::default();
    let mut stage = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        if let Some(s) = line.strip_prefix("@@stage ") {
            stage = s.to_owned();
            let _ = app.emit("update-progress", Progress { stage: stage.clone(), ..Default::default() });
            continue;
        }
        let clean = line.trim();
        if clean.is_empty() {
            continue;
        }
        tail.push_back(clean.to_owned());
        if tail.len() > 40 {
            tail.pop_front();
        }
        let _ = app.emit("update-progress", Progress { stage: stage.clone(), line: Some(clean.chars().take(160).collect()), ..Default::default() });
    }
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(tail.into_iter().collect::<Vec<_>>().join("\n"))
    }
}

const RELAUNCH: &str = r#"for f in /proc/$$/fd/*; do n=${f##*/}; [ "$n" -gt 2 ] 2>/dev/null && eval "exec $n>&-"; done 2>/dev/null; sleep 2; exec "$0""#;

/// Abre o executável novo (depois que este fechar e liberar a porta do celular).
pub fn restart(app: &AppHandle) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    // AppImage: o executável roda de uma montagem temporária; o arquivo é $APPIMAGE.
    let bin = match std::env::var_os("APPIMAGE") {
        Some(a) => PathBuf::from(a),
        None => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            // No Linux, depois de trocar o arquivo, o link de /proc vira "coliseu (deleted)".
            PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"))
        }
    };
    Command::new("bash")
        // Fecha o que herdou deste processo (no AppImage, o pipe do runtime antigo:
        // aberto, ele não desmonta e fica um processo sobrando a cada atualização).
        .args(["-c", RELAUNCH, &bin.to_string_lossy()])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}
