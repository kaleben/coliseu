//! macOS: prints pelo `screencapture` (vem no sistema). O painel e a área usam
//! pixels físicos, como no Linux; o `screencapture -R` usa pontos (pixel ÷ escala,
//! 2 no Retina). Monitores à esquerda/acima do principal têm coordenadas negativas.

use super::Monitor;
use image::RgbImage;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::AppHandle;

static N: AtomicU64 = AtomicU64::new(0);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// Sem a permissão de Gravação de Tela o `screencapture` não falha: devolve só o
/// papel de parede. Aqui pede ao macOS (abre o aviso do sistema) e avisa.
pub fn permissao() -> Result<(), String> {
    if unsafe { CGPreflightScreenCaptureAccess() } {
        return Ok(());
    }
    unsafe { CGRequestScreenCaptureAccess() };
    Err("o macOS precisa da permissão de Gravação de Tela para o Coliseu (Ajustes do Sistema → Privacidade e Segurança → Gravação de Tela); depois reabra o Coliseu".into())
}

/// Monitores em pixels físicos, com a escala de cada um.
pub fn monitores(app: &AppHandle) -> Vec<(Monitor, f64)> {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| (Monitor { x: m.position().x, y: m.position().y, w: m.size().width as i32, h: m.size().height as i32 }, m.scale_factor()))
        .collect()
}

/// Escala do monitor onde fica o centro do retângulo (pixels físicos).
fn escala_em(x: i32, y: i32, w: i32, h: i32) -> f64 {
    let Some(app) = crate::APP.get() else { return 2.0 };
    let (cx, cy) = (x + w / 2, y + h / 2);
    let ms = monitores(app);
    ms.iter()
        .find(|(m, _)| cx >= m.x && cx < m.x + m.w && cy >= m.y && cy < m.y + m.h)
        .or(ms.first())
        .map_or(2.0, |(_, s)| *s)
}

/// Print de um retângulo em pixels físicos (imagem do tamanho `w`×`h`).
pub fn ret(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage, String> {
    ret_com_escala(x, y, w, h, escala_em(x, y, w, h))
}

fn ret_com_escala(x: i32, y: i32, w: i32, h: i32, s: f64) -> Result<RgbImage, String> {
    if w <= 0 || h <= 0 {
        return Err("área vazia".into());
    }
    let pt = |v: i32| (v as f64 / s).round() as i64;
    let arq = std::env::temp_dir().join(format!("coliseu-print-{}-{}.png", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let ok = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png", &format!("-R{},{},{},{}", pt(x), pt(y), pt(w).max(1), pt(h).max(1))])
        .arg(&arq)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let img = ok.then(|| image::open(&arq).ok()).flatten();
    let _ = std::fs::remove_file(&arq);
    let img = img.ok_or("não deu para tirar o print da tela")?.to_rgb8();
    // No Retina vem em pixels; numa tela comum, em pontos: deixa no tamanho pedido.
    if img.width() as i32 != w || img.height() as i32 != h {
        return Ok(image::imageops::resize(&img, w as u32, h as u32, image::imageops::FilterType::Triangle));
    }
    Ok(img)
}

/// Print de todos os monitores numa imagem só e a origem dela (canto do monitor
/// mais à esquerda/acima, em pixels físicos).
pub fn tudo(ms: &[(Monitor, f64)]) -> Result<(RgbImage, (i32, i32)), String> {
    let x0 = ms.iter().map(|(m, _)| m.x).min().unwrap_or(0);
    let y0 = ms.iter().map(|(m, _)| m.y).min().unwrap_or(0);
    let x1 = ms.iter().map(|(m, _)| m.x + m.w).max().unwrap_or(1);
    let y1 = ms.iter().map(|(m, _)| m.y + m.h).max().unwrap_or(1);
    let mut tela = RgbImage::new((x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
    for (m, s) in ms {
        let img = ret_com_escala(m.x, m.y, m.w, m.h, *s)?;
        image::imageops::replace(&mut tela, &img, (m.x - x0) as i64, (m.y - y0) as i64);
    }
    Ok((tela, (x0, y0)))
}
