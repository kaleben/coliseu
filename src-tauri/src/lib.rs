mod accounts;
mod agents;
mod chat;
mod codex;
mod config;
mod context;
mod files;
mod midia;
mod gravacao;
mod notify;
mod navegador;
mod onboard;
mod plugins;
mod update;
mod vivo;
mod voz;
mod platform;
mod procinfo;
mod procs;
mod docker;
mod notes;
pub mod i18n;
mod prs;
mod pty;
mod push;
mod remote;
mod shell;
mod snapshot;
mod tmux;
mod vigia;
mod tls;

use crate::i18n::tr;
use config::{Config, Group, Terminal};
use parking_lot::Mutex;
use serde::Serialize;
use std::{collections::HashMap, sync::Arc};
use tauri::{
    ipc::{Channel, InvokeResponseBody},
    AppHandle, Emitter, Manager, State,
};

#[derive(Default)]
struct AppState {
    cfg: Arc<Mutex<Config>>,
    clients: pty::Clients,
}

type Res<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Muda a cada alteração de grupos/terminais/configurações (não de layout):
/// desktop e celular comparam para saber quando recarregar.
/// Para quem não recebe o AppHandle (ex.: settings_save, chamado também pelo acesso remoto).
static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// Ctrl+Shift+G de qualquer programa grava/para as etapas: registrado só com o
/// recurso "Gravar etapas" ligado; desligado, o atalho fica livre para outros programas.
fn atalho_gravar(app: &AppHandle, on: bool) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let gs = app.global_shortcut();
    let r = if on { gs.register("ctrl+shift+g") } else { gs.unregister("ctrl+shift+g") };
    if let Err(e) = r {
        eprintln!("[coliseu] atalho Ctrl+Shift+G ({}): {e}", if on { "registrar" } else { "liberar" });
    }
}

/// Ctrl+Alt+Espaço de qualquer programa liga/desliga o modo ao vivo: registrado só
/// com o recurso "Voz" ligado (docs/AO_VIVO_SPEC.md).
fn atalho_vivo(app: &AppHandle, on: bool) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let gs = app.global_shortcut();
    let r = if on { gs.register("ctrl+alt+space") } else { gs.unregister("ctrl+alt+space") };
    if let Err(e) = r {
        eprintln!("[coliseu] atalho Ctrl+Alt+Espaço ({}): {e}", if on { "registrar" } else { "liberar" });
    }
}

static CFG_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn persist(cfg: &Config) {
    if let Err(e) = config::save(cfg) {
        eprintln!("[coliseu] falha ao salvar config: {e}");
    }
    CFG_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
fn state_version() -> u64 {
    CFG_VERSION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Alinha a config com as sessões que realmente existem no tmux.
fn reconcile(cfg: &mut Config) {
    apply_group_accounts(cfg);
    // Sessões que sumiram (reboot): restaura a partir do snapshot, se houver.
    let before = tmux::list_sessions();
    for t in cfg.terminals.iter().filter(|t| !before.contains(&tmux::session_name(&t.id))) {
        if !snapshot::has_snapshot(&t.id) || accounts::set_term_account(&t.id, t.account.as_deref()).is_err() {
            continue;
        }
        let env = shell::term_env(&t.id);
        snapshot::restore(&t.id, &t.cwd, &env);
    }
    let live = tmux::list_sessions();
    cfg.terminals.retain(|t| live.contains(&tmux::session_name(&t.id)));
    // Sessões órfãs (ex.: criadas por outro cliente) entram no primeiro grupo.
    if let Some(first) = cfg.groups.first().map(|g| g.id.clone()) {
        let panes = tmux::panes();
        for s in live {
            let Some(id) = s.strip_prefix("cs-") else { continue };
            if id.starts_with(procs::PREFIX) || cfg.terminals.iter().any(|t| t.id == id) {
                continue;
            }
            let cwd = panes.get(&s).map(|p| p.path.clone()).unwrap_or_default();
            cfg.terminals.push(Terminal {
                id: id.into(),
                group_id: first.clone(),
                title: "recuperado".into(),
                cwd,
                account: None,
                created_at: now_ms(),
            });
        }
    }
    apply_group_accounts(cfg);
}

#[tauri::command]
fn state_get(st: State<AppState>) -> Config {
    let mut cfg = st.cfg.lock();
    let before = serde_json::to_string(&cfg.terminals).unwrap_or_default();
    reconcile(&mut cfg);
    let ids = cfg.terminals.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    let with_procs: Vec<String> = ids.iter().cloned().chain(cfg.procs.iter().map(|p| p.id.clone())).collect();
    accounts::prune_terms(&with_procs);
    snapshot::prune(&ids);
    // Só grava (e muda a versão) se algo mudou de fato.
    if serde_json::to_string(&cfg.terminals).unwrap_or_default() != before {
        persist(&cfg);
    }
    cfg.clone()
}

/// Leva a nova conta do grupo aos terminais dele que não foram fixados em outra
/// conta: os que seguem a global (`None`) e os que estavam na conta antiga do grupo.
/// Devolve `(id, conta)` dos terminais alterados.
fn retarget_group_terms(cfg: &mut Config, group_id: &str, old: Option<&str>, new: Option<&str>) -> Vec<(String, Option<String>)> {
    if old == new {
        return Vec::new();
    }
    let mut changed = Vec::new();
    for t in cfg.terminals.iter_mut().filter(|t| t.group_id == group_id) {
        let cur = t.account.as_deref();
        if cur != new && (cur.is_none() || cur == old) {
            t.account = new.map(str::to_owned);
            changed.push((t.id.clone(), t.account.clone()));
        }
    }
    changed
}

#[tauri::command]
fn group_upsert(st: State<AppState>, group: Group) -> Res<Config> {
    if group_allowed(&group).is_empty() && !accounts::list().is_empty() {
        return Err(tr("Escolha a conta deste projeto: cada projeto usa só a conta dele."));
    }
    let mut cfg = st.cfg.lock();
    let old = cfg.groups.iter().find(|g| g.id == group.id).map(|g| g.account.clone());
    let (gid, new) = (group.id.clone(), group.account.clone().filter(|a| !a.is_empty()));
    match cfg.groups.iter_mut().find(|g| g.id == group.id) {
        Some(g) => *g = group,
        None => cfg.groups.push(group),
    }
    // Só grupos já existentes: um grupo novo ainda não tem terminais.
    if let Some(old) = old {
        let before: HashMap<String, Option<String>> = cfg.terminals.iter().map(|t| (t.id.clone(), t.account.clone())).collect();
        let mut moved = retarget_group_terms(&mut cfg, &gid, old.as_deref(), new.as_deref());
        moved.extend(enforce_group_accounts(&mut cfg));
        if let Some(g) = cfg.groups.iter().find(|g| g.id == gid) {
            let account = group_default(g);
            for p in cfg.procs.iter().filter(|p| p.group_id == gid && accounts::term_account_path(&p.id).exists()) {
                if let Err(e) = accounts::set_term_account(&p.id, account.as_deref()) {
                    eprintln!("[coliseu] conta da janela {} não aplicada: {e}", p.id);
                }
            }
        }
        for (tid, account) in moved {
            // O `claude` já aberto no terminal continua com a conta antiga até ser reiniciado.
            if let Err(e) = accounts::set_term_account(&tid, account.as_deref()) {
                eprintln!("[coliseu] conta do terminal {tid} não aplicada: {e}");
                if let Some(t) = cfg.terminals.iter_mut().find(|t| t.id == tid) {
                    t.account = before.get(&tid).cloned().flatten();
                }
            }
        }
    }
    write_scopes(&cfg);
    persist(&cfg);
    Ok(cfg.clone())
}

#[tauri::command]
fn group_delete(st: State<AppState>, id: String) -> Res<Config> {
    let mut cfg = st.cfg.lock();
    if cfg.terminals.iter().any(|t| t.group_id == id) {
        return Err(tr("Feche os terminais do grupo antes de removê-lo."));
    }
    cfg.groups.retain(|g| g.id != id);
    for p in cfg.procs.iter().filter(|p| p.group_id == id) {
        procs::remove(&p.id);
        accounts::remove_term(&p.id);
    }
    cfg.procs.retain(|p| p.group_id != id);
    notes::remove(&id);
    write_scopes(&cfg);
    persist(&cfg);
    Ok(cfg.clone())
}

fn proc_by_id(st: &State<AppState>, id: &str) -> Res<config::Proc> {
    st.cfg.lock().procs.iter().find(|p| p.id == id).cloned().ok_or_else(|| tr("processo não encontrado"))
}

#[tauri::command]
fn procs_status(st: State<AppState>) -> HashMap<String, procs::ProcStatus> {
    let list = st.cfg.lock().procs.clone();
    procs::status(&list)
}

#[tauri::command]
fn proc_upsert(st: State<AppState>, mut proc: config::Proc) -> Res<Config> {
    if !proc.id.starts_with(procs::PREFIX) {
        proc.id = format!("{}{}", procs::PREFIX, &uuid::Uuid::new_v4().simple().to_string()[..8]);
    }
    let mut cfg = st.cfg.lock();
    if !cfg.groups.iter().any(|g| g.id == proc.group_id) {
        return Err(tr("grupo não encontrado"));
    }
    match cfg.procs.iter_mut().find(|p| p.id == proc.id) {
        Some(p) => *p = proc,
        None => cfg.procs.push(proc),
    }
    persist(&cfg);
    Ok(cfg.clone())
}

#[tauri::command]
fn proc_remove(st: State<AppState>, id: String) -> Config {
    procs::remove(&id);
    accounts::remove_term(&id);
    let mut cfg = st.cfg.lock();
    cfg.procs.retain(|p| p.id != id);
    persist(&cfg);
    cfg.clone()
}

#[tauri::command]
fn proc_start(st: State<AppState>, id: String) -> Res<()> {
    let p = proc_by_id(&st, &id)?;
    let account = st.cfg.lock().groups.iter().find(|g| g.id == p.group_id).ok_or_else(|| tr("grupo não encontrado"))?.clone();
    let account = group_default(&account);
    accounts::set_term_account(&p.id, account.as_deref()).map_err(err)?;
    procs::start(&p, &shell::term_env(&p.id)).map_err(err)
}

#[tauri::command]
fn proc_stop(id: String) {
    procs::stop(&id);
}

#[tauri::command]
fn proc_suggest(st: State<AppState>, group_id: String) -> Res<Vec<procs::Suggestion>> {
    let g = st.cfg.lock().groups.iter().find(|g| g.id == group_id).cloned().ok_or_else(|| tr("grupo não encontrado"))?;
    Ok(procs::suggest(&g))
}

#[tauri::command]
async fn docker_list(st: State<'_, AppState>) -> Result<docker::Docker, String> {
    let groups = st.cfg.lock().groups.clone();
    tauri::async_runtime::spawn_blocking(move || docker::list(&groups)).await.map_err(err)
}

#[tauri::command]
async fn docker_act(ids: Vec<String>, verb: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || docker::act(&ids, &verb)).await.map_err(err)?
}

#[tauri::command]
async fn docker_logs(id: String, project: Option<bool>, tail: Option<u32>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || docker::logs(&id, project.unwrap_or(false), tail.unwrap_or(300))).await.map_err(err)?
}

#[tauri::command]
fn docker_open() -> Res<()> {
    docker::open_desktop()
}

#[tauri::command]
fn set_lang(lang: String) {
    i18n::set_lang(&lang);
    shell::refresh();
}

#[tauri::command]
fn notes_get(group_id: String) -> Res<serde_json::Value> {
    notes::get(&group_id)
}

#[tauri::command]
fn notes_save(group_id: String, data: serde_json::Value) -> Res<()> {
    notes::save(&group_id, &data)
}

#[tauri::command]
fn clipboard_image(app: AppHandle) -> Res<Option<String>> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let Ok(img) = app.clipboard().read_image() else { return Ok(None) };
    let (w, h) = (img.width(), img.height());
    let buf = image::RgbaImage::from_raw(w, h, img.rgba().to_vec()).ok_or_else(|| tr("imagem inválida na área de transferência"))?;
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("coliseu").join("drops");
    std::fs::create_dir_all(&dir).map_err(err)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let path = dir.join(format!("imagem-{}.png", &id[..8]));
    buf.save(&path).map_err(err)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Comando que os terminais novos rodam ao abrir (`settings.ui.termStartup`).
fn startup_cmd(settings: &serde_json::Value) -> Option<String> {
    let ui = &settings["ui"];
    let cmd = match ui["termStartup"].as_str().unwrap_or("") {
        "custom" => ui["termStartupCustom"].as_str().unwrap_or("").trim(),
        other => other,
    };
    (!cmd.is_empty()).then(|| cmd.to_owned())
}

#[tauri::command]
fn term_create(
    st: State<AppState>,
    group_id: String,
    cwd: Option<String>,
    title: Option<String>,
    account: Option<String>,
    start: Option<bool>,
) -> Res<Terminal> {
    let mut cfg = st.cfg.lock();
    let group = cfg.groups.iter().find(|g| g.id == group_id).ok_or_else(|| tr("grupo não encontrado"))?.clone();
    let cwd = config::resolve_cwd(cwd.as_deref().unwrap_or(&group.cwd));
    let id = uuid::Uuid::new_v4().simple().to_string()[..10].to_owned();
    // Conta: explícita > padrão do grupo > global (ou a primeira liberada no grupo).
    let account = group_account(&group, account.or(group.account.clone()))?;
    accounts::set_term_account(&id, account.as_deref()).map_err(err)?;
    let env = shell::term_env(&id);
    tmux::new_session(&tmux::session_name(&id), &cwd, &env, None).map_err(err)?;
    // Digitado no shell (não como comando da sessão): ao sair do agente, o terminal continua.
    if let Some(cmd) = start.unwrap_or(false).then(|| startup_cmd(&cfg.settings)).flatten() {
        tmux::send_line(&tmux::session_name(&id), &cmd);
    }
    let n = cfg.terminals.iter().filter(|t| t.group_id == group_id).count() + 1;
    let term = Terminal {
        id,
        group_id: group.id.clone(),
        title: title.unwrap_or_else(|| format!("{} {}", group.name, n)),
        cwd,
        account,
        created_at: now_ms(),
    };
    cfg.terminals.push(term.clone());
    persist(&cfg);
    Ok(term)
}

#[tauri::command]
fn term_attach(
    app: AppHandle,
    st: State<AppState>,
    id: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Res<()> {
    if !tmux::has_session(&tmux::session_name(&id)) {
        return Err(tr("sessão não existe mais"));
    }
    let cfg = st.cfg.clone();
    let tid = id.clone();
    let sink: pty::Sink = Box::new(move |bytes| on_data.send(InvokeResponseBody::Raw(bytes)).is_ok());
    st.clients
        .attach(&id, &id, cols, rows, sink, move |session_gone| {
            if session_gone {
                accounts::remove_term(&tid);
                snapshot::remove(&tid);
                let mut c = cfg.lock();
                c.terminals.retain(|t| t.id != tid);
                persist(&c);
            }
            let _ = app.emit("term-exit", serde_json::json!({ "id": tid, "gone": session_gone }));
        })
        .map_err(err)
}

#[tauri::command]
fn term_input(st: State<AppState>, id: String, data: String) {
    st.clients.write(&id, data.as_bytes());
}

#[tauri::command]
fn term_resize(st: State<AppState>, id: String, cols: u16, rows: u16) {
    st.clients.resize(&id, cols.max(2), rows.max(1));
}

/// O aparelho que focou o terminal assume o tamanho dele.
#[tauri::command]
fn term_claim(id: String, cols: u16, rows: u16) {
    tmux::claim_size(&tmux::session_name(&id), cols, rows);
}

#[tauri::command]
fn term_detach(st: State<AppState>, id: String) {
    st.clients.detach(&id);
}

#[tauri::command]
fn term_kill(st: State<AppState>, id: String) -> Config {
    st.clients.detach_all_of(&id);
    tmux::kill_session(&tmux::session_name(&id));
    accounts::remove_term(&id);
    snapshot::remove(&id);
    let mut cfg = st.cfg.lock();
    cfg.terminals.retain(|t| t.id != id);
    persist(&cfg);
    cfg.clone()
}

#[tauri::command]
fn term_update(st: State<AppState>, id: String, title: Option<String>, group_id: Option<String>) -> Config {
    let mut cfg = st.cfg.lock();
    if let Some(t) = cfg.terminals.iter_mut().find(|t| t.id == id) {
        if let Some(title) = title {
            t.title = title;
        }
        if let Some(g) = group_id {
            t.group_id = g;
        }
    }
    persist(&cfg);
    cfg.clone()
}

#[tauri::command]
fn term_move(st: State<AppState>, id: String, group_id: String, before: Option<String>) -> Config {
    let mut cfg = st.cfg.lock();
    move_terminal(&mut cfg.terminals, &id, &group_id, before.as_deref());
    persist(&cfg);
    cfg.clone()
}

/// Tira o terminal `id` da lista e o põe no grupo `group_id`, antes de `before`
/// (ou depois do último terminal do grupo, se `before` não vier ou não existir).
fn move_terminal(terms: &mut Vec<Terminal>, id: &str, group_id: &str, before: Option<&str>) {
    let Some(i) = terms.iter().position(|t| t.id == id) else { return };
    let mut t = terms.remove(i);
    t.group_id = group_id.to_owned();
    let at = before
        .and_then(|b| terms.iter().position(|x| x.id == b))
        .or_else(|| terms.iter().rposition(|x| x.group_id == group_id).map(|p| p + 1))
        .unwrap_or(terms.len());
    terms.insert(at, t);
}

#[tauri::command]
fn layout_save(st: State<AppState>, layout: serde_json::Value) {
    let mut cfg = st.cfg.lock();
    cfg.layout = layout;
    // Layout é do desktop: grava sem mudar a versão (não força recarga no celular).
    if let Err(e) = config::save(&cfg) {
        eprintln!("[coliseu] falha ao salvar layout: {e}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountsState {
    accounts: Vec<accounts::Profile>,
    active: Option<String>,
}

#[tauri::command]
fn accounts_list() -> AccountsState {
    accounts::sync_mirror();
    AccountsState { accounts: accounts::list(), active: accounts::active_id() }
}

#[tauri::command]
fn account_switch(id: String) -> Res<AccountsState> {
    accounts::switch(&id).map_err(err)?;
    Ok(accounts_list())
}

#[tauri::command]
fn account_alias(id: String, alias: Option<String>) -> Res<AccountsState> {
    accounts::update_alias(&id, alias).map_err(err)?;
    Ok(accounts_list())
}

#[tauri::command]
async fn account_usage(st: State<'_, AppState>, id: String, force: Option<bool>) -> Result<accounts::Usage, String> {
    // Só renova token de conta que nenhum processo usa: não ativa e não fixada em terminal.
    let pinned = st.cfg.lock().terminals.iter().any(|t| t.account.as_deref() == Some(&id));
    let may_refresh = accounts::active_id().as_deref() != Some(&id) && !pinned && accounts::config_dir_of(&id).is_none();
    Ok(accounts::usage(&id, may_refresh, force.unwrap_or(false)).await)
}

#[tauri::command]
fn account_login_begin() -> accounts::LoginStart {
    accounts::login_begin()
}

#[tauri::command]
async fn account_login_finish(flow_id: String, code: String) -> Result<accounts::Profile, String> {
    accounts::login_finish(&flow_id, &code).await.map_err(err)
}

#[tauri::command]
fn account_remove(st: State<AppState>, id: String) -> Res<AccountsState> {
    accounts::remove(&id).map_err(err)?;
    // Terminais/grupos fixados nessa conta voltam a seguir a global.
    let mut cfg = st.cfg.lock();
    for t in cfg.terminals.iter_mut().filter(|t| t.account.as_deref() == Some(&id)) {
        t.account = None;
        let _ = accounts::set_term_account(&t.id, None);
    }
    for g in cfg.groups.iter_mut() {
        if g.account.as_deref() == Some(&id) {
            g.account = None;
        }
        g.accounts.retain(|a| a != &id);
    }
    persist(&cfg);
    drop(cfg);
    Ok(accounts_list())
}

fn group_allowed(group: &config::Group) -> Vec<String> {
    let list = if group.accounts.is_empty() { group.account.iter().cloned().collect() } else { group.accounts.clone() };
    list.into_iter().filter(|a| !a.is_empty()).collect()
}

fn group_default(group: &config::Group) -> Option<String> {
    let allowed = group_allowed(group);
    group.account.clone().filter(|a| allowed.contains(a)).or_else(|| allowed.first().cloned())
}

fn expand_home(p: &str) -> String {
    let p = match p.strip_prefix('~') {
        Some(rest) => config::home().join(rest.trim_start_matches('/')).to_string_lossy().into_owned(),
        None => p.to_owned(),
    };
    let t = p.trim_end_matches('/');
    if t.is_empty() { "/".into() } else { t.to_owned() }
}

fn scope_entries(cfg: &Config) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for g in &cfg.groups {
        let roots: Vec<&String> = if g.folders.is_empty() { vec![&g.cwd] } else { g.folders.iter().collect() };
        for acc in group_allowed(g) {
            for r in &roots {
                out.push((g.id.clone(), acc.clone(), expand_home(r)));
            }
        }
    }
    out
}

fn write_scopes(cfg: &Config) {
    shell::write_scopes(&scope_entries(cfg));
}

fn group_account(group: &config::Group, account: Option<String>) -> Res<Option<String>> {
    let account = account.filter(|a| !a.is_empty());
    let allowed = group_allowed(group);
    if allowed.is_empty() {
        return match account {
            Some(_) => Err(tr("essa conta não está liberada neste grupo")),
            None => Ok(None),
        };
    }
    match account {
        Some(a) if allowed.contains(&a) => Ok(Some(a)),
        Some(_) => Err(tr("essa conta não está liberada neste grupo")),
        None => Ok(group_default(group)),
    }
}

fn enforce_group_accounts(cfg: &mut Config) -> Vec<(String, Option<String>)> {
    let mut changed = Vec::new();
    for t in cfg.terminals.iter_mut() {
        let Some(g) = cfg.groups.iter().find(|g| g.id == t.group_id) else { continue };
        let allowed = group_allowed(g);
        let ok = match &t.account {
            Some(a) => allowed.contains(a),
            None => allowed.is_empty(),
        };
        if ok {
            continue;
        }
        t.account = group_default(g);
        changed.push((t.id.clone(), t.account.clone()));
    }
    changed
}

static ACCOUNTS_MIGRATED: std::sync::Once = std::sync::Once::new();

fn apply_group_accounts(cfg: &mut Config) {
    write_scopes(cfg);
    for (tid, account) in enforce_group_accounts(cfg) {
        if let Err(e) = accounts::set_term_account(&tid, account.as_deref()) {
            eprintln!("[coliseu] conta do terminal {tid} não aplicada: {e}");
        }
    }
    let mut all = false;
    ACCOUNTS_MIGRATED.call_once(|| all = true);
    if all {
        for p in cfg.procs.iter().filter(|p| accounts::term_account_path(&p.id).exists()) {
            let account = cfg.groups.iter().find(|g| g.id == p.group_id).and_then(group_default);
            if let Err(e) = accounts::set_term_account(&p.id, account.as_deref()) {
                eprintln!("[coliseu] conta da janela {} não aplicada: {e}", p.id);
            }
        }
    }
    for t in cfg.terminals.iter().filter(|t| all || !accounts::term_account_path(&t.id).exists()) {
        if let Err(e) = accounts::set_term_account(&t.id, t.account.as_deref()) {
            eprintln!("[coliseu] conta do terminal {} não aplicada: {e}", t.id);
        }
    }
}

#[tauri::command]
fn term_set_account(st: State<AppState>, id: String, account: Option<String>) -> Res<Config> {
    let mut cfg = st.cfg.lock();
    let t = cfg.terminals.iter().find(|t| t.id == id).ok_or_else(|| tr("terminal não encontrado"))?.clone();
    let group = cfg.groups.iter().find(|g| g.id == t.group_id).ok_or_else(|| tr("grupo não encontrado"))?;
    let account = group_account(group, account)?;
    accounts::set_term_account(&id, account.as_deref()).map_err(err)?;
    if let Some(t) = cfg.terminals.iter_mut().find(|t| t.id == id) {
        t.account = account;
    }
    persist(&cfg);
    Ok(cfg.clone())
}

#[tauri::command]
async fn codex_account(force: Option<bool>) -> codex::CodexAccount {
    codex::account_live(force.unwrap_or(false)).await
}

// ---------- Plugins (docs/PLUGINS_SPEC.md) ----------

#[tauri::command]
fn plugins_listar() -> Vec<plugins::PluginInfo> {
    plugins::listar()
}

#[tauri::command]
fn plugin_codigo(id: String) -> Res<String> {
    plugins::codigo(&id)
}

// ---------- Voz (docs/AO_VIVO_SPEC.md) ----------

#[tauri::command]
fn voz_estado() -> voz::Estado {
    voz::estado()
}

#[tauri::command]
async fn voz_catalogo() -> Res<Vec<voz::VozCatalogo>> {
    voz::catalogo().await
}

#[tauri::command]
async fn voz_instalar_motor(app: AppHandle) -> Res<()> {
    voz::instalar_motor(&app).await
}

#[tauri::command]
async fn voz_instalar(app: AppHandle, id: String) -> Res<()> {
    voz::instalar_voz(&app, &id).await
}

#[tauri::command]
async fn voz_adicionar(caminho: String) -> Res<String> {
    tauri::async_runtime::spawn_blocking(move || voz::adicionar_voz(std::path::Path::new(&caminho))).await.map_err(err)?
}

#[tauri::command]
fn voz_ficha(id: String) -> Res<String> {
    voz::ficha(&id)
}

#[tauri::command]
fn voz_remover(id: String) -> Res<()> {
    voz::remover_voz(&id)
}

#[tauri::command]
fn voz_remover_tudo() -> Res<()> {
    voz::remover_tudo()
}

#[tauri::command]
fn voz_falar(app: AppHandle, texto: String, voz: String, escala: f64, term: Option<String>) -> Res<()> {
    voz::falar(&app, &texto, &voz, escala, term)
}

#[tauri::command]
fn voz_parar() {
    voz::parar()
}

#[tauri::command]
async fn vivo_instalar_modelo(app: AppHandle) -> Res<()> {
    vivo::instalar_modelo(&app).await
}

#[tauri::command]
fn vivo_iniciar(app: AppHandle) -> Res<()> {
    vivo::iniciar(&app)
}

#[tauri::command]
fn vivo_ouvir(on: bool) {
    vivo::ouvir(on)
}

#[tauri::command]
fn vivo_parar() {
    vivo::parar();
    gravacao::limpar_vivo();
}

#[tauri::command]
async fn claude_passos(session_id: String) -> Res<vivo::Passos> {
    tauri::async_runtime::spawn_blocking(move || vivo::passos(&session_id)).await.map_err(err)
}

/// Janela flutuante do modo ao vivo (sempre por cima, sem bordas, sem foco ao abrir).
#[tauri::command]
fn vivo_janela(app: AppHandle, abrir: bool, x: Option<f64>, y: Option<f64>) -> Res<()> {
    const ROTULO: &str = "ao-vivo";
    if let Some(w) = app.get_webview_window(ROTULO) {
        if !abrir {
            let _ = w.close();
        }
        return Ok(());
    }
    if !abrir {
        return Ok(());
    }
    let (larg, alt) = (340.0, 262.0);
    // Sem posição salva: canto inferior direito do monitor onde está o mouse.
    let (px, py) = match (x, y) {
        (Some(x), Some(y)) => (x, y),
        _ => {
            let m = app
                .cursor_position()
                .ok()
                .and_then(|c| app.monitor_from_point(c.x, c.y).ok().flatten())
                .or_else(|| app.primary_monitor().ok().flatten());
            match m {
                Some(m) => {
                    let f = m.scale_factor();
                    let (mx, my) = (m.position().x as f64 / f, m.position().y as f64 / f);
                    let (mw, mh) = (m.size().width as f64 / f, m.size().height as f64 / f);
                    (mx + mw - larg - 24.0, my + mh - alt - 64.0)
                }
                None => (40.0, 40.0),
            }
        }
    };
    tauri::WebviewWindowBuilder::new(&app, ROTULO, tauri::WebviewUrl::App("vivo.html".into()))
        .title("Coliseu — ao vivo")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .inner_size(larg, alt)
        .position(px, py)
        // Transparente: o cartão (vivo.css) desenha os cantos arredondados.
        .transparent(true)
        .shadow(false)
        .build()
        .map(|_| ())
        .map_err(err)
}

/// Traz a janela principal para a frente no terminal `term` (botão "Abrir
/// terminal" da janela ao vivo: o clique nela já deu o foco ao app).
#[tauri::command]
fn janela_principal(app: AppHandle, term: String) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    let _ = app.emit("focus-term", term);
}

#[tauri::command]
async fn claude_ultima_resposta(session_id: String) -> Res<Option<String>> {
    tauri::async_runtime::spawn_blocking(move || voz::ultima_resposta(&session_id)).await.map_err(err)
}

#[tauri::command]
fn plugin_instalar_oficial(id: String) -> Res<()> {
    plugins::instalar_oficial(&id)
}

#[tauri::command]
fn plugin_ver_pasta(pasta: String) -> Res<plugins::Manifest> {
    plugins::ver_pasta(&pasta)
}

#[tauri::command]
fn plugin_instalar_pasta(pasta: String) -> Res<plugins::Manifest> {
    plugins::instalar_pasta(&pasta)
}

#[tauri::command]
fn plugin_remover(id: String) -> Res<()> {
    plugins::remover(&id)
}

#[tauri::command]
async fn plugin_http(id: String, url: String, opcoes: Option<plugins::HttpOpcoes>) -> Res<plugins::HttpResposta> {
    plugins::http(&id, &url, opcoes.unwrap_or_default()).await
}

#[tauri::command]
fn plugin_ler(id: String, caminho: String) -> Res<Option<String>> {
    plugins::ler(&id, &caminho)
}

#[tauri::command]
fn plugin_listar_pasta(id: String, caminho: String) -> Res<Vec<plugins::Entrada>> {
    plugins::listar_pasta(&id, &caminho)
}

#[tauri::command]
fn plugin_caminho(id: String, caminho: String) -> Res<String> {
    plugins::caminho(&id, &caminho)
}

#[tauri::command]
fn plugin_existe(id: String, caminho: String) -> Res<bool> {
    plugins::existe(&id, &caminho)
}

#[tauri::command]
fn plugin_criar_pasta(id: String, caminho: String) -> Res<()> {
    plugins::criar_pasta(&id, &caminho)
}

#[tauri::command]
fn plugin_remover_caminho(id: String, caminho: String) -> Res<()> {
    plugins::remover_caminho(&id, &caminho)
}

#[tauri::command]
fn plugin_instalado(id: String, cmd: String) -> Res<bool> {
    plugins::instalado(&id, &cmd)
}

#[tauri::command]
fn plugin_env(nome: String) -> Option<String> {
    std::env::var(nome).ok().filter(|v| !v.is_empty())
}

#[tauri::command]
fn prs_get(config: prs::PrConfig, force: Option<bool>) -> prs::PrState {
    prs::get(config, force.unwrap_or(false))
}

/// Conta logada no `gh` (para as configurações de PRs). None: sem gh ou sem login.
#[tauri::command]
async fn prs_whoami() -> Option<String> {
    tauri::async_runtime::spawn_blocking(prs::gh_user).await.ok().flatten()
}

#[tauri::command]
async fn prs_repo_groups(st: State<'_, AppState>) -> Result<HashMap<String, String>, String> {
    let groups = st.cfg.lock().groups.clone();
    tauri::async_runtime::spawn_blocking(move || prs::repo_groups(&groups)).await.map_err(err)
}

#[tauri::command]
async fn setup_check() -> onboard::Check {
    tauri::async_runtime::spawn_blocking(onboard::check).await.unwrap_or_default()
}

/// Pastas abertas no painel Arquivos: o painel recebe "fs-changed" quando o conteúdo muda.
#[tauri::command]
fn fs_watch(app: AppHandle, st: State<AppState>, dirs: Vec<String>) {
    let groups = st.cfg.lock().groups.clone();
    vigia::definir(&app, &groups, &dirs);
}

#[tauri::command]
fn fs_list(st: State<AppState>, path: String) -> Res<Vec<files::Entry>> {
    let groups = st.cfg.lock().groups.clone();
    files::list(&groups, &path)
}

#[tauri::command]
async fn fs_read(st: State<'_, AppState>, path: String) -> Res<files::FileContent> {
    let groups = st.cfg.lock().groups.clone();
    tauri::async_runtime::spawn_blocking(move || files::read(&groups, &path)).await.map_err(err)?
}

#[tauri::command]
async fn fs_write(st: State<'_, AppState>, path: String, text: String, mtime: Option<u64>) -> Res<u64> {
    let groups = st.cfg.lock().groups.clone();
    tauri::async_runtime::spawn_blocking(move || files::write(&groups, &path, &text, mtime)).await.map_err(err)?
}

#[tauri::command]
fn fs_open(st: State<AppState>, path: String) -> Res<()> {
    let groups = st.cfg.lock().groups.clone();
    let p = files::inside_groups(&groups, &path)?;
    tauri_plugin_opener::open_path(p, None::<&str>).map_err(err)
}

#[tauri::command]
fn fs_reveal(st: State<AppState>, path: String) -> Res<()> {
    let groups = st.cfg.lock().groups.clone();
    let p = files::inside_groups(&groups, &path)?;
    tauri_plugin_opener::reveal_item_in_dir(p).map_err(err)
}

#[tauri::command]
async fn gravacao_preparar(app: AppHandle, escolher: Option<bool>) -> Res<()> {
    gravacao::preparar(&app, escolher.unwrap_or(false))
}

/// Visão do modo ao vivo: print da área para a fala que vai ser enviada.
#[tauri::command]
async fn vivo_print(area: gravacao::Area) -> Res<gravacao::PrintVivo> {
    tauri::async_runtime::spawn_blocking(move || gravacao::print_vivo(area)).await.map_err(err)?
}

#[tauri::command]
fn gravacao_painel(monitor: usize) -> Res<gravacao::Painel> {
    gravacao::painel(monitor)
}

#[tauri::command]
async fn gravacao_fundo(monitor: usize) -> Res<tauri::ipc::Response> {
    let png = tauri::async_runtime::spawn_blocking(move || gravacao::fundo(monitor)).await.map_err(err)??;
    Ok(tauri::ipc::Response::new(png))
}

#[tauri::command]
fn gravacao_mostrar(app: AppHandle, monitor: usize) {
    gravacao::mostrar(&app, monitor)
}

#[tauri::command]
async fn gravacao_cancelar(app: AppHandle) {
    gravacao::cancelar(&app)
}

#[tauri::command]
async fn gravacao_iniciar(app: AppHandle, area: gravacao::Area) -> Res<gravacao::Estado> {
    gravacao::iniciar(app, area)
}

#[tauri::command]
async fn gravacao_parar(app: AppHandle) -> Res<gravacao::Resultado> {
    tauri::async_runtime::spawn_blocking(move || gravacao::parar(&app)).await.map_err(err)?
}

#[tauri::command]
fn gravacao_estado() -> gravacao::Estado {
    gravacao::estado()
}

#[tauri::command]
async fn update_check(app: AppHandle, fetch: bool) -> update::Info {
    update::check(app, fetch).await
}

#[tauri::command]
fn update_run(app: AppHandle) -> Res<()> {
    update::run(app)
}

#[tauri::command]
fn update_restart(app: AppHandle, st: State<AppState>) -> Res<()> {
    // O mesmo que fechar a janela: devolve o chat aos terminais e grava os snapshots.
    chat::return_all_to_terminals();
    let ids: Vec<String> = st.cfg.lock().terminals.iter().map(|t| t.id.clone()).collect();
    snapshot::snapshot_all(&ids, true);
    update::restart(&app)
}

#[tauri::command]
async fn navegador_check() -> navegador::Check {
    tauri::async_runtime::spawn_blocking(navegador::check).await.unwrap_or_default()
}

#[tauri::command]
fn navegador_abrir_depuracao() -> Res<()> {
    navegador::abrir_depuracao()
}

#[tauri::command]
async fn navegador_mcp_add() -> Res<()> {
    tauri::async_runtime::spawn_blocking(navegador::mcp_add).await.map_err(err)?
}

/// Plano B entre a extensão e o DevTools (`~/.claude/rules/coliseu-navegador.md`).
#[tauri::command]
fn navegador_regra(on: bool) -> Res<()> {
    if on {
        navegador::regra_instalar()
    } else {
        navegador::regra_remover()
    }
}

#[tauri::command]
async fn setup_projects() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(onboard::projects).await.unwrap_or_default()
}

#[tauri::command]
fn voice_set(on: bool) -> Res<()> {
    onboard::voice_set(on).map_err(err)
}

/// Arquivos soltos no app (arrastar e soltar). O que vem de pasta temporária
/// (miniatura do print do macOS, arrastar de outro app) é copiado para o cache,
/// porque o original some logo depois e o Claude ainda vai ler o arquivo.
#[tauri::command]
fn drop_files(paths: Vec<String>) -> Vec<String> {
    let tmp = std::env::temp_dir();
    let tmp = tmp.canonicalize().unwrap_or(tmp);
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("coliseu")
        .join("drops");
    paths
        .into_iter()
        .map(|p| {
            let src = std::path::Path::new(&p);
            let real = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
            let temporary = real.starts_with(&tmp)
                || p.contains("/TemporaryItems/")
                || p.contains("NSIRD_screencaptureui");
            if !temporary || !real.is_file() {
                return p;
            }
            let name = real.file_name().and_then(|n| n.to_str()).unwrap_or("arquivo");
            // Sem espaços nem caracteres especiais: o caminho vai colado no terminal.
            let safe: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' })
                .collect();
            let id = uuid::Uuid::new_v4().simple().to_string();
            let dest = dir.join(format!("{}-{}", &id[..8], safe));
            match std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(&real, &dest)) {
                Ok(_) => dest.to_string_lossy().into_owned(),
                Err(_) => p,
            }
        })
        .collect()
}

#[tauri::command]
fn remote_status(st: State<AppState>) -> remote::RemoteStatus {
    remote::status(&st.cfg.lock().remote)
}

#[tauri::command]
fn remote_set(app: AppHandle, st: State<AppState>, enabled: bool, port: Option<u16>) -> remote::RemoteStatus {
    let mut cfg = st.cfg.lock();
    cfg.remote.enabled = enabled;
    if let Some(p) = port.filter(|p| *p >= 1024) {
        cfg.remote.port = p;
    }
    if cfg.remote.token.is_empty() {
        cfg.remote.token = remote::new_token();
    }
    persist(&cfg);
    let rc = cfg.remote.clone();
    drop(cfg);
    remote::apply(&app, &rc);
    std::thread::sleep(std::time::Duration::from_millis(300)); // deixa o bind acontecer
    remote::status(&rc)
}

/// Gera um token novo: links/QR antigos (e celulares já conectados) deixam de funcionar.
#[tauri::command]
fn remote_new_token(app: AppHandle, st: State<AppState>) -> remote::RemoteStatus {
    let mut cfg = st.cfg.lock();
    cfg.remote.token = remote::new_token();
    persist(&cfg);
    let rc = cfg.remote.clone();
    drop(cfg);
    remote::apply(&app, &rc);
    std::thread::sleep(std::time::Duration::from_millis(300));
    remote::status(&rc)
}

// ---------- Modo chat ----------

#[tauri::command]
async fn chat_open(id: String) -> Result<chat::ChatState, String> {
    tauri::async_runtime::spawn_blocking(move || chat::open(&id)).await.map_err(err)?
}

#[tauri::command]
async fn chat_close(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || chat::close_to_terminal(&id)).await.map_err(err)?
}

#[tauri::command]
fn chat_send(id: String, text: String) -> Res<()> {
    chat::send(&id, &text)
}

#[tauri::command]
fn chat_respond(id: String, request_id: String, result: serde_json::Value) -> Res<()> {
    chat::respond(&id, &request_id, result)
}

#[tauri::command]
fn chat_interrupt(id: String) -> Res<()> {
    chat::interrupt(&id)
}

#[tauri::command]
fn chat_set_mode(id: String, mode: String) -> Res<()> {
    chat::set_mode(&id, &mode)
}

#[tauri::command]
async fn chat_history(id: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || chat::history(&id)).await.map_err(err)?
}

#[tauri::command]
fn chat_states() -> Vec<chat::ChatState> {
    chat::states()
}

#[tauri::command]
fn settings_save(st: State<AppState>, settings: serde_json::Value) {
    let mut cfg = st.cfg.lock();
    if term_shell(&cfg.settings) != term_shell(&settings) {
        tmux::set_shell(&term_shell(&settings));
    }
    // Recursos opcionais com efeito no backend (docs/RECURSOS_SPEC.md).
    navegador::set_ligado(config::recurso(&settings, "navegador"));
    let gravar = config::recurso(&settings, "gravar");
    if config::recurso(&cfg.settings, "gravar") != gravar {
        if let Some(app) = APP.get() {
            atalho_gravar(app, gravar);
        }
    }
    let voz = config::recurso_padrao(&settings, "voz", false);
    if config::recurso_padrao(&cfg.settings, "voz", false) != voz {
        if !voz {
            vivo::parar();
        }
        if let Some(app) = APP.get() {
            atalho_vivo(app, voz);
        }
    }
    cfg.settings = settings;
    persist(&cfg);
}

fn term_shell(settings: &serde_json::Value) -> String {
    settings["ui"]["termShell"].as_str().unwrap_or_default().to_owned()
}

#[tauri::command]
fn shells_list() -> Vec<String> {
    tmux::shells()
}

#[tauri::command]
fn notify(app: AppHandle, title: String, body: String, term_id: Option<String>, sound: bool, push: Option<bool>, desktop: Option<bool>) {
    if push.unwrap_or(false) {
        push::send_all(title.clone(), body.clone(), term_id.clone());
    }
    if desktop.unwrap_or(true) {
        notify::send(app, title, body, term_id, sound);
    }
}

// ---------- Push (notificações no celular) ----------

#[tauri::command]
fn push_key() -> Result<String, String> {
    push::public_key()
}

#[tauri::command]
fn push_subscribe(endpoint: String, p256dh: String, auth: String, label: String) -> Result<(), String> {
    push::subscribe(endpoint, p256dh, auth, label)
}

#[tauri::command]
fn push_unsubscribe(endpoint: String) -> Result<(), String> {
    push::unsubscribe(&endpoint)
}

#[tauri::command]
async fn push_test(endpoint: String) -> Result<(), String> {
    push::send_test(&endpoint).await
}

#[tauri::command]
fn push_devices() -> Vec<push::DeviceInfo> {
    push::device_list()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TermStatus {
    command: String,
    path: String,
    title: String,
    claude: Option<agents::ClaudeInfo>,
}

/// Status leve de cada terminal (comando em foreground, cwd, título OSC).
#[tauri::command]
async fn terms_status() -> HashMap<String, TermStatus> {
    tauri::async_runtime::spawn_blocking(|| {
        let panes = tmux::panes();
        let mut claude = agents::scan_panes(&panes);
        panes
            .into_iter()
            .filter_map(|(s, p)| {
                let id = s.strip_prefix("cs-")?.to_owned();
                // Terminal em modo chat: o estado vem do chat.
                let mut c = match chat::claude_info(&id) {
                    Some(mut ci) => {
                        ci.subagents = agents::subagents_of(&ci.session_id);
                        Some(ci)
                    }
                    None => claude.remove(&s),
                };
                // Contexto em uso (o chat já traz o dele).
                if let Some(ci) = c.as_mut().filter(|ci| ci.kind == "claude" && ci.context.is_none()) {
                    ci.context = crate::context::for_session(&ci.session_id);
                }
                if let Some(ci) = c.as_mut().filter(|ci| ci.kind == "claude" && navegador::ligado()) {
                    ci.navegador = navegador::uso(&ci.session_id);
                }
                Some((id, TermStatus { command: p.command, path: p.path, title: p.title, claude: c }))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    platform::ensure_utf8_locale();
    platform::adopt_login_path();
    let cfg = config::load();
    tmux::init(&term_shell(&cfg.settings));
    navegador::set_ligado(config::recurso(&cfg.settings, "navegador"));
    accounts::init();
    // Mantém ~/.claude/.credentials.json e o perfil ativo sincronizados.
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(20));
        accounts::sync_mirror();
    });
    let state = AppState { cfg: Arc::new(Mutex::new(cfg)), ..Default::default() };
    // Snapshots para restaurar após reboot (só grava terminais com atividade).
    let snap_cfg = state.cfg.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        let ids: Vec<String> = snap_cfg.lock().terminals.iter().map(|t| t.id.clone()).collect();
        snapshot::snapshot_all(&ids, false);
    });

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        // Imagens e vídeos do visualizador de arquivos (ver midia.rs). Lê em outra thread
        // para não travar a interface enquanto o vídeo carrega.
        .register_asynchronous_uri_scheme_protocol(midia::SCHEME, |ctx, req, responder| {
            let groups = ctx.app_handle().state::<AppState>().cfg.lock().groups.clone();
            let method = req.method().as_str().to_owned();
            let path = req.uri().path().to_owned();
            let range = req
                .headers()
                .get(tauri::http::header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(midia::serve(&groups, &method, &path, range.as_deref()));
            });
        })
        .setup(|app| {
            if let (Some(p), Some(w)) = (config::profile(), app.get_webview_window("main")) {
                let _ = w.set_title(&format!("Coliseu ({p})"));
            }
            chat::init(app.handle());
            std::thread::spawn(gravacao::limpar);
            std::thread::spawn(navegador::regra_garantir);
            // Ctrl+Shift+G de qualquer programa: grava/para as etapas (a interface decide o terminal).
            {
                use tauri_plugin_global_shortcut::ShortcutState;
                app.handle().plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(|app, atalho, ev| {
                            use tauri_plugin_global_shortcut::{Code, Modifiers};
                            if ev.state() != ShortcutState::Pressed {
                                return;
                            }
                            if atalho.matches(Modifiers::CONTROL | Modifiers::ALT, Code::Space) {
                                let _ = app.emit("vivo-atalho", ());
                            } else {
                                let _ = app.emit("gravacao-atalho", ());
                            }
                        })
                        .build(),
                )?;
                let _ = APP.set(app.handle().clone());
                if config::recurso(&app.state::<AppState>().cfg.lock().settings, "gravar") {
                    atalho_gravar(app.handle(), true);
                }
                if config::recurso_padrao(&app.state::<AppState>().cfg.lock().settings, "voz", false) {
                    atalho_vivo(app.handle(), true);
                }
            }
            // Acesso pelo celular, se estava ligado.
            let rc = app.state::<AppState>().cfg.lock().remote.clone();
            remote::apply(app.handle(), &rc);
            Ok(())
        })
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::CloseRequested { .. } = e {
                chat::return_all_to_terminals();
                let ids: Vec<String> = w.state::<AppState>().cfg.lock().terminals.iter().map(|t| t.id.clone()).collect();
                snapshot::snapshot_all(&ids, true);
            }
        })
        .invoke_handler(tauri::generate_handler![
            state_get,
            group_upsert,
            group_delete,
            term_create,
            term_attach,
            term_input,
            term_resize,
            term_detach,
            term_claim,
            term_kill,
            term_update,
            term_move,
            layout_save,
            settings_save,
            shells_list,
            procs_status,
            proc_upsert,
            proc_remove,
            proc_start,
            proc_stop,
            proc_suggest,
            clipboard_image,
            docker_list,
            docker_act,
            docker_logs,
            docker_open,
            notes_get,
            set_lang,
            notes_save,
            accounts_list,
            account_switch,
            account_alias,
            account_usage,
            term_set_account,
            account_login_begin,
            account_login_finish,
            account_remove,
            codex_account,
            plugins_listar,
            plugin_codigo,
            plugin_instalar_oficial,
            plugin_ver_pasta,
            plugin_instalar_pasta,
            plugin_remover,
            plugin_http,
            plugin_ler,
            plugin_listar_pasta,
            plugin_caminho,
            plugin_existe,
            plugin_criar_pasta,
            plugin_remover_caminho,
            plugin_instalado,
            plugin_env,
            voz_estado,
            voz_catalogo,
            voz_instalar_motor,
            voz_instalar,
            voz_adicionar,
            voz_ficha,
            voz_remover,
            voz_remover_tudo,
            voz_falar,
            voz_parar,
            claude_ultima_resposta,
            vivo_instalar_modelo,
            vivo_iniciar,
            vivo_ouvir,
            vivo_parar,
            claude_passos,
            vivo_janela,
            janela_principal,
            prs_get,
            prs_repo_groups,
            prs_whoami,
            state_version,
            remote_status,
            remote_set,
            remote_new_token,
            chat_open,
            chat_close,
            chat_send,
            chat_respond,
            chat_interrupt,
            chat_set_mode,
            chat_history,
            chat_states,
            push_key,
            push_subscribe,
            push_unsubscribe,
            push_test,
            push_devices,
            notify,
            terms_status,
            setup_check,
            setup_projects,
            voice_set,
            fs_list,
            fs_watch,
            fs_read,
            fs_write,
            fs_open,
            fs_reveal,
            update_check,
            navegador_check,
            navegador_abrir_depuracao,
            navegador_mcp_add,
            navegador_regra,
            gravacao_preparar,
            gravacao_painel,
            gravacao_fundo,
            gravacao_cancelar,
            gravacao_mostrar,
            gravacao_iniciar,
            gravacao_parar,
            gravacao_estado,
            vivo_print,
            update_run,
            update_restart,
            drop_files,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ordem(ts: &[Terminal]) -> Vec<String> {
        ts.iter().map(|t| format!("{}:{}", t.group_id, t.id)).collect()
    }

    #[test]
    fn mover_terminal_reordena_e_troca_de_grupo() {
        let base = || vec![term("a", "g1", None), term("b", "g1", None), term("c", "g1", None), term("x", "g2", None)];
        // Para cima, no mesmo grupo.
        let mut ts = base();
        move_terminal(&mut ts, "c", "g1", Some("a"));
        assert_eq!(ordem(&ts), ["g1:c", "g1:a", "g1:b", "g2:x"]);
        // Para o fim do grupo (before = None).
        let mut ts = base();
        move_terminal(&mut ts, "a", "g1", None);
        assert_eq!(ordem(&ts), ["g1:b", "g1:c", "g1:a", "g2:x"]);
        // Para outro grupo, antes de um terminal dele.
        let mut ts = base();
        move_terminal(&mut ts, "b", "g2", Some("x"));
        assert_eq!(ordem(&ts), ["g1:a", "g1:c", "g2:b", "g2:x"]);
        // Para um grupo vazio: vai para o fim da lista.
        let mut ts = base();
        move_terminal(&mut ts, "a", "g3", None);
        assert_eq!(ordem(&ts), ["g1:b", "g1:c", "g2:x", "g3:a"]);
        // `before` que não existe mais: fim do grupo.
        let mut ts = base();
        move_terminal(&mut ts, "x", "g1", Some("sumiu"));
        assert_eq!(ordem(&ts), ["g1:a", "g1:b", "g1:c", "g2:x"].map(|s| s.replace("g2:x", "g1:x")));
        // Terminal inexistente: nada muda.
        let mut ts = base();
        move_terminal(&mut ts, "nao-existe", "g1", None);
        assert_eq!(ordem(&ts), ordem(&base()));
    }

    fn term(id: &str, group: &str, account: Option<&str>) -> Terminal {
        Terminal {
            id: id.into(),
            group_id: group.into(),
            title: id.into(),
            cwd: "~/".into(),
            account: account.map(str::to_owned),
            created_at: 0,
        }
    }

    fn cfg_with(terms: Vec<Terminal>) -> Config {
        Config { terminals: terms, ..Default::default() }
    }

    fn account_of<'a>(cfg: &'a Config, id: &str) -> Option<&'a str> {
        cfg.terminals.iter().find(|t| t.id == id).and_then(|t| t.account.as_deref())
    }

    #[test]
    fn startup_cmd_from_settings() {
        use serde_json::json;
        assert_eq!(startup_cmd(&json!(null)), None);
        assert_eq!(startup_cmd(&json!({ "ui": { "termStartup": "" } })), None);
        assert_eq!(startup_cmd(&json!({ "ui": { "termStartup": "claude" } })).as_deref(), Some("claude"));
        assert_eq!(startup_cmd(&json!({ "ui": { "termStartup": "codex" } })).as_deref(), Some("codex"));
        let custom = json!({ "ui": { "termStartup": "custom", "termStartupCustom": " claude --continue " } });
        assert_eq!(startup_cmd(&custom).as_deref(), Some("claude --continue"));
        assert_eq!(startup_cmd(&json!({ "ui": { "termStartup": "custom", "termStartupCustom": "  " } })), None);
    }

    #[test]
    fn group_account_reaches_terms_following_global() {
        let mut cfg = cfg_with(vec![term("a", "g", None), term("b", "g", None), term("x", "outro", None)]);
        let changed = retarget_group_terms(&mut cfg, "g", None, Some("unimed"));
        assert_eq!(changed, vec![("a".to_owned(), Some("unimed".to_owned())), ("b".to_owned(), Some("unimed".to_owned()))]);
        assert_eq!(account_of(&cfg, "a"), Some("unimed"));
        assert_eq!(account_of(&cfg, "x"), None, "terminal de outro grupo não muda");
    }

    #[test]
    fn group_account_replaces_previous_group_default() {
        let mut cfg = cfg_with(vec![term("a", "g", Some("r2"))]);
        let changed = retarget_group_terms(&mut cfg, "g", Some("r2"), Some("unimed"));
        assert_eq!(changed.len(), 1);
        assert_eq!(account_of(&cfg, "a"), Some("unimed"));
    }

    #[test]
    fn terms_pinned_to_another_account_are_kept() {
        let mut cfg = cfg_with(vec![term("a", "g", Some("pessoal"))]);
        let changed = retarget_group_terms(&mut cfg, "g", Some("r2"), Some("unimed"));
        assert!(changed.is_empty());
        assert_eq!(account_of(&cfg, "a"), Some("pessoal"));
    }

    #[test]
    fn clearing_group_account_returns_terms_to_global() {
        let mut cfg = cfg_with(vec![term("a", "g", Some("unimed")), term("b", "g", None)]);
        let changed = retarget_group_terms(&mut cfg, "g", Some("unimed"), None);
        assert_eq!(changed, vec![("a".to_owned(), None)]);
        assert_eq!(account_of(&cfg, "a"), None);
    }

    #[test]
    fn unchanged_group_account_touches_nothing() {
        let mut cfg = cfg_with(vec![term("a", "g", None)]);
        assert!(retarget_group_terms(&mut cfg, "g", Some("unimed"), Some("unimed")).is_empty());
        assert_eq!(account_of(&cfg, "a"), None);
    }

    fn group(accounts: &[&str], default: Option<&str>) -> Group {
        Group {
            id: "g".into(),
            name: "g".into(),
            color: String::new(),
            cwd: "~/".into(),
            account: default.map(str::to_owned),
            accounts: accounts.iter().map(|a| a.to_string()).collect(),
            folders: Vec::new(),
        }
    }

    #[test]
    fn group_with_account_refuses_other_accounts_and_global() {
        let g = group(&[], Some("jfbr"));
        assert_eq!(group_account(&g, None).unwrap().as_deref(), Some("jfbr"));
        assert_eq!(group_account(&g, Some("jfbr".into())).unwrap().as_deref(), Some("jfbr"));
        assert!(group_account(&g, Some("b4you".into())).is_err());
    }

    #[test]
    fn group_without_account_has_no_claude() {
        let g = group(&[], None);
        assert_eq!(group_account(&g, None).unwrap(), None);
        assert!(group_account(&g, Some("b4you".into())).is_err());
    }

    #[test]
    fn scopes_use_folders_or_cwd() {
        let mut cfg = cfg_with(vec![]);
        let mut a = group(&[], Some("jfbr"));
        a.folders = vec!["/p/jfbr/app/".into()];
        let b = Group { id: "b".into(), cwd: "/p".into(), ..group(&[], Some("b4you")) };
        let c = Group { id: "c".into(), ..group(&[], None) };
        cfg.groups = vec![a, b, c];
        let e = |g: &str, a: &str, r: &str| (g.to_owned(), a.to_owned(), r.to_owned());
        assert_eq!(scope_entries(&cfg), vec![e("g", "jfbr", "/p/jfbr/app"), e("b", "b4you", "/p")]);
    }

    #[test]
    fn group_default_must_be_enabled() {
        let g = group(&["a", "b"], Some("x"));
        assert_eq!(group_account(&g, None).unwrap().as_deref(), Some("a"));
        assert_eq!(group_account(&g, None).unwrap(), group_default(&g));
    }

    #[test]
    fn terms_outside_group_accounts_are_moved() {
        let mut cfg = cfg_with(vec![term("a", "g", None), term("b", "g", Some("b4you")), term("c", "g", Some("jfbr")), term("x", "outro", None), term("y", "outro", Some("b4you"))]);
        cfg.groups = vec![group(&[], Some("jfbr")), Group { id: "outro".into(), ..group(&[], None) }];
        let changed = enforce_group_accounts(&mut cfg);
        assert_eq!(changed, vec![("a".to_owned(), Some("jfbr".to_owned())), ("b".to_owned(), Some("jfbr".to_owned())), ("y".to_owned(), None)]);
        assert_eq!(account_of(&cfg, "x"), None, "grupo sem conta fica sem Claude");
    }
}
