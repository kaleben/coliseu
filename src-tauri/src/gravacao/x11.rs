//! Captura no X11: janela ativa e título, eventos XInput2 "raw" (cliques,
//! teclas, scroll — de qualquer janela, sem root) e print do retângulo da
//! janela ativa. Ver docs/GRAVACAO_SPEC.md.
use crate::i18n::{tr, trf};
use image::RgbImage;
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageFormat, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// O que aconteceu na tela (só o tipo: nunca qual tecla).
pub enum Sinal {
    Janela,
    Clique,
    Tecla,
    Scroll,
}

pub struct Janela {
    pub id: Window,
    pub app: String,
    pub titulo: String,
    pub pid: u32,
}

pub struct X11 {
    conn: RustConnection,
    root: Window,
    largura: u16,
    altura: u16,
    ativa: Window,
    /// Título atual da janela ativa: o Chrome regrava o título sem mudar o texto.
    titulo: String,
    a_active: u32,
    a_name: u32,
    a_utf8: u32,
    a_pid: u32,
    a_frame: u32,
    a_gtk_frame: u32,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl X11 {
    pub fn conectar() -> Result<Self, String> {
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") {
            return Err(tr("a gravação de etapas funciona só na sessão X11 (você está no Wayland)"));
        }
        let (conn, n) = x11rb::connect(None).map_err(|e| trf("sem acesso à tela (X11): {e}", &[("e", &e)]))?;
        let s = &conn.setup().roots[n];
        let (root, largura, altura) = (s.root, s.width_in_pixels, s.height_in_pixels);
        let atom = |nome: &str| -> Result<u32, String> {
            Ok(conn.intern_atom(false, nome.as_bytes()).map_err(err)?.reply().map_err(err)?.atom)
        };
        let mut x = X11 {
            root,
            largura,
            altura,
            ativa: 0,
            titulo: String::new(),
            a_active: atom("_NET_ACTIVE_WINDOW")?,
            a_name: atom("_NET_WM_NAME")?,
            a_utf8: atom("UTF8_STRING")?,
            a_pid: atom("_NET_WM_PID")?,
            a_frame: atom("_NET_FRAME_EXTENTS")?,
            a_gtk_frame: atom("_GTK_FRAME_EXTENTS")?,
            conn,
        };
        x.conn
            .change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))
            .map_err(err)?;
        x.conn.xinput_xi_query_version(2, 0).map_err(err)?.reply().map_err(|e| trf("XInput2 indisponível: {e}", &[("e", &e)]))?;
        x.conn
            .xinput_xi_select_events(
                root,
                &[xinput::EventMask {
                    deviceid: xinput::Device::ALL_MASTER.into(),
                    mask: vec![xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_BUTTON_PRESS],
                }],
            )
            .map_err(err)?;
        x.seguir_ativa();
        x.conn.flush().map_err(err)?;
        Ok(x)
    }

    fn prop32(&self, w: Window, a: u32) -> Vec<u32> {
        self.conn
            .get_property(false, w, a, AtomEnum::ANY, 0, 16)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn texto(&self, w: Window, a: u32, tipo: u32) -> String {
        self.conn
            .get_property(false, w, a, tipo, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default()
    }

    fn titulo_de(&self, w: Window) -> String {
        let t = self.texto(w, self.a_name, self.a_utf8);
        if t.is_empty() {
            self.texto(w, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
        } else {
            t
        }
    }

    /// Passa a ouvir as mudanças de título da janela que ficou ativa.
    fn seguir_ativa(&mut self) {
        self.ativa = self.prop32(self.root, self.a_active).first().copied().unwrap_or(0);
        self.titulo = if self.ativa != 0 { self.titulo_de(self.ativa) } else { String::new() };
        if self.ativa != 0 {
            let _ = self
                .conn
                .change_window_attributes(self.ativa, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
        }
    }

    /// Lê os eventos pendentes, sem esperar.
    pub fn sinais(&mut self) -> Result<Vec<Sinal>, String> {
        let mut out = vec![];
        while let Some(ev) = self.conn.poll_for_event().map_err(|e| trf("conexão com a tela caiu: {e}", &[("e", &e)]))? {
            match ev {
                Event::PropertyNotify(p) if p.window == self.root && p.atom == self.a_active => {
                    self.seguir_ativa();
                    out.push(Sinal::Janela);
                }
                Event::PropertyNotify(p) if p.window == self.ativa && (p.atom == self.a_name || p.atom == u32::from(AtomEnum::WM_NAME)) => {
                    // Só conta se o texto do título mudou de verdade.
                    let t = self.titulo_de(self.ativa);
                    if t != self.titulo {
                        self.titulo = t;
                        out.push(Sinal::Janela);
                    }
                }
                Event::XinputRawButtonPress(b) => out.push(if (4..=7).contains(&b.detail) { Sinal::Scroll } else { Sinal::Clique }),
                Event::XinputRawKeyPress(_) => out.push(Sinal::Tecla),
                _ => {}
            }
        }
        let _ = self.conn.flush();
        Ok(out)
    }

    pub fn janela(&self) -> Option<Janela> {
        let w = self.prop32(self.root, self.a_active).first().copied().filter(|w| *w != 0)?;
        let titulo = self.titulo_de(w);
        // WM_CLASS = "instância\0Classe\0": a classe é o nome do app.
        let class = self.texto(w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into());
        let app = class.split('\0').filter(|s| !s.is_empty()).last().unwrap_or("").to_owned();
        let pid = self.prop32(w, self.a_pid).first().copied().unwrap_or(0);
        Some(Janela { id: w, app, titulo, pid })
    }

    /// Print do retângulo da janela na tela (com a moldura, sem a sombra do GTK).
    pub fn print(&self, w: Window) -> Result<RgbImage, String> {
        let g = self.conn.get_geometry(w).map_err(err)?.reply().map_err(err)?;
        let t = self.conn.translate_coordinates(w, self.root, 0, 0).map_err(err)?.reply().map_err(err)?;
        let (mut x, mut y, mut wd, mut ht) = (t.dst_x as i32, t.dst_y as i32, g.width as i32, g.height as i32);
        // Moldura do gerenciador de janelas: [esquerda, direita, topo, base].
        if let [l, r, tp, b] = self.prop32(w, self.a_frame)[..] {
            (x, y, wd, ht) = (x - l as i32, y - tp as i32, wd + (l + r) as i32, ht + (tp + b) as i32);
        }
        // Apps com moldura própria (Chrome, apps GTK) incluem a sombra: tira.
        if let [l, r, tp, b] = self.prop32(w, self.a_gtk_frame)[..] {
            (x, y, wd, ht) = (x + l as i32, y + tp as i32, wd - (l + r) as i32, ht - (tp + b) as i32);
        }
        self.ret(x, y, wd, ht)
    }

    /// Print de um retângulo da tela (coordenadas da área de todos os monitores).
    pub fn ret(&self, x: i32, y: i32, wd: i32, ht: i32) -> Result<RgbImage, String> {
        // Recorta na área da tela.
        let (x0, y0) = (x.max(0), y.max(0));
        let x1 = (x + wd).min(self.largura as i32);
        let y1 = (y + ht).min(self.altura as i32);
        if x1 - x0 < 16 || y1 - y0 < 16 {
            return Err(tr("área fora da tela"));
        }
        let (wd, ht) = ((x1 - x0) as u32, (y1 - y0) as u32);
        let img = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, x0 as i16, y0 as i16, wd as u16, ht as u16, !0)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        // Tela de 24/32 bits: 4 bytes por pixel, em ordem BGRX.
        if img.data.len() < (wd * ht * 4) as usize {
            return Err(trf("formato de tela não suportado ({bits} bits)", &[("bits", &img.depth)]));
        }
        let mut rgb = RgbImage::new(wd, ht);
        for (i, p) in rgb.pixels_mut().enumerate() {
            let o = i * 4;
            *p = image::Rgb([img.data[o + 2], img.data[o + 1], img.data[o]]);
        }
        Ok(rgb)
    }

    /// Print de todos os monitores (para congelar a tela no painel).
    pub fn tudo(&self) -> Result<RgbImage, String> {
        self.ret(0, 0, self.largura as i32, self.altura as i32)
    }

    /// Onde está o mouse.
    pub fn mouse(&self) -> (i32, i32) {
        self.conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (r.root_x as i32, r.root_y as i32))
            .unwrap_or((0, 0))
    }
}
