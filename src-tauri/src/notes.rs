use crate::i18n::tr;
use crate::config;
use serde_json::Value;
use std::{fs, path::PathBuf};

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn path_of(group_id: &str) -> Result<PathBuf, String> {
    if !valid_id(group_id) {
        return Err(tr("projeto inválido"));
    }
    let dir = config::config_dir().join("notes");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!("{group_id}.json")))
}

pub fn get(group_id: &str) -> Result<Value, String> {
    let p = path_of(group_id)?;
    match fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!({ "pages": [] })),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save(group_id: &str, data: &Value) -> Result<(), String> {
    if !data.is_object() {
        return Err(tr("formato inválido"));
    }
    let p = path_of(group_id)?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn remove(group_id: &str) {
    if let Ok(p) = path_of(group_id) {
        let _ = fs::remove_file(p);
    }
}
