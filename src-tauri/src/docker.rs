use crate::i18n::{tr, trf};
use crate::config::{self, Group};
use serde::Serialize;
use std::{process::Command, time::Duration};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<u16>,
    pub project: Option<String>,
    pub service: Option<String>,
    pub workdir: Option<String>,
    pub group_id: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Docker {
    pub installed: bool,
    pub running: bool,
    pub error: Option<String>,
    pub containers: Vec<Container>,
}

const VERBS: &[&str] = &["start", "stop", "restart", "pause", "unpause", "rm"];

fn docker() -> Command {
    Command::new("docker")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn label<'a>(labels: &'a str, key: &str) -> Option<&'a str> {
    labels.split(',').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('=')).filter(|v| !v.is_empty())
}

fn host_ports(ports: &str) -> Vec<u16> {
    let mut out: Vec<u16> = ports
        .split(", ")
        .filter_map(|p| {
            let (host, _) = p.split_once("->")?;
            host.rsplit(':').next()?.split('-').next()?.parse().ok()
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn group_for(workdir: &str, groups: &[Group]) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for g in groups {
        let mut dirs = vec![g.cwd.as_str()];
        dirs.extend(g.folders.iter().map(String::as_str));
        for d in dirs {
            let root = config::resolve_cwd(d);
            let root = root.trim_end_matches('/');
            if root.is_empty() {
                continue;
            }
            let hit = workdir == root || workdir.starts_with(&format!("{root}/"));
            if hit && best.is_none_or(|(len, _)| root.len() > len) {
                best = Some((root.len(), &g.id));
            }
        }
    }
    best.map(|(_, id)| id.to_owned())
}

pub fn list(groups: &[Group]) -> Docker {
    let Some(o) = crate::platform::output_timeout(docker().args(["ps", "-a", "--no-trunc", "--format", "{{json .}}"]), Duration::from_secs(8)) else {
        let installed = docker().arg("--version").output().is_ok();
        return Docker { installed, error: installed.then(|| tr("o docker não respondeu")), ..Default::default() };
    };
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
        return Docker { installed: true, error: Some(err), ..Default::default() };
    }
    let containers = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
            let labels = s("Labels");
            let workdir = label(&labels, "com.docker.compose.project.working_dir").map(str::to_owned);
            Container {
                id: s("ID").chars().take(12).collect(),
                name: s("Names"),
                image: s("Image"),
                state: s("State"),
                status: s("Status"),
                ports: host_ports(&s("Ports")),
                project: label(&labels, "com.docker.compose.project").map(str::to_owned),
                service: label(&labels, "com.docker.compose.service").map(str::to_owned),
                group_id: workdir.as_deref().and_then(|w| group_for(w, groups)),
                workdir,
            }
        })
        .collect();
    Docker { installed: true, running: true, error: None, containers }
}

pub fn act(ids: &[String], verb: &str) -> Result<(), String> {
    if !VERBS.contains(&verb) {
        return Err(trf("ação desconhecida: {verb}", &[("verb", &verb)]));
    }
    if ids.is_empty() || !ids.iter().all(|i| valid_id(i)) {
        return Err(tr("container inválido"));
    }
    let mut cmd = docker();
    cmd.arg(verb);
    if verb == "rm" {
        cmd.arg("-f");
    }
    cmd.args(ids);
    let o = crate::platform::output_timeout(&mut cmd, Duration::from_secs(90)).ok_or_else(|| tr("o docker demorou demais para responder"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
    }
}

pub fn logs(id: &str, project: bool, tail: u32) -> Result<String, String> {
    if !valid_id(id) {
        return Err(tr("container inválido"));
    }
    let script = if project {
        "docker compose -p \"$2\" logs --no-color --tail \"$1\" 2>&1"
    } else {
        "docker logs --tail \"$1\" \"$2\" 2>&1"
    };
    let o = crate::platform::output_timeout(
        Command::new("sh").args(["-c", script, "sh", &tail.min(5000).to_string(), id]),
        Duration::from_secs(10),
    )
    .ok_or_else(|| tr("o docker demorou demais para responder"))?;
    Ok(crate::procs::strip_ansi(&String::from_utf8_lossy(&o.stdout)))
}

pub fn open_desktop() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").args(["-a", "Docker"]).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(tr("abra o Docker pelo sistema"))
    }
}
