use crate::{
    config::{self, Group, Proc},
    tmux,
};
use serde::Serialize;
use std::{collections::HashMap, path::Path, time::Duration};

pub const PREFIX: &str = "proc-";

const SHELLS: &[&str] = &["zsh", "bash", "sh", "fish", "dash", "ksh", "tcsh", "csh", "login"];

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProcStatus {
    pub alive: bool,
    pub running: bool,
    pub command: String,
    pub port: Option<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub name: String,
    pub cmd: String,
    pub cwd: String,
}

fn is_shell(command: &str) -> bool {
    SHELLS.contains(&command.trim_start_matches('-'))
}

pub fn status(procs: &[Proc]) -> HashMap<String, ProcStatus> {
    let panes = tmux::panes();
    procs
        .iter()
        .map(|p| {
            let name = tmux::session_name(&p.id);
            let st = match panes.get(&name) {
                Some(info) => {
                    let running = !info.command.is_empty() && !is_shell(&info.command);
                    let port = if running { detect_port(&tmux::capture_tail(&name, 400)) } else { None };
                    ProcStatus { alive: true, running, command: info.command.clone(), port }
                }
                None => ProcStatus::default(),
            };
            (p.id.clone(), st)
        })
        .collect()
}

fn running(id: &str) -> bool {
    let name = tmux::session_name(id);
    tmux::panes().get(&name).is_some_and(|i| !i.command.is_empty() && !is_shell(&i.command))
}

pub fn start(p: &Proc, env: &[(String, String)]) -> anyhow::Result<()> {
    let name = tmux::session_name(&p.id);
    if !tmux::has_session(&name) {
        tmux::new_session(&name, &config::resolve_cwd(&p.cwd), env, None)?;
        std::thread::sleep(Duration::from_millis(300));
    } else if running(&p.id) {
        return Ok(());
    }
    if !p.cmd.trim().is_empty() {
        tmux::send_line(&name, &p.cmd);
    }
    Ok(())
}

pub fn stop(id: &str) {
    let name = tmux::session_name(id);
    tmux::send_key(&name, "C-c");
    std::thread::sleep(Duration::from_millis(150));
    tmux::send_key(&name, "C-c");
}

pub fn remove(id: &str) {
    tmux::kill_session(&tmux::session_name(id));
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

pub fn detect_port(log: &str) -> Option<u16> {
    let text = strip_ansi(log);
    let mut found = None;
    for host in ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::]:", "[::1]:"] {
        let mut rest = text.as_str();
        while let Some(i) = rest.find(host) {
            let after = &rest[i + host.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(port) = digits.parse::<u16>() {
                if port >= 80 {
                    let pos = text.len() - after.len();
                    if found.is_none_or(|(at, _)| pos > at) {
                        found = Some((pos, port));
                    }
                }
            }
            rest = after;
        }
    }
    found.map(|(_, p)| p)
}

fn package_manager(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if dir.join("yarn.lock").exists() {
        "yarn"
    } else if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        "bun run"
    } else {
        "npm run"
    }
}

const SCRIPTS: &[&str] = &["dev", "start", "serve", "start:dev", "dev:local", "preview", "storybook"];

fn suggest_dir(dir: &Path, display: &str, out: &mut Vec<Suggestion>) {
    let label = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(pkg) = std::fs::read_to_string(dir.join("package.json")).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
        let pm = package_manager(dir);
        if let Some(scripts) = pkg["scripts"].as_object() {
            for s in SCRIPTS.iter().filter(|s| scripts.contains_key(**s)) {
                out.push(Suggestion { name: format!("{label} · {s}"), cmd: format!("{pm} {s}"), cwd: display.to_owned() });
            }
        }
    }
    if ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"].iter().any(|f| dir.join(f).is_file()) {
        out.push(Suggestion { name: format!("{label} · docker"), cmd: "docker compose up".into(), cwd: display.to_owned() });
    }
}

pub fn suggest(group: &Group) -> Vec<Suggestion> {
    let mut out = vec![];
    let mut dirs: Vec<String> = group.folders.clone();
    if !dirs.contains(&group.cwd) {
        dirs.insert(0, group.cwd.clone());
    }
    for d in dirs {
        let path = std::path::PathBuf::from(config::resolve_cwd(&d));
        let before = out.len();
        suggest_dir(&path, &d, &mut out);
        if out.len() > before {
            continue;
        }
        let mut kids: Vec<_> = std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        kids.sort();
        for k in kids.into_iter().take(60) {
            let name = k.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            suggest_dir(&k, &format!("{}/{name}", d.trim_end_matches('/')), &mut out);
        }
    }
    out
}
