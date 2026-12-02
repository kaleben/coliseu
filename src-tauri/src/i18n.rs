use std::{
    collections::HashMap,
    fmt::Display,
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock,
    },
};

static EN: LazyLock<HashMap<String, String>> = LazyLock::new(|| serde_json::from_str(include_str!("../../src/locales/en.json")).unwrap_or_default());

static ENGLISH: LazyLock<AtomicBool> = LazyLock::new(|| {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    AtomicBool::new(!lang.to_lowercase().starts_with("pt"))
});

pub fn set_lang(lang: &str) {
    ENGLISH.store(lang == "en", Ordering::Relaxed);
}

pub fn tr(pt: &str) -> String {
    if ENGLISH.load(Ordering::Relaxed) {
        if let Some(en) = EN.get(pt) {
            return en.clone();
        }
    }
    pt.to_owned()
}

pub fn trf(pt: &str, vars: &[(&str, &dyn Display)]) -> String {
    let mut s = tr(pt);
    for (k, v) in vars {
        s = s.replace(&format!("{{{k}}}"), &v.to_string());
    }
    s
}
