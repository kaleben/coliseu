//! Contas do Grok Build (o CLI `grok`, da xAI).
//!
//! Cada conta é uma pasta $GROK_HOME com o `auth.json` que o `grok login` grava:
//! a padrão é ~/.grok; as adicionadas pelo Coliseu ficam em <base>/grok/<id>.
//! O uso vem do mesmo endpoint do `/usage` do CLI
//! (xai-org/grok-build: crates/codegen/xai-grok-shell/src/extensions/billing.rs).
//! O Coliseu não renova token: quem renova é o próprio `grok` quando roda.

use crate::i18n::{tr, trf};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::accounts::Window;

const BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing?format=credits";
/// Escopo do `auth.json` para login por chave de API (sem dados de uso).
const API_KEY_SCOPE: &str = "xai::api_key";
const DEFAULT_ID: &str = "default";
const INTERVAL_MS: u64 = 3 * 60_000;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GrokAccount {
    pub id: String,
    /// Pasta para $GROK_HOME.
    pub home: String,
    pub logged_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
    /// Limite do período (semanal ou mensal) em uso.
    pub usage: Option<Window>,
    /// "sem" ou "mês".
    pub period: Option<String>,
    pub error: Option<String>,
    pub fetched_at: u64,
}

fn added_dir() -> PathBuf {
    crate::accounts::base().join("grok")
}

fn default_home() -> PathBuf {
    std::env::var_os("GROK_HOME").map(PathBuf::from).unwrap_or_else(|| crate::config::home().join(".grok"))
}

fn home_of(id: &str) -> PathBuf {
    if id == DEFAULT_ID {
        default_home()
    } else {
        added_dir().join(id)
    }
}

/// Login da conta: (token, user_id, e-mail, expira em ms).
fn read_auth(home: &PathBuf) -> Option<(String, String, Option<String>, Option<u64>)> {
    let v: Value = serde_json::from_str(&fs::read_to_string(home.join("auth.json")).ok()?).ok()?;
    v.as_object()?.iter().filter(|(scope, _)| scope.as_str() != API_KEY_SCOPE).find_map(|(_, a)| {
        let key = a["key"].as_str().filter(|k| !k.is_empty())?;
        let uid = a["user_id"].as_str().filter(|u| !u.is_empty())?;
        let exp = a["expires_at"]
            .as_str()
            .and_then(|s| chrono_ms(s));
        Some((key.to_owned(), uid.to_owned(), a["email"].as_str().map(str::to_owned), exp))
    })
}

/// RFC 3339 → epoch ms (só o necessário: "2026-11-26T12:00:00Z" ou com fração/fuso).
fn chrono_ms(s: &str) -> Option<u64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
    let mut t = time.split(':').map(|x| x.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    let tz = &rest[rest.find(['Z', '+', '-']).unwrap_or(rest.len())..];
    let off = match tz.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let h: i64 = tz.get(1..3)?.parse().ok()?;
            let mi: i64 = tz.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0);
            (h * 3600 + mi * 60) * if sign == '-' { -1 } else { 1 }
        }
        _ => 0,
    };
    // Dias desde 1970-01-01 (algoritmo civil de Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss - off;
    u64::try_from(secs * 1000).ok()
}

static CACHE: LazyLock<Mutex<HashMap<String, (u64, GrokAccount)>>> = LazyLock::new(Default::default);

async fn fetch(id: &str) -> GrokAccount {
    let home = home_of(id);
    let mut out = GrokAccount { id: id.into(), home: home.to_string_lossy().into_owned(), fetched_at: now_ms(), ..Default::default() };
    let Some((key, uid, email, exp)) = read_auth(&home) else {
        out.error = Some(tr("não logado — rode o login desta conta"));
        return out;
    };
    out.logged_in = true;
    out.email = email;
    if exp.is_some_and(|e| e < now_ms()) {
        out.error = Some(tr("token expirado — abra o grok nesta conta para renovar"));
        return out;
    }
    let resp = reqwest::Client::new()
        .get(BILLING_URL)
        .bearer_auth(key)
        .header("X-XAI-Token-Auth", "xai-grok-cli")
        .header("x-userid", uid)
        .header("User-Agent", "coliseu/0.1")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await;
    let v: Value = match resp {
        Ok(r) if r.status().is_success() => match r.json().await {
            Ok(v) => v,
            Err(e) => {
                out.error = Some(trf("resposta inválida: {e}", &[("e", &e)]));
                return out;
            }
        },
        Ok(r) => {
            out.error = Some(format!("HTTP {}", r.status()));
            return out;
        }
        Err(e) => {
            out.error = Some(e.to_string());
            return out;
        }
    };
    out.plan = v["subscriptionTier"].as_str().map(str::to_owned);
    let c = &v["config"];
    let period = &c["currentPeriod"];
    let percent = c["creditUsagePercent"].as_f64().or_else(|| {
        // Formato antigo: usado / limite (em centavos).
        let lim = c["monthlyLimit"]["val"].as_f64().filter(|l| *l > 0.0)?;
        Some(c["used"]["val"].as_f64().unwrap_or(0.0) / lim * 100.0)
    });
    // proto3 omite zero: com o período presente e sem porcentagem, o uso é 0%.
    let percent = percent.or_else(|| (!c.is_null()).then_some(0.0));
    out.period = Some(if period["type"].as_str().is_some_and(|t| t.contains("MONTH")) || period.is_null() && c["monthlyLimit"].is_object() {
        tr("mês")
    } else {
        tr("sem")
    });
    let resets = period["end"].as_str().or(c["billingPeriodEnd"].as_str()).map(str::to_owned);
    out.usage = percent.map(|p| Window { percent: p, resets_at: resets });
    out
}

fn ids() -> Vec<String> {
    let mut v = Vec::new();
    if default_home().join("auth.json").is_file() {
        v.push(DEFAULT_ID.to_owned());
    }
    let mut added: Vec<String> = fs::read_dir(added_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    added.sort();
    v.extend(added);
    v
}

/// Contas com uso (no máximo uma consulta a cada 3 min por conta, salvo `force`).
pub async fn list(force: bool) -> Vec<GrokAccount> {
    let mut out = Vec::new();
    for id in ids() {
        let cached = CACHE.lock().get(&id).cloned();
        let acc = match cached {
            Some((next, a)) if !force && now_ms() < next => a,
            prev => {
                let mut a = fetch(&id).await;
                // Falhou a consulta: mantém o último número bom.
                if a.usage.is_none() && a.logged_in {
                    if let Some((_, p)) = prev.filter(|(_, p)| p.usage.is_some()) {
                        a.usage = p.usage;
                        a.period = p.period;
                        a.plan = a.plan.or(p.plan);
                    }
                }
                CACHE.lock().insert(id.clone(), (now_ms() + INTERVAL_MS, a.clone()));
                a
            }
        };
        out.push(acc);
    }
    out
}

/// Pasta nova para o `grok login` de outra conta.
pub fn add() -> anyhow::Result<String> {
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
    let dir = added_dir().join(&id);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir.to_string_lossy().into_owned())
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    if id == DEFAULT_ID {
        anyhow::bail!("{}", tr("a conta padrão (~/.grok) sai com `grok logout`"));
    }
    if id.is_empty() || id.contains('/') || id.contains("..") {
        anyhow::bail!("{}", tr("id inválido"));
    }
    fs::remove_dir_all(added_dir().join(id))?;
    CACHE.lock().remove(id);
    Ok(())
}

/// O `grok` está instalado (no PATH do shell de login)?
pub fn installed() -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("grok").is_file() && !d.to_string_lossy().contains("cmux.app")))
        .unwrap_or(false)
        || crate::config::home().join(".grok/bin/grok").is_file()
        || crate::config::home().join(".local/bin/grok").is_file()
}

#[cfg(test)]
mod tests {
    #[test]
    fn rfc3339() {
        assert_eq!(super::chrono_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(super::chrono_ms("2026-11-26T12:00:00Z"), Some(1_795_694_400_000));
        assert_eq!(super::chrono_ms("2026-11-26T09:00:00.123-03:00"), Some(1_795_694_400_000));
    }
}
