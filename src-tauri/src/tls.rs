//! HTTPS pelo Tailscale (docs/NOTIFY_SPEC.md): certificado Let's Encrypt
//! emitido pelo `tailscale cert` para o nome da máquina na tailnet.
//!
//! Arquivos em ~/.local/share/coliseu/tls/ (a chave fica com permissão 600).
//! O `tailscale cert` só busca um novo quando o atual está perto de vencer,
//! então chamá-lo na abertura e uma vez por dia basta para renovar.

use crate::i18n::trf;
use std::path::PathBuf;

pub struct CertFiles {
    pub cert: PathBuf,
    pub key: PathBuf,
}

fn dir() -> PathBuf {
    crate::accounts::base().join("tls")
}

/// `tailscale status --json` com limite de 3 s (um tailscaled travado não pode
/// travar a abertura do app nem as configurações).
pub fn status_json() -> Option<serde_json::Value> {
    let mut cmd = std::process::Command::new(crate::platform::tailscale_bin());
    let out = crate::platform::output_timeout(cmd.args(["status", "--json"]), std::time::Duration::from_secs(3))?;
    serde_json::from_slice(&out.stdout).ok()
}

/// IPv4 desta máquina no Tailscale.
pub fn ipv4() -> Option<String> {
    let v = status_json()?;
    v["Self"]["TailscaleIPs"].as_array()?.iter().filter_map(|x| x.as_str()).find(|ip| ip.starts_with("100.")).map(str::to_owned)
}

/// Nome da máquina na tailnet (ex.: "pc.tailXXXX.ts.net"), se o HTTPS estiver liberado nela.
pub fn dns_name() -> Option<String> {
    let v = status_json()?;
    let name = v["Self"]["DNSName"].as_str()?.trim_end_matches('.').to_owned();
    let allowed = v["CertDomains"].as_array()?.iter().any(|d| d.as_str() == Some(name.as_str()));
    allowed.then_some(name)
}

/// Garante um certificado válido para `name` (emite/renova se preciso).
pub fn ensure(name: &str) -> Result<CertFiles, String> {
    use std::os::unix::fs::PermissionsExt;
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
    let files = CertFiles { cert: d.join("cert.pem"), key: d.join("key.pem") };
    let out = std::process::Command::new(crate::platform::tailscale_bin())
        .arg("cert")
        .arg("--cert-file")
        .arg(&files.cert)
        .arg("--key-file")
        .arg(&files.key)
        .arg(name)
        .output()
        .map_err(|e| format!("tailscale: {e}"))?;
    let _ = std::fs::set_permissions(&files.key, std::fs::Permissions::from_mode(0o600));
    if !out.status.success() {
        // Falhou a renovação mas há um certificado de antes: segue com ele.
        if files.cert.exists() && files.key.exists() {
            eprintln!("[coliseu] tailscale cert: {}", String::from_utf8_lossy(&out.stderr).trim());
            return Ok(files);
        }
        return Err(trf("tailscale cert falhou: {erro}", &[("erro", &String::from_utf8_lossy(&out.stderr).trim())]));
    }
    Ok(files)
}
