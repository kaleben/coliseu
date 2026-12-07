//! Contas do Claude.
//!
//! Layout em ~/.local/share/coliseu:
//!   profiles/<id>/.credentials.json   ← ÚNICO arquivo vivo de cada conta
//!   profiles/<id>/profile.json        ← label, plano, oauthAccount
//!   current  → profiles/<ativo>        (symlink de diretório)
//!   term/<termId> → current | profiles/<id>
//!
//! O Claude lê as credenciais de $CLAUDE_SECURESTORAGE_CONFIG_DIR (se definido).
//! Ele recusa um *arquivo* symlink, mas aceita um *diretório* symlink —
//! por isso trocar de conta é só reapontar o link.
//!
//! ~/.claude/.credentials.json vira um espelho da conta ativa (para processos que
//! não têm a variável), sincronizado "o mais novo vence" pelo expiresAt.
//!
//! macOS: o Claude não usa o arquivo, usa o Keychain. Sem a variável, o item
//! "Claude Code-credentials"; com ela, "Claude Code-credentials-<8 hex do sha256
//! do caminho>" (testado em 26/11/2026). Cada terminal ganha o próprio item, com
//! as credenciais da conta para onde o link dele aponta, e `sync_terms` mantém
//! item e perfil iguais ("o mais novo vence"). O link term/<termId> continua
//! sendo o registro de qual conta o terminal usa.
//!
//! Token mais novo de um terminal só vai para o perfil depois de conferido
//! (`/api/oauth/profile`) que é da mesma conta: um `/login` com outra conta no
//! terminal não troca a conta do perfil (`term_sync_action`).

use crate::i18n::{tr, trf};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    os::unix::fs::{symlink, PermissionsExt},
    process::{Command, Stdio},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::config::home;

pub const ENV_VAR: &str = "CLAUDE_SECURESTORAGE_CONFIG_DIR";
const CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";

/// Variáveis de ambiente de conta para o terminal (ou chat) `term_id`.
pub fn term_env(term_id: &str) -> Vec<(String, String)> {
    let target = term_target(term_id);
    if let Some(dir) = target.as_deref().and_then(config_dir_of) {
        return vec![(CONFIG_DIR_VAR.to_owned(), dir.to_string_lossy().into_owned())];
    }
    let mut env = vec![(ENV_VAR.to_owned(), term_link_path(term_id).to_string_lossy().into_owned())];
    // Conta diferente da global: o token vem do item do terminal, mas e-mail/org
    // (/status, conectores) vêm do .claude.json — que precisa ser o da conta.
    // Só no macOS por enquanto.
    if let Some(pid) = target.filter(|id| KEYCHAIN && Some(id) != active_id().as_ref()) {
        match overlay_home(&pid) {
            Ok(Some(dir)) => env.push((CONFIG_DIR_VAR.to_owned(), dir.to_string_lossy().into_owned())),
            Ok(None) => {}
            Err(e) => eprintln!("[coliseu] pasta da conta {pid} falhou: {e}"),
        }
    }
    env
}
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CREDS: &str = ".credentials.json";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub account_uuid: Option<String>,
    #[serde(default)]
    pub org_name: Option<String>,
    /// Bloco `oauthAccount` gravado em ~/.claude.json na troca (para /status mostrar o e-mail certo).
    #[serde(default)]
    pub oauth_account: Value,
    #[serde(default)]
    pub config_dir: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub percent: f64,
    pub resets_at: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelWindow {
    pub model: String,
    pub span: String,
    pub window: Window,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
    #[serde(default)]
    pub models: Vec<ModelWindow>,
    pub error: Option<String>,
    /// Quando os números (five_hour/seven_day) foram obtidos.
    pub fetched_at: u64,
    /// true = números vindos do cache (a consulta nova falhou ou ainda não é hora).
    #[serde(default)]
    pub stale: bool,
    /// true = o token guardado no perfil é de outra conta (os números seriam da outra).
    #[serde(skip)]
    pub wrong_account: bool,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn base() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| home().join(".local/share")).join("coliseu")
}
fn profiles_dir() -> PathBuf {
    base().join("profiles")
}
pub fn current_link() -> PathBuf {
    base().join("current")
}
fn term_dir() -> PathBuf {
    match crate::config::profile() {
        Some(p) => base().join(format!("term-{p}")),
        None => base().join("term"),
    }
}
fn profile_dir(id: &str) -> PathBuf {
    profiles_dir().join(id)
}
fn claude_creds() -> PathBuf {
    home().join(".claude").join(CREDS)
}
fn claude_json() -> PathBuf {
    home().join(".claude.json")
}

// ---------- Keychain (macOS) ----------

const KEYCHAIN: bool = cfg!(target_os = "macos");
const KC_SERVICE: &str = "Claude Code-credentials";
const KC_LINE_MAX: usize = 4000;

/// Item que o Claude procura quando $CLAUDE_SECURESTORAGE_CONFIG_DIR = `dir`.
fn kc_service_for(dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(dir.to_string_lossy().as_bytes());
    let hex: String = h.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{KC_SERVICE}-{hex}")
}

fn security(args: &[&str]) -> Option<std::process::Output> {
    Command::new("/usr/bin/security").args(args).stdin(Stdio::null()).output().ok()
}

fn kc_read(service: &str) -> Option<Value> {
    let out = security(&["find-generic-password", "-s", service, "-w"]).filter(|o| o.status.success())?;
    let txt = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if let Ok(v) = serde_json::from_str(&txt) {
        return Some(v);
    }
    // Com bytes fora do ASCII o `security -w` mostra o valor em hexadecimal.
    let bytes: Option<Vec<u8>> = (0..txt.len())
        .step_by(2)
        .map(|i| txt.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
        .collect();
    serde_json::from_slice(&bytes?).ok()
}

/// Conta (acct) do item, se já existe: atualizar com outra conta criaria um item duplicado.
fn kc_account(service: &str) -> String {
    security(&["find-generic-password", "-s", service])
        .filter(|o| o.status.success())
        .and_then(|o| {
            let txt = String::from_utf8_lossy(&o.stdout).into_owned();
            let rest = txt.split("\"acct\"<blob>=\"").nth(1)?;
            Some(rest.split('"').next()?.to_owned())
        })
        .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| home().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
}

/// Grava pelo modo interativo do `security` (o segredo não aparece na lista de processos).
fn kc_write(service: &str, v: &Value) -> anyhow::Result<()> {
    let hex: String = serde_json::to_vec(v)?.iter().map(|b| format!("{b:02x}")).collect();
    let acct = kc_account(service);
    let line = format!("add-generic-password -U -a \"{acct}\" -s \"{service}\" -X \"{hex}\"");
    if line.len() < KC_LINE_MAX {
        let mut child = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        {
            let mut stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("{}", tr("security sem stdin")))?;
            writeln!(stdin, "{line}")?;
        }
        child.wait()?;
    } else {
        security(&["add-generic-password", "-U", "-a", &acct, "-s", service, "-X", &hex]);
    }
    if kc_read(service).as_ref() != Some(v) {
        anyhow::bail!("{}", trf("não consegui gravar no Keychain ({service})", &[("service", &service)]));
    }
    Ok(())
}

fn kc_delete(service: &str) {
    let _ = security(&["delete-generic-password", "-s", service]);
}

/// Credenciais que o Claude usa sem a variável (Keychain no macOS, arquivo no Linux).
fn global_creds() -> Option<Value> {
    if KEYCHAIN {
        kc_read(KC_SERVICE)
    } else {
        read_json(&claude_creds())
    }
}

fn write_global_creds(v: &Value) -> anyhow::Result<()> {
    if KEYCHAIN {
        kc_write(KC_SERVICE, v)
    } else {
        write_secret(&claude_creds(), v)
    }
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

/// Escrita atômica com permissão 600.
fn write_secret(p: &Path, v: &Value) -> anyhow::Result<()> {
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(v)?)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, p)?;
    Ok(())
}

/// Troca um symlink de forma atômica.
fn relink(target: &Path, link: &Path) -> anyhow::Result<()> {
    let tmp = link.with_extension(format!("tmp{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    symlink(target, &tmp)?;
    fs::rename(&tmp, link)?;
    Ok(())
}

fn expires_at(creds: &Value) -> u64 {
    creds["claudeAiOauth"]["expiresAt"].as_u64().unwrap_or(0)
}

// ---------- Perfis ----------

pub fn list() -> Vec<Profile> {
    let mut v: Vec<Profile> = fs::read_dir(profiles_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| serde_json::from_value(read_json(&e.path().join("profile.json"))?).ok())
        .collect();
    v.sort_by(|a, b| a.label.cmp(&b.label));
    v
}

pub fn active_id() -> Option<String> {
    fs::read_link(current_link()).ok()?.file_name()?.to_str().map(str::to_owned)
}

fn profile_from_oauth(id: &str, oauth: &Value, creds: &Value) -> Profile {
    let plan = creds["claudeAiOauth"]["subscriptionType"].as_str().map(|s| {
        let mut c = s.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    });
    Profile {
        id: id.into(),
        label: oauth["emailAddress"].as_str().unwrap_or(id).into(),
        alias: None,
        plan,
        account_uuid: oauth["accountUuid"].as_str().map(str::to_owned),
        org_name: oauth["organizationName"].as_str().map(str::to_owned),
        oauth_account: oauth.clone(),
        config_dir: None,
    }
}

fn save_profile(p: &Profile, creds: &Value) -> anyhow::Result<()> {
    let d = profile_dir(&p.id);
    fs::create_dir_all(&d)?;
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700))?;
    write_secret(&d.join(CREDS), creds)?;
    fs::write(d.join("profile.json"), serde_json::to_vec_pretty(p)?)?;
    Ok(())
}

pub fn update_alias(id: &str, alias: Option<String>) -> anyhow::Result<()> {
    let path = profile_dir(id).join("profile.json");
    let mut p: Profile = serde_json::from_value(read_json(&path).ok_or_else(|| anyhow::anyhow!("{}", tr("perfil não encontrado")))?)?;
    p.alias = alias.filter(|a| !a.trim().is_empty());
    fs::write(path, serde_json::to_vec_pretty(&p)?)?;
    Ok(())
}

fn same_identity(a: &Value, b: &Value) -> bool {
    let (Some(ua), Some(ub)) = (a["accountUuid"].as_str(), b["accountUuid"].as_str()) else { return false };
    ua == ub
        && match (a["organizationUuid"].as_str(), b["organizationUuid"].as_str()) {
            (Some(oa), Some(ob)) => oa == ob,
            _ => true,
        }
}

/// Primeiro uso: importa a conta logada no ~/.claude e, se existirem, os perfis
/// do Tokaware (outro gerenciador de contas do Claude), uma única vez.
fn import() -> anyhow::Result<()> {
    let global_oauth = read_json(&claude_json()).map(|v| v["oauthAccount"].clone()).unwrap_or(Value::Null);
    let global_uuid = global_oauth["accountUuid"].as_str().map(str::to_owned);
    let global_creds = global_creds();

    let tokaware = home().join(".local/share/tokaware/data/cli-profiles/claude");
    let mut imported_global = false;
    for e in fs::read_dir(&tokaware).into_iter().flatten().flatten() {
        let d = e.path();
        let (Some(creds), Some(cj)) = (read_json(&d.join(CREDS)), read_json(&d.join(".claude.json"))) else { continue };
        let oauth = cj["oauthAccount"].clone();
        let id = e.file_name().to_string_lossy().into_owned();
        let is_global = same_identity(&oauth, &global_oauth);
        // A conta ativa: o ~/.claude tem o token mais recente.
        let creds = match (&global_creds, is_global) {
            (Some(g), true) if expires_at(g) >= expires_at(&creds) => g.clone(),
            _ => creds,
        };
        imported_global |= is_global;
        save_profile(&profile_from_oauth(&id, &oauth, &creds), &creds)?;
    }
    if !imported_global {
        if let (Some(creds), Some(uuid)) = (&global_creds, &global_uuid) {
            let id = uuid.chars().take(12).collect::<String>();
            save_profile(&profile_from_oauth(&id, &global_oauth, creds), creds)?;
        }
    }
    Ok(())
}

pub fn init() {
    let _ = fs::create_dir_all(term_dir());
    // Logins pendentes abandonados.
    for e in fs::read_dir(profiles_dir()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("new-") && !e.path().join(CREDS).exists() {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    if list().is_empty() {
        if let Err(e) = import() {
            eprintln!("[coliseu] import de contas falhou: {e}");
        }
    }
    if active_id().filter(|id| profile_dir(id).is_dir()).is_none() {
        // Aponta `current` para a conta logada no ~/.claude (ou a primeira).
        let global = read_json(&claude_json()).map(|v| v["oauthAccount"].clone()).unwrap_or(Value::Null);
        let all = list();
        let pick = all.iter().find(|p| same_identity(&p.oauth_account, &global)).or(all.first());
        if let Some(p) = pick {
            let _ = relink(&profile_dir(&p.id), &current_link());
        }
    }
    sync_mirror();
}

// ---------- Adicionar / remover ----------

// Login OAuth "manual" (o mesmo do `claude auth login`): abre a URL no navegador,
// o usuário autoriza, a página mostra um código `code#state` que é colado no app.
const AUTHORIZE_URL: &str = "https://claude.com/cai/oauth/authorize";
const MANUAL_REDIRECT_URL: &str = "https://platform.claude.com/oauth/code/callback";
const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const SCOPES: &[&str] = &[
    "user:profile",
    "user:inference",
    "user:sessions:claude_code",
    "user:mcp_servers",
    "user:file_upload",
    "user:plugins",
    "user:privacy_consents:write",
];

struct Flow {
    verifier: String,
    state: String,
    created: u64,
}

static FLOWS: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, Flow>>> =
    std::sync::LazyLock::new(Default::default);

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_b64(n_uuids: usize) -> String {
    let bytes: Vec<u8> = (0..n_uuids).flat_map(|_| *uuid::Uuid::new_v4().as_bytes()).collect();
    b64url(&bytes)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginStart {
    pub flow_id: String,
    pub url: String,
}

/// Gera PKCE + state e devolve a URL de autorização.
pub fn login_begin() -> LoginStart {
    use sha2::{Digest, Sha256};
    let verifier = random_b64(2); // 32 bytes aleatórios
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let state = random_b64(2);
    let flow_id = random_b64(1);
    let mut u = reqwest::Url::parse(AUTHORIZE_URL).expect("url válida");
    u.query_pairs_mut()
        .append_pair("code", "true")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", MANUAL_REDIRECT_URL)
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state);
    let mut flows = FLOWS.lock();
    flows.retain(|_, f| now_ms() - f.created < 30 * 60_000);
    flows.insert(flow_id.clone(), Flow { verifier, state, created: now_ms() });
    LoginStart { flow_id, url: u.to_string() }
}

fn plan_from_profile(p: &Value) -> Option<String> {
    let org_type = p["organization"]["organization_type"].as_str().unwrap_or_default();
    let plan = if org_type.contains("enterprise") {
        "enterprise"
    } else if org_type.contains("team") {
        "team"
    } else if p["account"]["has_claude_max"].as_bool() == Some(true) {
        "max"
    } else if p["account"]["has_claude_pro"].as_bool() == Some(true) {
        "pro"
    } else {
        return None;
    };
    Some(plan.into())
}

/// Troca o código colado pelos tokens, busca o perfil da conta e salva.
pub async fn login_finish(flow_id: &str, pasted: &str) -> anyhow::Result<Profile> {
    let pasted = pasted.trim();
    let (code, pasted_state) = match pasted.split_once('#') {
        Some((c, s)) => (c.trim(), Some(s.trim())),
        None => (pasted, None),
    };
    if code.is_empty() {
        anyhow::bail!("{}", tr("cole o código mostrado na página após autorizar"));
    }
    let (verifier, state) = {
        let flows = FLOWS.lock();
        let f = flows.get(flow_id).ok_or_else(|| anyhow::anyhow!("{}", tr("login expirado — clique em “Abrir login” de novo")))?;
        (f.verifier.clone(), f.state.clone())
    };
    if pasted_state.is_some_and(|s| s != state) {
        anyhow::bail!("{}", tr("esse código é de outro login — abra o login de novo e cole o código novo"));
    }

    let http = reqwest::Client::new();
    let resp = http
        .post(TOKEN_URL)
        .json(&serde_json::json!({
            "grant_type": "authorization_code",
            "code": code,
            "redirect_uri": MANUAL_REDIRECT_URL,
            "client_id": CLIENT_ID,
            "code_verifier": verifier,
            "state": state,
        }))
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?;
    if !resp.status().is_success() {
        let st = resp.status();
        anyhow::bail!(if st.as_u16() == 400 || st.as_u16() == 401 {
            tr("código inválido ou já usado — abra o login de novo")
        } else {
            trf("falha ao trocar o código (HTTP {st})", &[("st", &st)])
        });
    }
    let tok: Value = resp.json().await?;
    FLOWS.lock().remove(flow_id);
    let access = tok["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("{}", tr("resposta sem access_token")))?.to_owned();

    let profile: Value = http
        .get(PROFILE_URL)
        .bearer_auth(&access)
        .header("User-Agent", "coliseu/0.1")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let scopes: Vec<String> = tok["scope"]
        .as_str()
        .map(|s| s.split(' ').map(str::to_owned).collect())
        .unwrap_or_else(|| SCOPES.iter().map(|s| s.to_string()).collect());
    let plan = plan_from_profile(&profile);
    let creds = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": tok["refresh_token"],
            "expiresAt": now_ms() + tok["expires_in"].as_u64().unwrap_or(3600) * 1000,
            "scopes": scopes,
            "subscriptionType": plan,
            "rateLimitTier": profile["organization"]["rate_limit_tier"],
        }
    });
    let acc = &profile["account"];
    let org = &profile["organization"];
    let oauth = serde_json::json!({
        "accountUuid": acc["uuid"],
        "emailAddress": acc["email"],
        "organizationUuid": org["uuid"],
        "organizationName": org["name"],
        "displayName": acc["display_name"],
        "fullName": acc["full_name"],
        "billingType": org["billing_type"],
        "organizationRateLimitTier": org["rate_limit_tier"],
        "seatTier": org["seat_tier"],
        "hasExtraUsageEnabled": org["has_extra_usage_enabled"],
        "subscriptionCreatedAt": org["subscription_created_at"],
        "accountCreatedAt": acc["created_at"],
    });

    // Conta já existente? Atualiza as credenciais dela em vez de duplicar.
    let uuid = oauth["accountUuid"].as_str().map(str::to_owned);
    let existing = list().into_iter().find(|p| p.config_dir.is_none() && same_identity(&p.oauth_account, &oauth));
    let mut prof = match existing {
        Some(p) => p,
        None => profile_from_oauth(&uuid::Uuid::new_v4().simple().to_string()[..12], &oauth, &creds),
    };
    prof.plan = plan.map(|s| {
        let mut c = s.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    });
    prof.label = oauth["emailAddress"].as_str().unwrap_or(&prof.label).to_owned();
    prof.org_name = oauth["organizationName"].as_str().map(str::to_owned);
    prof.account_uuid = uuid;
    prof.oauth_account = oauth;
    save_profile(&prof, &creds)?;

    // Se for a conta ativa, o espelho ~/.claude também recebe as credenciais novas.
    if active_id().as_deref() == Some(prof.id.as_str()) {
        write_global_creds(&creds)?;
        write_global_oauth(&prof.oauth_account)?;
    }
    // Login refeito de uma conta já em uso: os terminais dela recebem o token novo.
    force_terms(&prof.id);
    Ok(prof)
}

fn write_global_oauth(oauth: &Value) -> anyhow::Result<()> {
    if oauth.is_null() {
        return Ok(());
    }
    if let Some(mut cj) = read_json(&claude_json()) {
        cj["oauthAccount"] = oauth.clone();
        let tmp = claude_json().with_extension(format!("tmp{}", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(&cj)?)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(tmp, claude_json())?;
    }
    Ok(())
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    if active_id().as_deref() == Some(id) {
        anyhow::bail!("{}", tr("não dá para remover a conta ativa — troque de conta antes"));
    }
    if id.is_empty() || id.contains('/') || id.contains("..") {
        anyhow::bail!("{}", tr("id inválido"));
    }
    if let Some(dir) = config_dir_of(id) {
        let mut ignored = ignored_dirs();
        ignored.push(dir.to_string_lossy().into_owned());
        fs::write(base().join(IGNORED_DIRS), serde_json::to_vec(&ignored)?)?;
    }
    fs::remove_dir_all(profile_dir(id))?;
    Ok(())
}

const IGNORED_DIRS: &str = "ignored-config-dirs.json";

fn ignored_dirs() -> Vec<String> {
    read_json(&base().join(IGNORED_DIRS)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

pub fn config_dir_of(id: &str) -> Option<PathBuf> {
    let p: Profile = serde_json::from_value(read_json(&profile_dir(id).join("profile.json"))?).ok()?;
    p.config_dir.map(PathBuf::from)
}

pub fn claude_homes() -> Vec<PathBuf> {
    let mut v = vec![home().join(".claude")];
    for d in list().into_iter().filter_map(|p| p.config_dir.map(PathBuf::from)) {
        if !v.contains(&d) {
            v.push(d);
        }
    }
    v
}

fn dir_creds(dir: &Path) -> Option<Value> {
    if KEYCHAIN {
        kc_read(&kc_service_for(dir))
    } else {
        read_json(&dir.join(CREDS))
    }
}

fn write_dir_creds(dir: &Path, v: &Value) -> anyhow::Result<()> {
    if KEYCHAIN {
        kc_write(&kc_service_for(dir), v)
    } else {
        write_secret(&dir.join(CREDS), v)
    }
}

fn dir_oauth(dir: &Path) -> Option<Value> {
    let o = read_json(&dir.join(".claude.json"))?["oauthAccount"].clone();
    o["accountUuid"].is_string().then_some(o)
}

fn import_dirs() {
    let known: Vec<String> = list().into_iter().filter_map(|p| p.config_dir).collect();
    let ignored = ignored_dirs();
    for e in fs::read_dir(home()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let dir = e.path();
        let path = dir.to_string_lossy().into_owned();
        if !name.starts_with(".claude-") || !dir.is_dir() || known.contains(&path) || ignored.contains(&path) {
            continue;
        }
        let (Some(oauth), Some(creds)) = (dir_oauth(&dir), dir_creds(&dir)) else { continue };
        let id: String = name.trim_start_matches('.').chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
        if profile_dir(&id).exists() {
            continue;
        }
        let mut prof = profile_from_oauth(&id, &oauth, &creds);
        prof.alias = Some(id.clone());
        prof.config_dir = Some(path);
        if let Err(e) = save_profile(&prof, &creds) {
            eprintln!("[coliseu] import da pasta {name} falhou: {e}");
        }
    }
}

fn sync_dirs() {
    for mut prof in list().into_iter().filter(|p| p.config_dir.is_some()) {
        let dir = PathBuf::from(prof.config_dir.clone().unwrap_or_default());
        let pfile = profile_dir(&prof.id).join(CREDS);
        let (Some(d), p) = (dir_creds(&dir), read_json(&pfile)) else { continue };
        if let Some(oauth) = dir_oauth(&dir) {
            let uuid = oauth["accountUuid"].as_str().map(str::to_owned);
            if uuid != prof.account_uuid {
                let fresh = profile_from_oauth(&prof.id, &oauth, &d);
                prof = Profile { alias: prof.alias, config_dir: prof.config_dir, ..fresh };
                let _ = save_profile(&prof, &d);
                continue;
            }
        }
        let r = match p {
            Some(p) if p == d => Ok(()),
            Some(p) if expires_at(&p) > expires_at(&d) => write_dir_creds(&dir, &p),
            _ => write_secret(&pfile, &d),
        };
        if let Err(e) = r {
            eprintln!("[coliseu] sync da pasta {} falhou: {e}", dir.display());
        }
    }
}

// ---------- Espelho ~/.claude ----------

/// Mantém o espelho global, os itens dos terminais (macOS) e os perfis iguais.
pub fn sync_mirror() {
    import_dirs();
    sync_global();
    sync_dirs();
    sync_terms();
}

/// Mantém ~/.claude/.credentials.json (Keychain no macOS) e o perfil ativo iguais: o mais novo vence.
fn sync_global() {
    let Some(id) = active_id() else { return };
    let Some(prof) = list().into_iter().find(|p| p.id == id) else { return };
    // Só sincroniza se o ~/.claude ainda for da mesma conta.
    let global = read_json(&claude_json()).map(|v| v["oauthAccount"].clone()).unwrap_or(Value::Null);
    if prof.account_uuid.is_some() && !same_identity(&prof.oauth_account, &global) {
        return;
    }
    let pfile = profile_dir(&id).join(CREDS);
    let (Some(g), Some(p)) = (global_creds(), read_json(&pfile)) else { return };
    if g == p {
        return;
    }
    let r = if expires_at(&g) > expires_at(&p) {
        write_secret(&pfile, &g)
    } else if expires_at(&p) > expires_at(&g) {
        write_global_creds(&p)
    } else {
        Ok(())
    };
    if let Err(e) = r {
        eprintln!("[coliseu] sync de credenciais falhou: {e}");
    }
}

/// Troca a conta global.
pub fn switch(id: &str) -> anyhow::Result<()> {
    if config_dir_of(id).is_some() {
        anyhow::bail!("{}", tr("essa conta tem pasta própria do Claude: escolha ela por grupo ou por terminal"));
    }
    let dir = profile_dir(id);
    let creds = read_json(&dir.join(CREDS)).ok_or_else(|| anyhow::anyhow!("{}", tr("credenciais do perfil não encontradas")))?;
    let prof: Profile = serde_json::from_value(read_json(&dir.join("profile.json")).unwrap_or_default())?;
    sync_mirror(); // salva o token mais novo da conta que está saindo
    relink(&dir, &current_link())?;
    // Espelho para processos sem a variável + e-mail certo no /status.
    write_global_creds(&creds)?;
    write_global_oauth(&prof.oauth_account)?;
    sync_terms(); // terminais que seguem a global passam para a conta nova
    Ok(())
}

// ---------- Conta por terminal ----------

/// Diretório que o terminal recebe em $CLAUDE_SECURESTORAGE_CONFIG_DIR.
pub fn term_link_path(term_id: &str) -> PathBuf {
    term_dir().join(term_id)
}

/// `None` = segue a conta global.
pub fn set_term_account(term_id: &str, account: Option<&str>) -> anyhow::Result<()> {
    let target = match account {
        Some(id) if profile_dir(id).is_dir() => profile_dir(id),
        Some(_) => anyhow::bail!("{}", tr("conta não encontrada")),
        None => current_link(),
    };
    fs::create_dir_all(term_dir())?;
    relink(&target, &term_link_path(term_id))?;
    if account.is_some_and(|id| config_dir_of(id).is_some()) {
        if KEYCHAIN {
            kc_delete(&kc_service_for(&term_link_path(term_id)));
            TERM_SEEN.lock().remove(term_id);
        }
        return Ok(());
    }
    if KEYCHAIN {
        // O item tem de existir antes de o claude abrir no terminal.
        let mut seen = TERM_SEEN.lock();
        if let Some(pid) = term_target(term_id) {
            let creds = read_json(&profile_dir(&pid).join(CREDS)).ok_or_else(|| anyhow::anyhow!("{}", tr("credenciais da conta não encontradas")))?;
            let svc = kc_service_for(&term_link_path(term_id));
            if seen.get(term_id) == Some(&pid) && kc_read(&svc).is_some() {
                return Ok(()); // mesma conta: o sync cuida (o item pode ter um token mais novo)
            }
            kc_write(&svc, &creds)?;
            seen.insert(term_id.to_owned(), pid);
        }
    }
    Ok(())
}

/// Conta (id do perfil) para onde o link do terminal aponta.
fn term_target(term_id: &str) -> Option<String> {
    let t = fs::read_link(term_link_path(term_id)).ok()?;
    if t == current_link() {
        return active_id();
    }
    t.file_name()?.to_str().map(str::to_owned)
}

// ---------- Pasta do Claude por conta ----------
//
// O ~/.claude.json é um só, com o `oauthAccount` da conta global. Terminal de
// outra conta recebe $CLAUDE_CONFIG_DIR = homes/<conta>: symlinks para tudo do
// ~/.claude (settings, skills, plugins, projects...) menos o que é da conta, e
// um .claude.json próprio, refeito do global a cada terminal aberto.
// O token continua vindo de $CLAUDE_SECURESTORAGE_CONFIG_DIR (tem precedência).

/// Entradas do ~/.claude que são da conta/org: não são compartilhadas.
const OVERLAY_SKIP: &[&str] = &[CREDS, "remote-settings", "policy-limits", "mcp-needs-auth-cache", "daemon"];

/// Chaves do .claude.json que são da conta: ficam com o valor da pasta da conta.
const ACCOUNT_KEYS: &[&str] = &[
    "oauthAccount",
    "userID",
    "cachedGrowthBookFeatures",
    "cachedExtraUsageDisabledReason",
    "hasAvailableSubscription",
    "groveConfigCache",
    "overageCreditGrantCache",
    "penguinModeOrgEnabled",
    "claudeAiMcpEverConnected",
    "subscriptionNoticeCount",
    "mcpNeedsAuthNoticed",
];

fn homes_dir() -> PathBuf {
    base().join("homes")
}

/// .claude.json da conta: o global, com as chaves da conta vindas de `local`,
/// os projetos que só a pasta da conta conhece e o `oauthAccount` do perfil.
fn merge_claude_json(global: &Value, local: Option<&Value>, oauth: &Value) -> Value {
    let mut out = global.clone();
    let Some(obj) = out.as_object_mut() else { return out };
    for k in ACCOUNT_KEYS {
        obj.remove(*k);
        if let Some(v) = local.and_then(|l| l.get(*k)) {
            obj.insert((*k).to_owned(), v.clone());
        }
    }
    if let Some(lp) = local.and_then(|l| l["projects"].as_object()) {
        let gp = obj.entry("projects").or_insert_with(|| Value::Object(Default::default()));
        if let Some(gp) = gp.as_object_mut() {
            for (k, v) in lp {
                gp.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    obj.insert("oauthAccount".into(), oauth.clone());
    out
}

/// Monta (ou atualiza) homes/<pid>. `None` = perfil sem `oauthAccount` (nada a corrigir).
fn overlay_home(pid: &str) -> anyhow::Result<Option<PathBuf>> {
    let Some(prof) = list().into_iter().find(|p| p.id == pid) else { return Ok(None) };
    if prof.oauth_account.is_null() {
        return Ok(None);
    }
    let dir = homes_dir().join(pid);
    fs::create_dir_all(&dir)?;
    let src = home().join(".claude");
    for e in fs::read_dir(&src).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let link = dir.join(&name);
        if OVERLAY_SKIP.iter().any(|s| name.starts_with(s)) || fs::symlink_metadata(&link).is_ok() {
            continue;
        }
        // Dois terminais abrindo juntos podem criar o mesmo link: o segundo só ignora.
        if let Err(e) = symlink(e.path(), &link) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
        }
    }
    let file = dir.join(".claude.json");
    let local = read_json(&file);
    let global = read_json(&claude_json()).unwrap_or_else(|| serde_json::json!({}));
    let merged = merge_claude_json(&global, local.as_ref(), &prof.oauth_account);
    if local.as_ref() != Some(&merged) {
        let tmp = file.with_extension(format!("tmp{}", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(&merged)?)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(tmp, &file)?;
    }
    Ok(Some(dir))
}

/// termId → conta cujas credenciais estão no item do terminal (macOS).
/// Vazio ao abrir o app: aí vale "o mais novo vence", porque o link não mudou.
static TERM_SEEN: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// macOS: item de cada terminal × perfil da conta dele. Conta trocada → o item
/// recebe as credenciais da conta nova; mesma conta → o token mais novo vence.
fn sync_terms() {
    if !KEYCHAIN {
        return;
    }
    let mut seen = TERM_SEEN.lock();
    for e in fs::read_dir(term_dir()).into_iter().flatten().flatten() {
        let tid = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = term_target(&tid).filter(|id| config_dir_of(id).is_none()) else { continue };
        let pfile = profile_dir(&pid).join(CREDS);
        let Some(p) = read_json(&pfile) else { continue };
        let svc = kc_service_for(&term_link_path(&tid));
        let switched = seen.get(&tid).is_some_and(|old| *old != pid);
        let t = kc_read(&svc);
        // Só pergunta o dono quando o token do terminal iria para o perfil.
        let owner = match (&t, load_profile(&pid)) {
            (Some(t), Some(prof)) if !switched && *t != p && expires_at(t) > expires_at(&p) => owner_known(t, &prof),
            _ => None,
        };
        let r = match term_sync_action(t.as_ref(), &p, switched, owner) {
            TermSync::Nada | TermSync::Verificar => Ok(()),
            TermSync::ParaPerfil => t.as_ref().map_or(Ok(()), |t| write_secret(&pfile, t)),
            TermSync::ParaTerminal => kc_write(&svc, &p),
        };
        match r {
            Ok(()) => {
                seen.insert(tid, pid);
            }
            Err(e) => eprintln!("[coliseu] sync do terminal {tid} falhou: {e}"),
        }
    }
}

/// O que `sync_terms` faz com o item do terminal e o perfil da conta dele.
#[derive(Debug, PartialEq)]
enum TermSync {
    Nada,
    /// O terminal tem o token mais novo da mesma conta: vai para o perfil.
    ParaPerfil,
    /// O perfil vai para o item do terminal (item novo, conta trocada ou perfil mais novo).
    ParaTerminal,
    /// Token mais novo de dono ainda desconhecido: espera a verificação (próxima volta).
    Verificar,
}

/// Decide o sync de um terminal.
///
/// - `term`: credenciais no item do terminal (`None` = item não existe).
/// - `prof`: credenciais do perfil para onde o link do terminal aponta.
/// - `switched`: o terminal acabou de trocar de conta.
/// - `owner`: o token do terminal é da conta do perfil? (`None` = não se sabe).
///
/// Um `/login` com outra conta dentro do terminal deixa no item um token mais novo
/// de outra conta; copiá-lo ("o mais novo vence") trocava a conta do perfil sem
/// aviso. Esse token nunca vai para o perfil, e o terminal volta para a conta
/// fixada nele (senão seguiria usando a outra conta).
fn term_sync_action(term: Option<&Value>, prof: &Value, switched: bool, owner: Option<bool>) -> TermSync {
    let Some(t) = term.filter(|_| !switched) else { return TermSync::ParaTerminal };
    if t == prof {
        return TermSync::Nada;
    }
    if owner == Some(false) {
        return TermSync::ParaTerminal;
    }
    if expires_at(t) <= expires_at(prof) {
        return TermSync::ParaTerminal;
    }
    match owner {
        Some(_) => TermSync::ParaPerfil,
        None => TermSync::Verificar,
    }
}

/// Grava as credenciais do perfil nos itens de todos os terminais dessa conta.
fn force_terms(pid: &str) {
    if !KEYCHAIN || config_dir_of(pid).is_some() {
        return;
    }
    let mut seen = TERM_SEEN.lock();
    let Some(p) = read_json(&profile_dir(pid).join(CREDS)) else { return };
    for e in fs::read_dir(term_dir()).into_iter().flatten().flatten() {
        let tid = e.file_name().to_string_lossy().into_owned();
        if term_target(&tid).as_deref() == Some(pid) && kc_write(&kc_service_for(&term_link_path(&tid)), &p).is_ok() {
            seen.insert(tid, pid.to_owned());
        }
    }
}

pub fn remove_term(term_id: &str) {
    if KEYCHAIN {
        kc_delete(&kc_service_for(&term_link_path(term_id)));
        TERM_SEEN.lock().remove(term_id);
    }
    let _ = fs::remove_file(term_link_path(term_id));
}

/// Remove links de terminais que não existem mais.
pub fn prune_terms(live: &[String]) {
    for e in fs::read_dir(term_dir()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !live.contains(&n) {
            remove_term(&n);
        }
    }
}

// ---------- Dono do token ----------

/// Conta dona de um access token, segundo `GET /api/oauth/profile`.
#[derive(Clone, Debug, PartialEq)]
struct Owner {
    uuid: Option<String>,
    email: Option<String>,
}

/// Lê `account.uuid` e `account.email` da resposta do profile.
fn parse_owner(v: &Value) -> Option<Owner> {
    let a = v.get("account")?;
    let uuid = a.get("uuid").and_then(Value::as_str).map(str::to_owned);
    let email = a.get("email").and_then(Value::as_str).map(str::to_owned);
    (uuid.is_some() || email.is_some()).then_some(Owner { uuid, email })
}

/// O token é da conta do perfil? Pelo uuid quando os dois têm; senão pelo e-mail (label).
fn owner_matches(p: &Profile, o: &Owner) -> bool {
    match (&o.uuid, &p.account_uuid) {
        (Some(a), Some(b)) => a == b,
        _ => o.email.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&p.label)),
    }
}

/// Chave do cache de donos: sha256 do access token, para o token não ficar no cache.
fn token_key(creds: &Value) -> Option<String> {
    use sha2::{Digest, Sha256};
    let t = creds["claudeAiOauth"]["accessToken"].as_str()?;
    Some(Sha256::digest(t.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect())
}

fn load_profile(id: &str) -> Option<Profile> {
    serde_json::from_value(read_json(&profile_dir(id).join("profile.json"))?).ok()
}

/// Donos já conferidos (chave = `token_key`). Um token só é perguntado uma vez.
static OWNERS: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, Owner>>> =
    std::sync::LazyLock::new(Default::default);
/// Verificações em andamento ou que falharam: chave → não tentar antes de (ms).
static OWNERS_RETRY: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, u64>>> =
    std::sync::LazyLock::new(Default::default);
/// Espera entre tentativas de verificar o mesmo token (sem rede, API fora).
const OWNER_RETRY_MS: u64 = 5 * 60_000;

/// Pergunta à API de quem é o token. Erros: rede, timeout, HTTP ≠ 2xx, resposta sem `account`.
async fn fetch_owner(token: &str) -> anyhow::Result<Owner> {
    let r = reqwest::Client::new()
        .get(PROFILE_URL)
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "coliseu/0.1")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await?;
    if !r.status().is_success() {
        anyhow::bail!("HTTP {}", r.status());
    }
    parse_owner(&r.json::<Value>().await?).ok_or_else(|| anyhow::anyhow!("resposta sem conta"))
}

/// Dono do token das credenciais, do cache ou da API (`None` se não deu para saber).
async fn owner_of(creds: &Value) -> Option<Owner> {
    let key = token_key(creds)?;
    if let Some(o) = OWNERS.lock().get(&key) {
        return Some(o.clone());
    }
    let token = creds["claudeAiOauth"]["accessToken"].as_str()?;
    match fetch_owner(token).await {
        Ok(o) => {
            OWNERS.lock().insert(key.clone(), o.clone());
            OWNERS_RETRY.lock().remove(&key);
            Some(o)
        }
        Err(e) => {
            eprintln!("[coliseu] não consegui conferir a conta de um token: {e}");
            OWNERS_RETRY.lock().insert(key, now_ms() + OWNER_RETRY_MS);
            None
        }
    }
}

/// Mensagem para a tela de uso quando o token do perfil é de outra conta (`None` = é da conta certa).
fn wrong_account_error(p: &Profile, o: &Owner) -> Option<String> {
    if owner_matches(p, o) {
        return None;
    }
    let quem = o.email.clone().unwrap_or_else(|| tr("outra conta"));
    Some(trf("as credenciais salvas são de {quem}: entre de novo nesta conta", &[("quem", &quem)]))
}

/// Uso com erro, sem números, se o token guardado no perfil `id` for de outra conta.
/// Sem resposta da API (rede, timeout), não bloqueia: devolve `None`.
async fn wrong_account_usage(id: &str, creds: &Value) -> Option<Usage> {
    // Sem rede ou com a API recusando, não pergunta de novo a cada consulta de uso
    // (no máximo uma tentativa a cada 5 min por token, como no sync).
    let key = token_key(creds)?;
    if !OWNERS.lock().contains_key(&key) && OWNERS_RETRY.lock().get(&key).is_some_and(|at| now_ms() < *at) {
        return None;
    }
    let (p, o) = (load_profile(id)?, owner_of(creds).await?);
    let error = wrong_account_error(&p, &o)?;
    Some(Usage { error: Some(error), fetched_at: now_ms(), wrong_account: true, ..Default::default() })
}

/// Versão para o sync (síncrono): responde pelo cache; sem resposta, confere em
/// segundo plano (no máximo uma tentativa a cada 5 min por token) e devolve `None`.
fn owner_known(creds: &Value, p: &Profile) -> Option<bool> {
    let key = token_key(creds)?;
    if let Some(o) = OWNERS.lock().get(&key) {
        return Some(owner_matches(p, o));
    }
    let now = now_ms();
    let mut retry = OWNERS_RETRY.lock();
    if retry.get(&key).is_some_and(|at| now < *at) {
        return None;
    }
    retry.insert(key, now + OWNER_RETRY_MS);
    let creds = creds.clone();
    tauri::async_runtime::spawn(async move {
        owner_of(&creds).await;
    });
    None
}

// ---------- Uso (5h / 7d) ----------

async fn refresh(id: &str, creds: &mut Value) -> anyhow::Result<()> {
    let rt = creds["claudeAiOauth"]["refreshToken"].as_str().ok_or_else(|| anyhow::anyhow!("{}", tr("sem refresh token")))?;
    let resp = reqwest::Client::new()
        .post(TOKEN_URL)
        .json(&serde_json::json!({ "grant_type": "refresh_token", "refresh_token": rt, "client_id": CLIENT_ID }))
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("{}", trf("renovação recusada ({status})", &[("status", &resp.status())]));
    }
    let r: Value = resp.json().await?;
    let at = r["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("{}", tr("resposta sem access_token")))?;
    let o = &mut creds["claudeAiOauth"];
    o["accessToken"] = at.into();
    if let Some(nrt) = r["refresh_token"].as_str() {
        o["refreshToken"] = nrt.into();
    }
    if let Some(exp) = r["expires_in"].as_u64() {
        o["expiresAt"] = (now_ms() + exp * 1000).into();
    }
    // Grava IMEDIATAMENTE: o refresh token antigo deixou de valer.
    write_secret(&profile_dir(id).join(CREDS), creds)
}

fn model_windows(v: &Value) -> Vec<ModelWindow> {
    let mut out: Vec<ModelWindow> = v["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let model = l["scope"]["model"]["display_name"].as_str().filter(|m| !m.is_empty())?;
            let span = if l["group"].as_str() == Some("session") { "5h" } else { "7d" };
            let percent = l["percent_precise"].as_f64().or_else(|| l["percent"].as_f64())?;
            let resets_at = l["resets_at"].as_str().map(str::to_owned);
            Some(ModelWindow { model: model.to_owned(), span: span.into(), window: Window { percent, resets_at } })
        })
        .collect();
    for (k, val) in v.as_object().into_iter().flatten() {
        let Some((span, key)) = k.strip_prefix("seven_day_").map(|m| ("7d", m)).or_else(|| k.strip_prefix("five_hour_").map(|m| ("5h", m))) else {
            continue;
        };
        if !["opus", "sonnet", "haiku", "fable"].contains(&key) {
            continue;
        }
        let mut chars = key.replace('_', " ").chars().collect::<Vec<_>>();
        if let Some(c) = chars.first_mut() {
            *c = c.to_ascii_uppercase();
        }
        let model: String = chars.into_iter().collect();
        if out.iter().any(|m| m.model.eq_ignore_ascii_case(&model) && m.span == span) {
            continue;
        }
        if let Some(window) = window(val) {
            out.push(ModelWindow { model, span: span.into(), window });
        }
    }
    out.sort_by(|a, b| a.model.cmp(&b.model).then(a.span.cmp(&b.span)));
    out
}

fn window(v: &Value) -> Option<Window> {
    Some(Window {
        percent: v.get("utilization")?.as_f64()?,
        resets_at: v.get("resets_at").and_then(|x| x.as_str()).map(str::to_owned),
    })
}

/// `may_refresh`: pode renovar o token se expirado (só para contas que
/// nenhum processo está usando — senão quem renova é o próprio Claude).
async fn fetch_usage(id: &str, may_refresh: bool) -> (Usage, Option<u64>) {
    let mut out = Usage { fetched_at: now_ms(), ..Default::default() };
    let Some(mut creds) = read_json(&profile_dir(id).join(CREDS)) else {
        out.error = Some(tr("credenciais não encontradas"));
        return (out, None);
    };
    if expires_at(&creds) < now_ms() + 60_000 {
        if !may_refresh {
            out.error = Some(tr("token expirado — abra o claude nesta conta para renovar"));
            return (out, None);
        }
        if let Err(e) = refresh(id, &mut creds).await {
            out.error = Some(format!("{e}"));
            return (out, None);
        }
    }
    // Credenciais de outra conta no perfil: os números seriam da outra conta.
    if let Some(u) = wrong_account_usage(id, &creds).await {
        return (u, None);
    }
    let token = creds["claudeAiOauth"]["accessToken"].as_str().unwrap_or_default().to_owned();
    let resp = reqwest::Client::new()
        .get(USAGE_URL)
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "coliseu/0.1")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => {
                out.five_hour = window(&v["five_hour"]);
                out.seven_day = window(&v["seven_day"]);
                out.models = model_windows(&v);
            }
            Err(e) => out.error = Some(trf("resposta inválida: {e}", &[("e", &e)])),
        },
        Ok(r) if r.status().as_u16() == 429 => {
            let retry = r
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            out.error = Some(tr("limite de consultas atingido"));
            return (out, Some(retry.unwrap_or(0)));
        }
        Ok(r) => out.error = Some(format!("HTTP {}", r.status())),
        Err(e) => out.error = Some(format!("{e}")),
    }
    (out, None)
}

// ---------- Cache de uso (evita 429) ----------

/// Intervalo mínimo entre consultas da mesma conta.
const MIN_INTERVAL_MS: u64 = 3 * 60_000;
/// Espera inicial após um 429 sem Retry-After (dobra a cada 429 seguido, até 1h).
const BACKOFF_MS: u64 = 5 * 60_000;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CacheEntry {
    /// Última resposta com números.
    good: Option<Usage>,
    /// Não consultar antes disso.
    next_at: u64,
    backoff_ms: u64,
}

static USAGE_CACHE: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, CacheEntry>>> =
    std::sync::LazyLock::new(|| {
        let m = read_json(&base().join("usage-cache.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        parking_lot::Mutex::new(m)
    });

fn save_cache(m: &std::collections::HashMap<String, CacheEntry>) {
    if let Ok(v) = serde_json::to_vec(m) {
        let p = base().join("usage-cache.json");
        let tmp = p.with_extension("tmp");
        if fs::write(&tmp, v).is_ok() {
            let _ = fs::rename(tmp, p);
        }
    }
}

/// Uso com cache: no máximo 1 consulta a cada 3 min por conta; respeita 429;
/// em caso de falha devolve o último valor bom marcado como `stale`.
pub async fn usage(id: &str, may_refresh: bool, force: bool) -> Usage {
    let now = now_ms();
    let cached = USAGE_CACHE.lock().get(id).cloned().unwrap_or_default();
    // O cache também pode ter números da outra conta (gravados antes da conferência
    // ou por outra instância do app, que divide o mesmo arquivo).
    if let Some(creds) = read_json(&profile_dir(id).join(CREDS)) {
        if let Some(u) = wrong_account_usage(id, &creds).await {
            return u;
        }
    }
    if !force && now < cached.next_at {
        if let Some(mut g) = cached.good {
            g.stale = now - g.fetched_at > MIN_INTERVAL_MS;
            return g;
        }
        return Usage { error: Some(tr("aguardando para consultar de novo")), fetched_at: now, ..Default::default() };
    }

    let (fresh, rate_limited) = fetch_usage(id, may_refresh).await;
    let mut cache = USAGE_CACHE.lock();
    let entry = cache.entry(id.to_owned()).or_default();
    let result = if fresh.wrong_account {
        // Os números guardados também eram da outra conta.
        entry.good = None;
        entry.next_at = now + MIN_INTERVAL_MS;
        fresh
    } else if fresh.five_hour.is_some() || fresh.seven_day.is_some() {
        entry.good = Some(fresh.clone());
        entry.next_at = now + MIN_INTERVAL_MS;
        entry.backoff_ms = 0;
        fresh
    } else {
        let mut fresh = fresh;
        if let Some(retry) = rate_limited {
            entry.backoff_ms = if retry > 0 { retry * 1000 } else { (entry.backoff_ms * 2).clamp(BACKOFF_MS, 60 * 60_000) };
            entry.next_at = now + entry.backoff_ms;
            let mins = entry.backoff_ms.div_ceil(60_000);
            fresh.error = Some(trf("limite de consultas atingido — nova tentativa automática em {mins} min", &[("mins", &mins)]));
        } else {
            entry.next_at = now + MIN_INTERVAL_MS;
        }
        match &entry.good {
            Some(g) => Usage { stale: true, error: fresh.error.clone(), ..g.clone() },
            None => fresh,
        }
    };
    save_cache(&cache);
    result
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore] // usa contas reais: `cargo test --lib accounts_live -- --ignored --nocapture`
    fn accounts_live() {
        super::init();
        let active = super::active_id();
        println!("ativa: {active:?}");
        let rt = tauri::async_runtime::block_on(async {
            for p in super::list() {
                let me = active.as_deref() == Some(p.id.as_str());
                let u = super::usage(&p.id, !me, true).await;
                let dom = p.label.split('@').nth(1).unwrap_or("");
                println!(
                    "{} @{dom} {:?} ativa={me} 5h={:?} 7d={:?} err={:?}",
                    p.id, p.plan, u.five_hour.map(|w| w.percent), u.seven_day.map(|w| w.percent), u.error
                );
            }
        });
        rt
    }
}

#[cfg(test)]
mod login_tests {
    #[test]
    fn login_url() {
        let s = super::login_begin();
        println!("{}", s.url);
        assert!(s.url.contains("code_challenge_method=S256"));
    }
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn term_env_points_to_term_link() {
        let env = term_env("abc");
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, ENV_VAR);
        assert!(env[0].1.ends_with("abc"));
    }

    /// Mesmo nome que o Claude usa: sha256 do caminho, 8 hex (conferido com
    /// `claude auth status` em 26/11/2026: /tmp/coliseu-probe → 44e3d1be).
    #[test]
    fn keychain_service_name() {
        assert_eq!(kc_service_for(Path::new("/tmp/coliseu-probe")), "Claude Code-credentials-44e3d1be");
    }

    /// Grava, lê e apaga um item de teste no Keychain: `cargo test --lib keychain_roundtrip -- --ignored`
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn keychain_roundtrip() {
        let svc = "coliseu-teste-roundtrip";
        let v = serde_json::json!({ "claudeAiOauth": { "accessToken": "falso \"aspas\" ç", "expiresAt": 1 } });
        kc_write(svc, &v).unwrap();
        assert_eq!(kc_read(svc), Some(v.clone()));
        let v2 = serde_json::json!({ "claudeAiOauth": { "accessToken": "outro", "expiresAt": 2 } });
        kc_write(svc, &v2).unwrap(); // -U atualiza o mesmo item
        assert_eq!(kc_read(svc), Some(v2));
        kc_delete(svc);
        assert_eq!(kc_read(svc), None);
    }
}

/// Token de uma conta não pode ir para o perfil de outra (02/12/2026: um `/login`
/// com a conta B num terminal da conta A sobrescreveu o perfil de A, e as duas mostravam o mesmo uso).
#[cfg(test)]
mod owner_tests {
    use super::*;
    use serde_json::json;

    fn creds(token: &str, exp: u64) -> Value {
        json!({ "claudeAiOauth": { "accessToken": token, "expiresAt": exp } })
    }

    fn prof(uuid: &str, email: &str) -> Profile {
        Profile { id: "p".into(), label: email.into(), account_uuid: Some(uuid.into()), ..Default::default() }
    }

    #[test]
    fn terminal_mais_novo_da_mesma_conta_vai_para_o_perfil() {
        assert_eq!(term_sync_action(Some(&creds("b", 2)), &creds("a", 1), false, Some(true)), TermSync::ParaPerfil);
    }

    #[test]
    fn terminal_mais_novo_de_outra_conta_nao_toca_o_perfil() {
        // Nunca ParaPerfil: o item do terminal volta para a conta dele.
        assert_eq!(term_sync_action(Some(&creds("b", 2)), &creds("a", 1), false, Some(false)), TermSync::ParaTerminal);
        assert_eq!(term_sync_action(Some(&creds("b", 1)), &creds("a", 2), false, Some(false)), TermSync::ParaTerminal);
    }

    #[test]
    fn claude_json_of_account() {
        use serde_json::json;
        let global = json!({
            "oauthAccount": { "emailAddress": "global@x" },
            "userID": "g",
            "theme": "dark",
            "projects": { "/a": { "trusted": true } },
        });
        let local = json!({
            "oauthAccount": { "emailAddress": "velho@x" },
            "userID": "l",
            "theme": "light",
            "projects": { "/a": { "trusted": false }, "/b": { "trusted": true } },
        });
        let oauth = json!({ "emailAddress": "conta@x" });

        let m = merge_claude_json(&global, Some(&local), &oauth);
        assert_eq!(m["oauthAccount"], oauth);
        assert_eq!(m["userID"], "l"); // da conta
        assert_eq!(m["theme"], "dark"); // preferência: a global vence
        assert_eq!(m["projects"]["/a"]["trusted"], true);
        assert_eq!(m["projects"]["/b"]["trusted"], true); // só a pasta da conta conhecia

        // Primeira vez: nada da conta global vaza para a pasta da conta.
        let m = merge_claude_json(&global, None, &oauth);
        assert_eq!(m["oauthAccount"], oauth);
        assert!(m.get("userID").is_none());
    }

    #[test]
    fn terminal_mais_novo_sem_dono_conhecido_espera_a_verificacao() {
        assert_eq!(term_sync_action(Some(&creds("b", 2)), &creds("a", 1), false, None), TermSync::Verificar);
    }

    #[test]
    fn regras_antigas_continuam() {
        let p = creds("a", 2);
        assert_eq!(term_sync_action(Some(&p), &p, false, None), TermSync::Nada);
        assert_eq!(term_sync_action(None, &p, false, None), TermSync::ParaTerminal);
        assert_eq!(term_sync_action(Some(&creds("b", 3)), &p, true, None), TermSync::ParaTerminal);
        assert_eq!(term_sync_action(Some(&creds("b", 1)), &p, false, None), TermSync::ParaTerminal);
    }

    #[test]
    fn le_o_dono_da_resposta_do_profile() {
        let v = json!({ "account": { "uuid": "u1", "email": "a@x.com" }, "organization": { "name": "X" } });
        assert_eq!(parse_owner(&v), Some(Owner { uuid: Some("u1".into()), email: Some("a@x.com".into()) }));
        assert_eq!(parse_owner(&json!({ "error": "x" })), None);
    }

    #[test]
    fn confere_dono_por_uuid_ou_email() {
        let p = prof("u1", "a@x.com");
        assert!(owner_matches(&p, &Owner { uuid: Some("u1".into()), email: None }));
        assert!(!owner_matches(&p, &Owner { uuid: Some("u2".into()), email: Some("a@x.com".into()) }));
        assert!(owner_matches(&p, &Owner { uuid: None, email: Some("A@X.com".into()) }));
        assert!(!owner_matches(&p, &Owner { uuid: None, email: Some("b@x.com".into()) }));
    }

    #[test]
    fn erro_de_conta_errada_so_quando_o_dono_e_outro() {
        let p = prof("u1", "a@x.com");
        assert_eq!(wrong_account_error(&p, &Owner { uuid: Some("u1".into()), email: None }), None);
        let e = wrong_account_error(&p, &Owner { uuid: Some("u2".into()), email: Some("b@x.com".into()) }).unwrap();
        assert!(e.contains("b@x.com"));
        assert!(wrong_account_error(&p, &Owner { uuid: Some("u2".into()), email: None }).unwrap().contains(&tr("outra conta")));
    }

    #[test]
    fn chave_do_token_nao_guarda_o_token() {
        let k = token_key(&creds("segredo", 1)).unwrap();
        assert!(!k.contains("segredo"));
        assert_eq!(Some(k), token_key(&creds("segredo", 9)));
        assert_eq!(token_key(&json!({})), None);
    }
}

/// Limites por modelo da resposta de uso (PR #8): `limits[]` com `scope.model`.
#[cfg(test)]
mod model_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn le_limites_por_modelo() {
        let v = json!({
            "five_hour": { "utilization": 10.0 },
            "limits": [
                { "kind": "session", "group": "session", "scope": null, "percent_precise": 10.0 },
                { "kind": "weekly_scoped", "group": "weekly", "scope": { "model": { "display_name": "Fable" } }, "percent_precise": 42.5, "resets_at": "2026-12-10T00:00:00Z" }
            ],
            "seven_day_opus": { "utilization": 7.0 },
            "seven_day_breakdown": { "utilization": 1.0 },
            "seven_day_fable": { "utilization": 99.0 }
        });
        let m = model_windows(&v);
        let got: Vec<_> = m.iter().map(|m| (m.model.as_str(), m.span.as_str(), m.window.percent)).collect();
        // Fable vem do `limits` (o campo antigo não duplica); Opus do campo antigo; o resto fica de fora.
        assert_eq!(got, vec![("Fable", "7d", 42.5), ("Opus", "7d", 7.0)]);
    }

    #[test]
    fn sem_limites_por_modelo_nao_mostra_nada() {
        let v = json!({ "limits": [{ "kind": "weekly_all", "group": "weekly", "scope": null, "percent_precise": 3.0 }] });
        assert!(model_windows(&v).is_empty());
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mesma_pessoa_em_outra_organizacao_e_outra_conta() {
        let a = json!({ "accountUuid": "u1", "organizationUuid": "o1" });
        assert!(same_identity(&a, &json!({ "accountUuid": "u1", "organizationUuid": "o1" })));
        assert!(!same_identity(&a, &json!({ "accountUuid": "u1", "organizationUuid": "o2" })));
        assert!(!same_identity(&a, &json!({ "accountUuid": "u2", "organizationUuid": "o1" })));
    }

    #[test]
    fn sem_organizacao_de_um_lado_compara_so_a_conta() {
        let a = json!({ "accountUuid": "u1" });
        assert!(same_identity(&a, &json!({ "accountUuid": "u1", "organizationUuid": "o1" })));
        assert!(!same_identity(&a, &json!({})));
        assert!(!same_identity(&json!(null), &json!(null)));
    }
}
