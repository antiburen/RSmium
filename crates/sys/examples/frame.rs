//! Ventana con marco propio: barra de titulo pintada por la aplicacion, botones con Snap
//! Layouts, reaccion a raton, teclado, rueda, foco, tema y DPI.
//!
//! `cargo run -p rsm-sys --example frame` abre la ventana.
//! `cargo run -p rsm-sys --example frame -- --capture salida.png` la muestra sin activarla,
//! captura solo su contenido con PrintWindow, guarda un PNG y se cierra.

use rsm_sys::window::{
    Backdrop, Cursor, Event, EventLoop, Frame, FrameOptions, HitArea, HitTestConfig, Rect, SizeState, Window, WindowAttributes, WindowEvent, vk,
};
use std::time::Duration;

struct App {
    w: u32,
    h: u32,
    scale: f32,
    dark: bool,
    focused: bool,
    hover: Option<HitArea>,
    pointer: Option<(i32, i32)>,
    accent: u32,
    text_len: usize,
    scroll: f32,
    maximized: bool,
    pixels: Vec<u32>,
}

impl App {
    fn px(&self, dip: f32) -> i32 {
        (dip * self.scale).round() as i32
    }
    fn caption(&self) -> i32 {
        self.px(36.0)
    }
    fn button_w(&self) -> i32 {
        self.px(46.0)
    }
    fn buttons(&self) -> [(Rect, HitArea); 3] {
        let (bw, ch, w) = (self.button_w(), self.caption(), self.w as i32);
        [
            (Rect::new(w - 3 * bw, 0, bw, ch), HitArea::Minimize),
            (Rect::new(w - 2 * bw, 0, bw, ch), HitArea::Maximize),
            (Rect::new(w - bw, 0, bw, ch), HitArea::Close),
        ]
    }
    fn hit_test(&self) -> HitTestConfig {
        let mut regions: Vec<(Rect, HitArea)> = self.buttons().to_vec();
        // Una "pestana" cliente dentro de la barra, como en Chrome.
        regions.push((Rect::new(self.px(8.0), self.px(6.0), self.px(200.0), self.caption() - self.px(6.0)), HitArea::Client));
        HitTestConfig { caption_height: self.caption(), regions }
    }

    fn fill(&mut self, r: Rect, c: u32) {
        let Some(r) = r.intersect(&Rect::new(0, 0, self.w as i32, self.h as i32)) else { return };
        for y in r.y..r.y + r.height {
            let row = y as usize * self.w as usize;
            self.pixels[row + r.x as usize..row + (r.x + r.width) as usize].fill(c);
        }
    }

    fn render(&mut self) {
        self.pixels.resize(self.w as usize * self.h as usize, 0);
        let (bg, bar, fg, tab) = if self.dark {
            (0xFF20_2124, if self.focused { 0xFF35_363A } else { 0xFF2B_2C2F }, 0xFFE8_EAED, 0xFF20_2124)
        } else {
            (0xFFFF_FFFF, if self.focused { 0xFFDE_E1E6 } else { 0xFFF1_F3F4 }, 0xFF20_2124, 0xFFFF_FFFF)
        };
        let (w, h, ch) = (self.w as i32, self.h as i32, self.caption());
        self.fill(Rect::new(0, 0, w, h), bg);
        self.fill(Rect::new(0, 0, w, ch), bar);
        self.fill(Rect::new(self.px(8.0), self.px(6.0), self.px(200.0), ch - self.px(6.0)), tab);
        self.fill(Rect::new(self.px(20.0), self.px(16.0), self.px(16.0), self.px(16.0)), self.accent);
        for (r, area) in self.buttons() {
            if self.hover == Some(area) {
                self.fill(
                    r,
                    if area == HitArea::Close {
                        0xFFC4_2B1C
                    } else if self.dark {
                        0xFF4A_4B4F
                    } else {
                        0xFFC8_CBD0
                    },
                );
            }
            let (cx, cy, s) = (r.x + r.width / 2, r.y + r.height / 2, self.px(5.0));
            let t = self.px(1.0).max(1);
            match area {
                HitArea::Minimize => self.fill(Rect::new(cx - s, cy, 2 * s, t), fg),
                HitArea::Maximize => {
                    for e in [
                        Rect::new(cx - s, cy - s, 2 * s, t),
                        Rect::new(cx - s, cy + s - t, 2 * s, t),
                        Rect::new(cx - s, cy - s, t, 2 * s),
                        Rect::new(cx + s - t, cy - s, t, 2 * s),
                    ] {
                        self.fill(e, fg);
                    }
                    if self.maximized {
                        self.fill(Rect::new(cx - s + self.px(2.0), cy - s - self.px(2.0), 2 * s, t), fg);
                    }
                }
                _ => {
                    for i in -s..s {
                        self.fill(Rect::new(cx + i, cy + i, t, t), fg);
                        self.fill(Rect::new(cx + i, cy - i - 1, t, t), fg);
                    }
                }
            }
        }
        // Contenido: barra de "omnibox" cuya anchura crece con lo escrito y la rueda.
        let omni_w = (self.px(240.0) + self.text_len as i32 * self.px(8.0) + self.scroll as i32 * self.px(10.0)).clamp(self.px(40.0), w - self.px(32.0)).max(1);
        self.fill(Rect::new(self.px(16.0), ch + self.px(12.0), omni_w, self.px(28.0)), self.accent);
        if let Some((x, y)) = self.pointer {
            let s = self.px(24.0);
            self.fill(Rect::new(x - s / 2, y - s / 2, s, s), 0xFF1A_73E8);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let capture = args.iter().position(|a| a == "--capture").and_then(|i| args.get(i + 1)).cloned();

    let el = EventLoop::new().expect("bucle de eventos");
    let attrs = WindowAttributes {
        title: "RSmium - marco propio".into(),
        size: (720, 420),
        position: if capture.is_some() { Some((40, 40)) } else { None },
        frame: FrameOptions { backdrop: Backdrop::None, ..Default::default() },
        // En modo captura no se roba el foco.
        activate: capture.is_none(),
        accept_files: true,
        ..Default::default()
    };
    let win = Window::new(&el, &attrs).expect("ventana");
    let (w, h) = win.inner_size();
    let mut app = App {
        w,
        h,
        scale: win.scale_factor(),
        dark: win.is_dark(),
        focused: false,
        hover: None,
        pointer: None,
        accent: 0xFF8A_B4F8,
        text_len: 0,
        scroll: 0.0,
        maximized: false,
        pixels: Vec::new(),
    };
    win.set_hit_test(app.hit_test());
    let present = |app: &mut App, win: &Window| {
        app.render();
        let f = Frame { width: app.w, height: app.h, stride: app.w as usize, pixels: &app.pixels };
        if let Err(e) = win.present(&f, &[]) {
            eprintln!("present: {e}");
        }
    };
    present(&mut app, &win);
    println!("ventana {}x{} a {} ppp, refresco {:?} Hz", w, h, win.dpi(), win.refresh_rate());

    let timer = el.set_timer(Duration::from_millis(400)).expect("temporizador");
    let mut ticks = 0;
    el.run(|ev| match ev {
        Event::Timer(_) if capture.is_some() => {
            ticks += 1;
            if ticks == 1 {
                // Raton sintetico sobre el contenido (solo a nuestra ventana).
                win.simulate_mouse_move(app.w as i32 / 2, app.h as i32 / 2 + 40);
                app.hover = Some(HitArea::Close);
            } else if ticks == 2 {
                present(&mut app, &win);
            } else {
                let path = capture.as_deref().unwrap_or("captura.png");
                match win.capture() {
                    Ok(img) => {
                        std::fs::write(path, png(img.width, img.height, &img.pixels)).expect("escribir PNG");
                        println!("captura {}x{} guardada en {path}", img.width, img.height);
                    }
                    Err(e) => eprintln!("captura: {e}"),
                }
                el.kill_timer(timer);
                el.exit();
            }
        }
        Event::Window { event, .. } => match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized { width, height, state } => {
                if width > 0 && height > 0 {
                    app.w = width;
                    app.h = height;
                    app.maximized = state == SizeState::Maximized;
                    win.set_hit_test(app.hit_test());
                    present(&mut app, &win);
                }
            }
            WindowEvent::ScaleChanged { dpi } => app.scale = dpi as f32 / 96.0,
            WindowEvent::ThemeChanged { dark } => {
                app.dark = dark;
                present(&mut app, &win);
            }
            WindowEvent::Focused(f) => {
                app.focused = f;
                present(&mut app, &win);
            }
            WindowEvent::RedrawRequested => present(&mut app, &win),
            WindowEvent::MouseMove { x, y, area, .. } => {
                let hover = matches!(area, HitArea::Minimize | HitArea::Maximize | HitArea::Close).then_some(area);
                win.set_cursor(if area == HitArea::Client && y > app.caption() { Cursor::Text } else { Cursor::Arrow });
                if capture.is_none() || hover.is_some() {
                    app.hover = hover;
                }
                app.pointer = (area == HitArea::Client && y > app.caption()).then_some((x, y));
                present(&mut app, &win);
            }
            WindowEvent::MouseLeave => {
                if capture.is_none() {
                    app.hover = None;
                }
                app.pointer = None;
                present(&mut app, &win);
            }
            WindowEvent::MouseDown { clicks, .. } => {
                app.accent = if clicks >= 2 { 0xFFF2_8B82 } else { 0xFF81_C995 };
                present(&mut app, &win);
            }
            WindowEvent::Wheel { delta_y, .. } => {
                app.scroll += delta_y;
                present(&mut app, &win);
            }
            WindowEvent::Key(k) if k.pressed => match k.key {
                vk::F11 => win.set_fullscreen(!win.is_fullscreen()),
                vk::ESCAPE if win.is_fullscreen() => win.set_fullscreen(false),
                vk::BACK => {
                    app.text_len = app.text_len.saturating_sub(1);
                    present(&mut app, &win);
                }
                _ => {}
            },
            WindowEvent::Text(t) | WindowEvent::ImeCommit(t) => {
                app.text_len += t.chars().count();
                present(&mut app, &win);
            }
            WindowEvent::ImePreedit { .. } => {
                win.set_ime_cursor_area(Rect::new(app.px(16.0), app.caption() + app.px(12.0), app.px(8.0), app.px(28.0)));
            }
            WindowEvent::DroppedFiles { paths, .. } => println!("soltados: {paths:?}"),
            _ => {}
        },
        _ => {}
    })
    .expect("bucle");
    drop(win);
}

// ----- PNG minimo (deflate sin compresion) para guardar la captura -----
fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn png(w: u32, h: u32, px: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        for &p in &px[y * w as usize..(y + 1) * w as usize] {
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(u8::from(i + 1 == chunks.len()));
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}
