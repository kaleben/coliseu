use crate::{
    accounts, config,
    i18n::{tr, trf},
};
use std::{fs, path::Path, path::PathBuf};

pub const FUNC_ENV: &str = "BASH_FUNC_claude%%";

fn dir() -> PathBuf {
    config::config_dir().join("shell")
}

fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn refuse_with(msg: &str, var: &str) -> String {
    let msg = trf(msg, &[("dir", &"\u{0}")]);
    let (a, b) = msg.split_once('\u{0}').unwrap_or((&msg, ""));
    format!("printf '%s%s%s\\n' {} \"${var}\" {} >&2", sq(a), sq(b))
}

const MSG_OTHER_DIR: &str = "Coliseu: a pasta {dir} não é da conta deste terminal. Use a conta do grupo ou abra um terminal no grupo dessa conta.";
const MSG_OUTSIDE: &str = "Coliseu: a pasta {dir} não é de um projeto desta conta. Abra o terminal no projeto dela ou adicione a pasta ao projeto.";
const MSG_BLOCKED: &str = "Coliseu: este projeto não tem conta associada. Associe uma conta a ele para usar o Claude.";

fn func_body() -> String {
    let blocked = sq(&tr(MSG_BLOCKED));
    let refuse = refuse_with(MSG_OTHER_DIR, "_cs_got");
    let outside = refuse_with(MSG_OUTSIDE, "PWD");
    format!(
        r#"{{
  if [ -z "${{COLISEU_TERM_ACCOUNT:-}}" ]; then command claude "$@"; return; fi
  local _cs_kind= _cs_dir= _cs_acc= _cs_got="${{CLAUDE_CONFIG_DIR:-}}" _cs_g= _cs_a= _cs_r= _cs_best=-1 _cs_all=' ' _cs_mine=' ' _cs_na=0 _cs_nm=0
  {{ IFS= read -r _cs_kind; IFS= read -r _cs_dir; IFS= read -r _cs_acc; }} 2>/dev/null < "$COLISEU_TERM_ACCOUNT"
  case "$_cs_kind" in dir|store) ;; *) printf '%s\n' {blocked} >&2; return 1 ;; esac
  while IFS='{tab}' read -r _cs_g _cs_a _cs_r; do
    case "$PWD/" in "$_cs_r"/*) [ "${{#_cs_r}}" -gt "$_cs_best" ] && _cs_best=${{#_cs_r}} ;; esac
  done 2>/dev/null < "${{COLISEU_SCOPES:-/dev/null}}"
  while IFS='{tab}' read -r _cs_g _cs_a _cs_r; do
    [ "${{#_cs_r}}" -eq "$_cs_best" ] || continue
    case "$PWD/" in
      "$_cs_r"/*)
        case "$_cs_all" in *" $_cs_g "*) ;; *) _cs_all="$_cs_all$_cs_g "; _cs_na=$((_cs_na + 1)) ;; esac
        if [ "$_cs_a" = "$_cs_acc" ]; then
          case "$_cs_mine" in *" $_cs_g "*) ;; *) _cs_mine="$_cs_mine$_cs_g "; _cs_nm=$((_cs_nm + 1)) ;; esac
        fi ;;
    esac
  done 2>/dev/null < "${{COLISEU_SCOPES:-/dev/null}}"
  if [ "$_cs_nm" -eq 0 ] || [ "$_cs_nm" -ne "$_cs_na" ]; then {outside}; return 1; fi
  [ "${{_cs_got%/}}" = "$HOME/.claude" ] && _cs_got=
  if [ "$_cs_kind" = dir ]; then
    if [ -n "$_cs_got" ] && [ "${{_cs_got%/}}" != "${{_cs_dir%/}}" ]; then {refuse}; return 1; fi
    env -u CLAUDE_SECURESTORAGE_CONFIG_DIR CLAUDE_CONFIG_DIR="$_cs_dir" claude "$@"
  else
    if [ -n "$_cs_got" ]; then {refuse}; return 1; fi
    env -u CLAUDE_CONFIG_DIR {store}="$_cs_dir" claude "$@"
  fi
}}"#,
        store = accounts::ENV_VAR,
        tab = '\t',
    )
}

pub fn write_scopes(entries: &[(String, String, String)]) {
    let content: String = entries.iter().map(|(gid, acc, root)| format!("{gid}\t{acc}\t{root}\n")).collect();
    let path = accounts::scopes_path();
    if let Some(d) = path.parent() {
        let _ = fs::create_dir_all(d);
    }
    if let Err(e) = write_if_changed(&path, &content) {
        eprintln!("[coliseu] pastas dos projetos não gravadas: {e}");
    }
}

fn owner_ok(cwd: &str, account: &str) -> bool {
    let scopes = fs::read_to_string(accounts::scopes_path()).unwrap_or_default();
    let cwd = format!("{}/", cwd.trim_end_matches('/'));
    let hits: Vec<(&str, &str, &str)> = scopes
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            Some((it.next()?, it.next()?, it.next()?))
        })
        .filter(|(_, _, root)| cwd.starts_with(&format!("{root}/")))
        .collect();
    let Some(best) = hits.iter().map(|(_, _, r)| r.len()).max() else { return false };
    let top: Vec<_> = hits.into_iter().filter(|(_, _, r)| r.len() == best).collect();
    let all: std::collections::HashSet<&str> = top.iter().map(|(g, _, _)| *g).collect();
    let mine: std::collections::HashSet<&str> = top.iter().filter(|(_, a, _)| *a == account).map(|(g, _, _)| *g).collect();
    !mine.is_empty() && mine.len() == all.len()
}

pub fn check_launch(term_id: &str, cwd: &str) -> Result<(), String> {
    let spec = fs::read_to_string(accounts::term_account_path(term_id)).unwrap_or_default();
    let mut lines = spec.lines();
    let kind = lines.next().unwrap_or_default();
    let account = lines.nth(1).unwrap_or_default();
    if !matches!(kind, "dir" | "store") || account.is_empty() {
        return Err(tr(MSG_BLOCKED));
    }
    if !owner_ok(cwd, account) {
        return Err(trf(MSG_OUTSIDE, &[("dir", &cwd)]));
    }
    Ok(())
}

fn zsh_stage(own: &str, file: &str) -> String {
    zsh_stage_with(own, file, "")
}

fn zsh_stage_with(own: &str, file: &str, before: &str) -> String {
    format!(
        r#"if [ -n "${{COLISEU_USER_ZDOTDIR:-}}" ]; then export ZDOTDIR=$COLISEU_USER_ZDOTDIR; else unset ZDOTDIR; fi
{before}[ -r "${{ZDOTDIR:-$HOME}}/{file}" ] && . "${{ZDOTDIR:-$HOME}}/{file}"
export COLISEU_USER_ZDOTDIR=${{ZDOTDIR:-}}
export ZDOTDIR={own}
"#
    )
}

const ZSH_RESTORE: &str = r#"if [ -n "${COLISEU_USER_ZDOTDIR:-}" ]; then export ZDOTDIR=$COLISEU_USER_ZDOTDIR; else unset ZDOTDIR; fi
unset COLISEU_USER_ZDOTDIR
"#;

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|c| c == content) {
        return Ok(());
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, content)?;
    fs::rename(tmp, path)
}

fn zshrc_system_fix(own: &Path) -> String {
    format!(
        r#"[ "${{HISTFILE:-}}" = {hist} ] && HISTFILE="${{ZDOTDIR:-$HOME}}/.zsh_history"
[[ -r ${{ZDOTDIR:-$HOME}}/.zkbd/${{TERM}}-${{VENDOR}} ]] && source ${{ZDOTDIR:-$HOME}}/.zkbd/${{TERM}}-${{VENDOR}}
"#,
        hist = sq(&own.join(".zsh_history").to_string_lossy())
    )
}

fn ensure_zdotdir() -> std::io::Result<PathBuf> {
    let d = dir().join("zsh");
    fs::create_dir_all(&d)?;
    let own = sq(&d.to_string_lossy());
    let func = d.join("claude.zsh");
    write_if_changed(&func, &format!("unalias claude 2>/dev/null\nfunction claude {}\n", func_body()))?;
    write_if_changed(&d.join(".zshenv"), &zsh_stage(&own, ".zshenv"))?;
    write_if_changed(&d.join(".zprofile"), &zsh_stage(&own, ".zprofile"))?;
    let rc = format!(
        "{}. {}\nif [[ ! -o login ]]; then\n{ZSH_RESTORE}fi\n",
        zsh_stage_with(&own, ".zshrc", &zshrc_system_fix(&d)),
        sq(&func.to_string_lossy())
    );
    write_if_changed(&d.join(".zshrc"), &rc)?;
    write_if_changed(&d.join(".zlogin"), &format!("{}{ZSH_RESTORE}", zsh_stage(&own, ".zlogin")))?;
    Ok(d)
}

pub fn refresh() {
    if let Err(e) = ensure_zdotdir() {
        eprintln!("[coliseu] integração do zsh não gravada: {e}");
    }
}

pub fn term_env(term_id: &str) -> Vec<(String, String)> {
    let mut env = accounts::term_env(term_id);
    env.push(("COLISEU_TERM_ACCOUNT".into(), accounts::term_account_path(term_id).to_string_lossy().into_owned()));
    env.push(("COLISEU_SCOPES".into(), accounts::scopes_path().to_string_lossy().into_owned()));
    env.push((FUNC_ENV.into(), format!("() {}", func_body())));
    match ensure_zdotdir() {
        Ok(zd) => {
            let zd = zd.to_string_lossy().into_owned();
            let user = std::env::var("ZDOTDIR").ok().filter(|z| *z != zd).unwrap_or_default();
            env.push(("COLISEU_USER_ZDOTDIR".into(), user));
            env.push(("ZDOTDIR".into(), zd));
        }
        Err(e) => eprintln!("[coliseu] integração do zsh não gravada: {e}"),
    }
    env
}





