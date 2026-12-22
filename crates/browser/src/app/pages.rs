//! Paginas internas (nueva pestana, historial, marcadores, descargas, ajustes, borrar datos),
//! paginas de error y avisos, y las burbujas de informacion del sitio y de descargas.
//! Las dibuja el navegador: ningun renderer interviene.

use super::Shared;
use super::cmd::{PageAction, SettingChange};
use super::nav::ErrorKind;
use super::tab::{Internal, Security, View};
use super::window::*;
use crate::profile::{self, SEARCH_ENGINES};
use crate::strings as s;
use crate::ui::{Align, Icon, Painter, origin, theme::Theme};
use rsm_gfx::{Color, Rect};

mod passwords;

type P<'a> = Painter<'a, Hit>;

/// Contexto de dibujo de una pagina con desplazamiento y acciones.
struct Pg<'a, 'b, 'c> {
    p: &'a mut P<'b>,
    t: &'a Theme,
    c: Rect,
    oy: f32,
    actions: &'a mut Vec<PageAction>,
    hover: Option<Hit>,
    base: usize,
    _w: &'c BrowserWindow,
}

impl Pg<'_, '_, '_> {
    /// Rectangulo de pagina (y relativa al inicio) a pantalla.
    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y + self.oy, w, h)
    }
    fn visible(&self, r: &Rect) -> bool {
        r.bottom() > self.c.y && r.y < self.c.bottom()
    }
    /// Registra una accion; devuelve si el raton esta encima.
    fn act(&mut self, r: Rect, a: PageAction) -> bool {
        let i = self.base + self.actions.len();
        self.actions.push(a);
        let clipped = r.intersect(&self.c);
        if !clipped.is_empty() {
            self.p.hit(clipped, Hit::Page(i));
        }
        self.hover == Some(Hit::Page(i))
    }
    fn text(&mut self, txt: &str, r: Rect, size: f32, col: Color, bold: bool) -> f32 {
        if !self.visible(&r) {
            return 0.0;
        }
        self.p.text_in(txt, r, size, col, bold, Align::Left)
    }
    fn button(&mut self, r: Rect, label: &str, a: PageAction, primary: bool) {
        let hot = self.act(r, a);
        let t = self.t;
        if primary {
            self.p.rrect(r, r.h / 2.0, t.accent);
            if hot {
                self.p.rrect(r, r.h / 2.0, t.button_hover);
            }
            self.p.text_in(label, r, 13.0, t.on_accent, true, Align::Center);
        } else {
            self.p.stroke_rrect(r, r.h / 2.0, 1.0, t.separator);
            if hot {
                self.p.rrect(r, r.h / 2.0, t.button_hover);
            }
            self.p.text_in(label, r, 13.0, t.accent, true, Align::Center);
        }
    }
    fn link(&mut self, r: Rect, label: &str, a: PageAction) {
        let hot = self.act(r, a);
        let t = self.t;
        let w = self.p.text_in(label, r, 13.0, t.link, false, Align::Left);
        if hot {
            self.p.rect(Rect::new(r.x, r.y + r.h - 6.0, w, 1.0), t.link);
        }
    }
    fn toggle(&mut self, r: Rect, label: &str, on: bool, a: PageAction) {
        let hot = self.act(r, a);
        let t = self.t;
        if hot {
            self.p.rect(r, t.menu_hover);
        }
        self.p.text_in(label, Rect::new(r.x + 16.0, r.y, r.w - 80.0, r.h), 13.0, t.text, false, Align::Left);
        let sw = Rect::new(r.right() - 52.0, r.y + (r.h - 18.0) / 2.0, 34.0, 18.0);
        self.p.rrect(sw, 9.0, if on { t.accent } else { t.separator });
        let kx = if on { sw.right() - 16.0 } else { sw.x + 2.0 };
        self.p.circle(kx + 7.0, sw.y + 9.0, 7.0, if on { t.on_accent } else { t.menu });
    }
    fn radio(&mut self, r: Rect, label: &str, on: bool, a: PageAction) {
        let hot = self.act(r, a);
        let t = self.t;
        if hot {
            self.p.rect(r, t.menu_hover);
        }
        let cx = r.x + 26.0;
        let cy = r.y + r.h / 2.0;
        self.p.circle(cx, cy, 8.0, if on { t.accent } else { t.text_dim });
        self.p.circle(cx, cy, 6.5, t.card);
        if on {
            self.p.circle(cx, cy, 4.0, t.accent);
        }
        self.p.text_in(label, Rect::new(r.x + 46.0, r.y, r.w - 56.0, r.h), 13.0, t.text, false, Align::Left);
    }
    fn check(&mut self, r: Rect, label: &str, on: bool, a: PageAction) {
        let hot = self.act(r, a);
        let t = self.t;
        if hot {
            self.p.rect(r, t.menu_hover);
        }
        let b = Rect::new(r.x + 18.0, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0);
        if on {
            self.p.rrect(b, 3.0, t.accent);
            self.p.icon(Icon::Check, b, t.on_accent);
        } else {
            self.p.stroke_rrect(b, 3.0, 2.0, t.text_dim);
        }
        self.p.text_in(label, Rect::new(r.x + 46.0, r.y, r.w - 56.0, r.h), 13.0, t.text, false, Align::Left);
    }
    fn card(&mut self, r: Rect) {
        let t = self.t;
        self.p.rrect(r, 12.0, t.card);
    }
}

/// Fecha civil (UTC) de un instante Unix: (ano, mes, dia, hora, minuto).
pub fn civil(ts: i64) -> (i64, u32, u32, u32, u32) {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (secs / 3600) as u32, ((secs % 3600) / 60) as u32)
}

/// Segundos que se suman a un instante UTC para tener la hora local, con el horario de
/// verano que corresponda a ese instante. Se recuerdan por cuartos de hora durante un minuto:
/// una pagina consulta muchos instantes seguidos.
pub fn local_offset(ts: i64) -> i64 {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<(Option<std::time::Instant>, HashMap<i64, i64>)> = RefCell::new((None, HashMap::new()));
    }
    let key = ts.div_euclid(900);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.0.is_none_or(|t| t.elapsed().as_secs() >= 60) || c.1.len() >= 4096 {
            *c = (Some(std::time::Instant::now()), HashMap::new());
        }
        *c.1.entry(key).or_insert_with(|| rsm_sys::time::offsets_at(ts.saturating_mul(1000)).map_or(0, |o| i64::from(o.total_minutes) * 60))
    })
}

/// Fecha civil en la hora local de Windows: (ano, mes, dia, hora, minuto).
pub fn local_civil(ts: i64) -> (i64, u32, u32, u32, u32) {
    civil(ts.saturating_add(local_offset(ts)))
}

/// Dia local de un instante, contado desde 1970-01-01.
pub fn local_day(ts: i64) -> i64 {
    ts.saturating_add(local_offset(ts)).div_euclid(86_400)
}

pub fn date_label(ts: i64) -> String {
    let today = local_day(profile::now());
    let day = local_day(ts);
    let (y, m, d, _, _) = local_civil(ts);
    match today - day {
        0 => s::TODAY.into(),
        1 => s::YESTERDAY.into(),
        _ => format!("{d:02}/{m:02}/{y}"),
    }
}

fn host_of(u: &str) -> String {
    rsm_url::Url::parse(u).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| u.to_string())
}

/// Dibuja la pagina interna o de error de la pestana activa en `c`.
pub fn paint(p: &mut P, w: &BrowserWindow, sh: &Shared, t: &Theme, c: Rect, actions: &mut Vec<PageAction>) {
    let tab = w.tab();
    p.rect(c, t.content);
    p.b.push_clip_rect(c);
    let mut g = Pg { p: &mut *p, t, c, oy: c.y - tab.scroll, actions, hover: w.hover, base: 0, _w: w };
    match &tab.view {
        View::Internal(Internal::NewTab) => new_tab(&mut g, w, sh),
        View::Internal(Internal::History) => history(&mut g, w, sh),
        View::Internal(Internal::Bookmarks) => bookmarks(&mut g, sh),
        View::Internal(Internal::Downloads) => downloads(&mut g, w, sh),
        View::Internal(Internal::Settings) => settings(&mut g, w, sh),
        View::Internal(Internal::ClearData) => clear_data(&mut g, w),
        View::Internal(Internal::Passwords) => passwords::passwords(&mut g, w, sh),
        View::Internal(Internal::Addresses) => passwords::addresses(&mut g, w, sh),
        View::Error(e) => error(&mut g, w, e),
        View::Unloaded => {
            let cw = 560.0f32.min(c.w - 48.0);
            let x = c.x + (c.w - cw) / 2.0;
            g.p.icon(Icon::Document, g.r(x, 120.0, 48.0, 48.0), t.text_dim);
            g.text(s::UNLOADED_TITLE, g.r(x, 190.0, cw, 30.0), 20.0, t.text, false);
            let url = tab.url().map(|u| u.as_str().to_string()).unwrap_or_default();
            g.text(&url, g.r(x, 226.0, cw, 22.0), 13.0, t.text_dim, false);
            let b = g.r(x, 270.0, 150.0, 36.0);
            g.button(b, s::RELOAD, PageAction::Reload, true);
        }
        View::Blank | View::Web => {}
    }
    p.b.pop_clip();
}

fn column(c: Rect, max: f32) -> (f32, f32) {
    let w = max.min(c.w - 48.0).max(200.0);
    (c.x + (c.w - w) / 2.0, w)
}

fn page_title(g: &mut Pg, x: f32, w: f32, title: &str) -> f32 {
    let t = g.t;
    let r = g.r(x, 24.0, w, 40.0);
    g.text(title, r, 22.0, t.text, false);
    76.0
}

fn new_tab(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let c = g.c;
    let (x, cw) = column(c, 620.0);
    if w.incognito {
        let ic = g.r(c.x + c.w / 2.0 - 40.0, 70.0, 80.0, 80.0);
        g.p.icon(Icon::Incognito, ic, t.text_dim);
        let r = g.r(x, 170.0, cw, 36.0);
        g.p.text_in(s::INCOGNITO_TITLE, r, 24.0, t.text, false, Align::Center);
        let y = 230.0 + g.oy;
        g.p.paragraph(s::INCOGNITO_TEXT, x, y, cw, 13.0, t.text_dim, 21.0);
        return;
    }
    let top = (c.h * 0.18).clamp(40.0, 180.0);
    let r = g.r(x, top, cw, 60.0);
    g.p.text_in(s::APP_NAME, r, 44.0, t.accent, true, Align::Center);
    let bw = cw.min(560.0);
    let br = g.r(c.x + (c.w - bw) / 2.0, top + 84.0, bw, 46.0);
    let hot = g.act(br, PageAction::FocusOmnibox);
    g.p.shadow(br, 23.0, 6.0, t.shadow);
    g.p.rrect(br, 23.0, if hot { t.omnibox_hover } else { t.omnibox });
    g.p.icon(Icon::Search, Rect::new(br.x + 16.0, br.y + 13.0, 20.0, 20.0), t.icon);
    let (engine, _) = sh.profile.settings.engine();
    g.p.text_in(&s::omnibox_placeholder(&engine), Rect::new(br.x + 48.0, br.y, br.w - 64.0, br.h), 14.0, t.text_dim, false, Align::Left);
    // Mas visitados: casillas con la inicial (sin pedir iconos a la red).
    let tops = sh.profile.history.top_sites(8);
    if tops.is_empty() {
        return;
    }
    let tile = 112.0;
    let per_row = ((cw / tile).floor() as usize).clamp(1, 4);
    let tx0 = c.x + (c.w - per_row as f32 * tile) / 2.0;
    for (i, e) in tops.iter().enumerate() {
        let (row, col) = (i / per_row, i % per_row);
        let r = g.r(tx0 + col as f32 * tile, top + 170.0 + row as f32 * 120.0, tile - 8.0, 110.0);
        let hot = g.act(r, PageAction::Open(e.url.clone()));
        if hot {
            g.p.rrect(r, 10.0, t.button_hover);
        }
        let host = host_of(&e.url);
        let letter: String = host.trim_start_matches("www.").chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let cx = r.x + r.w / 2.0;
        g.p.circle(cx, r.y + 34.0, 24.0, t.omnibox);
        g.p.text_in(&letter, Rect::new(cx - 24.0, r.y + 10.0, 48.0, 48.0), 18.0, t.text, true, Align::Center);
        let label = if e.title.is_empty() || e.title == e.url { host } else { e.title.clone() };
        g.p.text_in(&label, Rect::new(r.x + 6.0, r.y + 66.0, r.w - 12.0, 24.0), 12.0, t.text, false, Align::Center);
    }
}

fn history(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let (x, cw) = column(g.c, 760.0);
    let mut y = page_title(g, x, cw, s::HISTORY);
    // Campo de busqueda local.
    let f = g.r(x, y, cw.min(480.0), 36.0);
    let focused = w.focus == Focus::PageField;
    g.p.rrect(f, 18.0, t.omnibox);
    if focused {
        g.p.stroke_rrect(f, 18.0, 2.0, t.focus_ring);
    }
    g.p.icon(Icon::Search, Rect::new(f.x + 12.0, f.y + 9.0, 18.0, 18.0), t.icon);
    let q = w.page_ui.search.text.clone();
    let tw = if q.is_empty() && !focused {
        g.p.text_in(s::SEARCH_HISTORY, Rect::new(f.x + 40.0, f.y, f.w - 50.0, f.h), 13.0, t.text_dim, false, Align::Left);
        0.0
    } else {
        g.p.text_in(&q, Rect::new(f.x + 40.0, f.y, f.w - 50.0, f.h), 13.0, t.text, false, Align::Left)
    };
    if focused {
        g.p.rect(Rect::new(f.x + 40.0 + tw, f.y + 9.0, 1.0, 18.0), t.text);
    }
    let fc = f.intersect(&g.c);
    if !fc.is_empty() {
        g.p.hit(fc, Hit::PageField);
    }
    let lr = g.r(x + cw - 230.0, y, 230.0, 36.0);
    g.link(lr, s::CLEAR_DATA_LINK, PageAction::Open(Internal::ClearData.url().into()));
    y += 56.0;
    let ql = q.to_lowercase();
    let mut entries: Vec<&profile::HistoryEntry> =
        sh.profile.history.entries().iter().filter(|e| ql.is_empty() || e.url.to_lowercase().contains(&ql) || e.title.to_lowercase().contains(&ql)).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.last_visit));
    if w.incognito {
        g.text(s::HISTORY_INCOGNITO, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        return;
    }
    if entries.is_empty() {
        g.text(s::HISTORY_EMPTY, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        return;
    }
    let mut last_day = i64::MIN;
    for e in entries.iter().take(2000) {
        let day = local_day(e.last_visit);
        if day != last_day {
            last_day = day;
            y += 8.0;
            let r = g.r(x, y, cw, 30.0);
            g.text(&date_label(e.last_visit), r, 14.0, t.text, true);
            y += 34.0;
        }
        let row = g.r(x, y, cw, 36.0);
        y += 36.0;
        if !g.visible(&row) {
            continue;
        }
        let hot = g.act(Rect::new(row.x, row.y, row.w - 44.0, row.h), PageAction::Open(e.url.clone()));
        if hot {
            g.p.rrect(row, 6.0, t.menu_hover);
        }
        let (_, _, _, hh, mm) = local_civil(e.last_visit);
        g.p.text_in(&format!("{hh:02}:{mm:02}"), Rect::new(row.x + 8.0, row.y, 50.0, row.h), 12.0, t.text_dim, false, Align::Left);
        g.p.icon(Icon::Globe, Rect::new(row.x + 64.0, row.y + 10.0, 16.0, 16.0), t.icon);
        let title = if e.title.is_empty() { e.url.clone() } else { e.title.clone() };
        let host = host_of(&e.url);
        let hw = g.p.fonts.measure(&host, 12.0, false).min(220.0);
        let tw = row.w - 96.0 - hw - 60.0;
        let used = g.p.text_in(&title, Rect::new(row.x + 90.0, row.y, tw, row.h), 13.0, t.text, false, Align::Left);
        g.p.text_in(&host, Rect::new(row.x + 90.0 + used + 10.0, row.y, hw + 4.0, row.h), 12.0, t.text_dim, false, Align::Left);
        let xr = Rect::new(row.right() - 38.0, row.y + 4.0, 28.0, 28.0);
        if g.act(xr, PageAction::RemoveHistory(e.url.clone())) {
            g.p.rrect(xr, 14.0, t.button_hover);
        }
        g.p.icon(Icon::Close, xr.inflate(-6.0, -6.0), t.icon);
    }
}

fn bookmarks(g: &mut Pg, sh: &Shared) {
    let t = g.t;
    let (x, cw) = column(g.c, 760.0);
    let mut y = page_title(g, x, cw, s::BOOKMARKS);
    if sh.profile.bookmarks.is_empty() {
        g.text(s::BOOKMARKS_EMPTY, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        return;
    }
    for b in &sh.profile.bookmarks {
        let row = g.r(x, y, cw, 40.0);
        y += 40.0;
        if !g.visible(&row) {
            continue;
        }
        if g.act(Rect::new(row.x, row.y, row.w - 44.0, row.h), PageAction::Open(b.url.clone())) {
            g.p.rrect(row, 6.0, t.menu_hover);
        }
        g.p.icon(Icon::Star, Rect::new(row.x + 10.0, row.y + 11.0, 18.0, 18.0), t.accent);
        let used = g.p.text_in(&b.title, Rect::new(row.x + 40.0, row.y, row.w * 0.5, row.h), 13.0, t.text, false, Align::Left);
        g.p.text_in(&b.url, Rect::new(row.x + 52.0 + used, row.y, row.w - used - 110.0, row.h), 12.0, t.text_dim, false, Align::Left);
        let xr = Rect::new(row.right() - 38.0, row.y + 6.0, 28.0, 28.0);
        if g.act(xr, PageAction::RemoveBookmark(b.url.clone())) {
            g.p.rrect(xr, 14.0, t.button_hover);
        }
        g.p.icon(Icon::Trash, xr.inflate(-6.0, -6.0), t.icon);
    }
}

fn download_status(d: &super::Download) -> String {
    match d.rec.state {
        profile::DL_COMPLETE => format!("{} \u{2013} {}", s::DL_COMPLETE, s::bytes(d.rec.received)),
        profile::DL_CANCELLED => s::DL_CANCELLED.into(),
        profile::DL_FAILED if d.resumable() => format!("{} \u{2013} {}", s::DL_INTERRUPTED, s::bytes(d.rec.received)),
        profile::DL_FAILED => d.reason.unwrap_or(s::DL_FAILED.get()).into(),
        _ if d.rec.total > 0 => s::dl_progress(d.rec.received, d.rec.total),
        _ => s::bytes(d.rec.received),
    }
}

fn downloads(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let (x, cw) = column(g.c, 760.0);
    let mut y = page_title(g, x, cw, s::DOWNLOADS);
    let list: Vec<&super::Download> = sh.downloads.iter().filter(|d| d.incognito == w.incognito).rev().collect();
    if list.is_empty() {
        g.text(s::DOWNLOADS_EMPTY, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        return;
    }
    let lr = g.r(x + cw - 120.0, 24.0, 120.0, 40.0);
    g.link(lr, s::CLEAR_ALL, PageAction::ClearDownloads);
    for d in list {
        let card = g.r(x, y, cw, 92.0);
        y += 104.0;
        if !g.visible(&card) {
            continue;
        }
        g.card(card);
        g.p.icon(Icon::Document, Rect::new(card.x + 18.0, card.y + 22.0, 32.0, 32.0), t.icon);
        g.p.text_in(&d.rec.name, Rect::new(card.x + 70.0, card.y + 10.0, card.w - 90.0, 24.0), 14.0, t.text, true, Align::Left);
        g.p.text_in(&d.rec.url, Rect::new(card.x + 70.0, card.y + 34.0, card.w - 90.0, 20.0), 12.0, t.text_dim, false, Align::Left);
        g.p.text_in(&download_status(d), Rect::new(card.x + 70.0, card.y + 56.0, card.w - 300.0, 24.0), 12.0, t.text_dim, false, Align::Left);
        if d.rec.state == profile::DL_IN_PROGRESS {
            let b = Rect::new(card.right() - 130.0, card.y + 50.0, 110.0, 30.0);
            g.button(b, s::CANCEL, PageAction::CancelDownload(d.id), false);
        } else if d.resumable() {
            let b = Rect::new(card.right() - 250.0, card.y + 50.0, 110.0, 30.0);
            g.button(b, s::RESUME, PageAction::ResumeDownload(d.id), true);
            let b = Rect::new(card.right() - 130.0, card.y + 50.0, 110.0, 30.0);
            g.button(b, s::CANCEL, PageAction::CancelDownload(d.id), false);
        } else if d.rec.state == profile::DL_COMPLETE {
            let b = Rect::new(card.right() - 150.0, card.y + 50.0, 130.0, 30.0);
            g.button(b, s::COPY_PATH, PageAction::CopyText(d.rec.path.clone()), false);
        }
    }
}

fn section(g: &mut Pg, x: f32, y: &mut f32, cw: f32, title: &str, rows: usize) -> Rect {
    let t = g.t;
    let r = g.r(x, *y, cw, 30.0);
    g.text(title, r, 15.0, t.text, true);
    *y += 36.0;
    let card = g.r(x, *y, cw, rows as f32 * 44.0 + 8.0);
    g.card(card);
    *y += rows as f32 * 44.0 + 8.0 + 24.0;
    card
}

fn settings(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let st = &sh.profile.settings;
    let (x, cw) = column(g.c, 720.0);
    let mut y = page_title(g, x, cw, s::SETTINGS);
    // Aspecto.
    let card = section(g, x, &mut y, cw, s::SET_APPEARANCE, 5);
    let mut ry = card.y + 4.0;
    g.text(s::SET_THEME, Rect::new(card.x + 16.0, ry, cw, 44.0), 13.0, t.text_dim, false);
    ry += 44.0;
    for (i, label) in [s::THEME_SYSTEM, s::THEME_LIGHT, s::THEME_DARK].iter().enumerate() {
        g.radio(Rect::new(card.x, ry, cw, 44.0), label, st.theme == i as u8, PageAction::Setting(SettingChange::Theme(i as u8)));
        ry += 44.0;
    }
    g.toggle(Rect::new(card.x, ry, cw, 44.0), s::SET_HOME_BUTTON, st.show_home_button, PageAction::Setting(SettingChange::HomeButton(!st.show_home_button)));
    let card = section(g, x, &mut y, cw, s::SET_BOOKMARKS, 1);
    g.toggle(
        Rect::new(card.x, card.y + 4.0, cw, 44.0),
        s::SHOW_BOOKMARKS_BAR,
        st.show_bookmarks_bar,
        PageAction::Setting(SettingChange::BookmarksBar(!st.show_bookmarks_bar)),
    );
    // Buscador.
    let card = section(g, x, &mut y, cw, s::SET_SEARCH, SEARCH_ENGINES.len() + 1);
    let mut ry = card.y + 4.0;
    g.text(s::SET_SEARCH_HINT, Rect::new(card.x + 16.0, ry, cw - 32.0, 44.0), 13.0, t.text_dim, false);
    ry += 44.0;
    for (i, (name, _)) in SEARCH_ENGINES.iter().enumerate() {
        g.radio(Rect::new(card.x, ry, cw, 44.0), name, st.search_engine == i as u8, PageAction::Setting(SettingChange::Engine(i as u8)));
        ry += 44.0;
    }
    // Al iniciar.
    let card = section(g, x, &mut y, cw, s::SET_STARTUP, 2);
    g.radio(
        Rect::new(card.x, card.y + 4.0, cw, 44.0),
        s::STARTUP_NEW_TAB,
        st.startup == profile::STARTUP_NEW_TAB,
        PageAction::Setting(SettingChange::Startup(profile::STARTUP_NEW_TAB)),
    );
    g.radio(
        Rect::new(card.x, card.y + 48.0, cw, 44.0),
        s::STARTUP_CONTINUE,
        st.startup == profile::STARTUP_CONTINUE,
        PageAction::Setting(SettingChange::Startup(profile::STARTUP_CONTINUE)),
    );
    // Descargas.
    let card = section(g, x, &mut y, cw, s::DOWNLOADS, 3);
    let dir = sh.profile.download_dir(sh.custom_profile).display().to_string();
    g.text(s::SET_DOWNLOAD_DIR, Rect::new(card.x + 16.0, card.y + 4.0, 160.0, 44.0), 13.0, t.text, false);
    g.text(&dir, Rect::new(card.x + 180.0, card.y + 4.0, cw - 316.0, 44.0), 12.0, t.text_dim, false);
    g.button(Rect::new(card.right() - 120.0, card.y + 11.0, 104.0, 30.0), s::CHANGE, PageAction::ChooseDownloadDir, false);
    g.toggle(
        Rect::new(card.x, card.y + 48.0, cw, 44.0),
        s::SET_ASK_DOWNLOAD,
        st.ask_download_location,
        PageAction::Setting(SettingChange::AskDownload(!st.ask_download_location)),
    );
    let pdf = sh.procs.scripts.pdf_viewer;
    g.toggle(Rect::new(card.x, card.y + 92.0, cw, 44.0), s::SET_OPEN_PDF, pdf, PageAction::Setting(SettingChange::OpenPdf(!pdf)));
    // Autocompletar y contrasenas.
    let card = section(g, x, &mut y, cw, s::AUTOFILL, 2);
    for (k, (label, icon, page)) in [(s::PASSWORDS, Icon::Lock, Internal::Passwords), (s::ADDRESSES, Icon::Home, Internal::Addresses)].into_iter().enumerate() {
        let row = Rect::new(card.x, card.y + 4.0 + k as f32 * 44.0, cw, 44.0);
        if g.act(row, PageAction::Open(page.url().into())) {
            g.p.rect(row, t.menu_hover);
        }
        g.p.icon(icon, Rect::new(row.x + 16.0, row.y + 12.0, 20.0, 20.0), t.icon);
        g.p.text_in(label, Rect::new(row.x + 48.0, row.y, cw - 80.0, row.h), 13.0, t.text, false, Align::Left);
        g.p.icon(Icon::ChevronRight, Rect::new(row.right() - 36.0, row.y + 12.0, 20.0, 20.0), t.icon);
    }
    // Privacidad.
    let card = section(g, x, &mut y, cw, s::SET_PRIVACY, 6);
    let js = sh.procs.scripts.enabled;
    g.toggle(Rect::new(card.x, card.y + 4.0 + 132.0, cw, 44.0), s::SET_JAVASCRIPT, js, PageAction::Setting(SettingChange::Javascript(!js)));
    let row = Rect::new(card.x, card.y + 4.0, cw, 44.0);
    if g.act(row, PageAction::Open(Internal::ClearData.url().into())) {
        g.p.rect(row, t.menu_hover);
    }
    g.p.icon(Icon::Trash, Rect::new(row.x + 16.0, row.y + 12.0, 20.0, 20.0), t.icon);
    g.p.text_in(s::CLEAR_DATA, Rect::new(row.x + 48.0, row.y, cw - 80.0, row.h), 13.0, t.text, false, Align::Left);
    g.p.icon(Icon::ChevronRight, Rect::new(row.right() - 36.0, row.y + 12.0, 20.0, 20.0), t.icon);
    g.p.paragraph(s::SET_PRIVACY_TEXT, card.x + 16.0, card.y + 56.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    let webm = sh.procs.media.extensions();
    g.toggle(Rect::new(card.x, card.y + 4.0 + 176.0, cw, 44.0), s::SET_WEBM, webm, PageAction::Setting(SettingChange::Webm(!webm)));
    g.p.paragraph(s::SET_WEBM_TEXT, card.x + 16.0, card.y + 4.0 + 216.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    // Cookies de terceros: excepciones y accesos recordados del perfil de la ventana.
    use crate::host::storage_access as sa;
    let jar = sh.ctx(w.incognito).client.cookies();
    let mut items: Vec<(String, String)> =
        jar.third_party_exceptions().iter().map(|e| (s::tp_exception(site_host(e)), format!("{}{e}", sa::EXCEPTION_PREFIX))).collect();
    items.extend(
        jar.storage_access_decisions().iter().map(|(e, top, g)| (s::tp_access(site_host(e), site_host(top), *g), format!("{}{e} {top}", sa::ACCESS_PREFIX))),
    );
    items.truncate(MAX_COOKIE_SETTINGS_SHOWN);
    let card = section(g, x, &mut y, cw, s::THIRD_PARTY_COOKIES, 1 + items.len().max(1));
    g.p.paragraph(s::SET_THIRD_PARTY_TEXT, card.x + 16.0, card.y + 8.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    if items.is_empty() {
        g.text(s::SET_THIRD_PARTY_NONE, Rect::new(card.x + 16.0, card.y + 48.0, cw - 32.0, 44.0), 13.0, t.text, false);
    }
    for (i, (label, key)) in items.into_iter().enumerate() {
        let ry = card.y + 48.0 + i as f32 * 44.0;
        g.text(&label, Rect::new(card.x + 16.0, ry, cw - 150.0, 44.0), 13.0, t.text, false);
        g.button(Rect::new(card.right() - 120.0, ry + 7.0, 104.0, 30.0), s::REMOVE, PageAction::RemoveCookieSetting(key), false);
    }
    // Idioma (se aplica al reiniciar, como en Chrome).
    let card = section(g, x, &mut y, cw, s::SET_LANGUAGE, 4);
    g.p.paragraph(s::SET_LANGUAGE_TEXT, card.x + 16.0, card.y + 8.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    let chosen = crate::locale::ui_language(&st.permissions);
    let options = [
        (crate::locale::UI_LANGUAGE_SYSTEM, s::LANGUAGE_SYSTEM),
        (crate::locale::UI_LANGUAGE_EN, s::LANGUAGE_ENGLISH),
        (crate::locale::UI_LANGUAGE_ES, s::LANGUAGE_SPANISH),
    ];
    for (i, (v, label)) in options.into_iter().enumerate() {
        let ry = card.y + 48.0 + i as f32 * 44.0;
        g.radio(Rect::new(card.x, ry, cw, 44.0), label, chosen == v, PageAction::Setting(SettingChange::Language(v)));
    }
    // Sistema.
    let card = section(g, x, &mut y, cw, s::SET_SYSTEM, 3);
    let gpu = sh.procs.gpu.enabled();
    g.toggle(Rect::new(card.x, card.y + 4.0, cw, 44.0), s::SET_GPU, gpu, PageAction::Setting(SettingChange::Gpu(!gpu)));
    g.p.paragraph(s::SET_GPU_TEXT, card.x + 16.0, card.y + 48.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    let status = s::gpu_status(&sh.procs.gpu.status(), gpu);
    g.text(&status, Rect::new(card.x + 16.0, card.y + 88.0, cw - 32.0, 44.0), 12.0, t.text_dim, false);
    // Acerca de.
    let card = section(g, x, &mut y, cw, s::SET_ABOUT, 1);
    g.text(&s::about(env!("CARGO_PKG_VERSION")), Rect::new(card.x + 16.0, card.y + 4.0, cw - 32.0, 44.0), 13.0, t.text, false);
}

fn clear_data(g: &mut Pg, w: &BrowserWindow) {
    let t = g.t;
    let (x, cw) = column(g.c, 600.0);
    let mut y = page_title(g, x, cw, s::CLEAR_DATA);
    let card = g.r(x, y, cw, 506.0);
    g.card(card);
    let mut ry = card.y + 12.0;
    g.p.text_in(s::CLEAR_RANGE, Rect::new(card.x + 16.0, ry, cw - 32.0, 30.0), 13.0, t.text_dim, false, Align::Left);
    ry += 32.0;
    for (i, label) in s::CLEAR_RANGES.iter().enumerate() {
        g.radio(Rect::new(card.x, ry, cw, 36.0), label, w.page_ui.clear_range == i as u8, PageAction::ClearRange(i as u8));
        ry += 36.0;
    }
    ry += 8.0;
    for (bit, label) in [(1u8, s::CLEAR_HISTORY), (2, s::CLEAR_COOKIES), (4, s::CLEAR_CACHE), (8, s::CLEAR_DOWNLOADS), (16, s::CLEAR_SITE_SETTINGS)] {
        g.check(Rect::new(card.x, ry, cw, 36.0), label, w.page_ui.clear_flags & bit != 0, PageAction::ClearFlag(bit));
        ry += 36.0;
    }
    y = card.bottom() - g.oy - 56.0;
    let b = g.r(x + cw - 150.0, y, 134.0, 36.0);
    g.button(b, s::CLEAR_BUTTON, PageAction::DoClear, true);
    let b = g.r(x + cw - 270.0, y, 110.0, 36.0);
    g.button(b, s::CANCEL, PageAction::Back, false);
}

fn error(g: &mut Pg, w: &BrowserWindow, e: &ErrorKind) {
    let t = g.t;
    let (x, cw) = column(g.c, 600.0);
    let top = (g.c.h * 0.14).clamp(30.0, 120.0);
    let host = w.tab().url().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    // El host de los textos que piden decidir, sin perder su dominio registrable.
    let fonts = g.p.fonts;
    let host = origin::elide(&host, |h| fonts.measure(h, 14.0, false) <= cw);
    let (icon, col, title, text, code): (Icon, Color, String, String, String) = match e {
        ErrorKind::Net { code, message } => (Icon::SadPage, t.text_dim, s::ERR_TITLE.into(), message.clone(), (*code).into()),
        ErrorKind::Cert { kind, .. } => (Icon::Warning, t.danger, s::CERT_TITLE.into(), s::cert_text(&host), s::cert_code(*kind).into()),
        ErrorKind::HttpWarning => (Icon::Warning, t.warning, s::HTTP_TITLE.into(), s::http_text(&host), "HTTPS_UPGRADE_FAILED".into()),
        ErrorKind::Crashed(r) => (Icon::SadPage, t.text_dim, s::CRASH_TITLE.into(), s::crash_text(r), String::new()),
        ErrorKind::Unsupported(sch) => (Icon::Info, t.text_dim, s::UNSUPPORTED_TITLE.into(), s::unsupported_text(sch), "ERR_UNKNOWN_URL_SCHEME".into()),
    };
    g.p.icon(icon, g.r(x, top, 56.0, 56.0), col);
    let mut y = top + 80.0;
    let r = g.r(x, y, cw, 40.0);
    g.text(&title, r, 24.0, t.text, false);
    y += 52.0;
    y += g.p.paragraph(&text, x, y + g.oy, cw, 14.0, t.text_dim, 22.0) + 10.0;
    if !code.is_empty() {
        g.text(&code, g.r(x, y, cw, 20.0), 11.0, t.text_dim, false);
        y += 34.0;
    }
    match e {
        ErrorKind::Cert { cert, hsts, .. } => {
            let b = g.r(x + cw - 190.0, y, 190.0, 36.0);
            g.button(b, s::BACK_TO_SAFETY, PageAction::Back, true);
            let b = g.r(x, y, 200.0, 36.0);
            g.button(b, if w.page_ui.advanced { s::HIDE_DETAILS } else { s::ADVANCED }, PageAction::ToggleAdvanced, false);
            y += 60.0;
            if w.page_ui.advanced {
                let detail = if *hsts { s::cert_hsts(&host) } else { s::cert_no_bypass(&host) };
                y += g.p.paragraph(&detail, x, y + g.oy, cw, 13.0, t.text_dim, 20.0) + 12.0;
                if let Some(c) = cert {
                    for line in s::cert_lines(c) {
                        g.text(&line, g.r(x, y, cw, 20.0), 12.0, t.text_dim, false);
                        y += 20.0;
                    }
                }
            }
        }
        ErrorKind::HttpWarning => {
            let b = g.r(x + cw - 130.0, y, 130.0, 36.0);
            g.button(b, s::GO_BACK, PageAction::Back, true);
            let b = g.r(x, y, 170.0, 36.0);
            g.button(b, s::CONTINUE_HTTP, PageAction::ContinueHttp, false);
        }
        ErrorKind::Unsupported(_) => {}
        _ => {
            let b = g.r(x, y, 150.0, 36.0);
            g.button(b, s::RELOAD, PageAction::Reload, true);
        }
    }
}

/// Burbuja de informacion del sitio y del certificado.
pub fn paint_site_info(p: &mut P, w: &BrowserWindow, sh: &Shared, t: &Theme, l: &Layout) {
    let tab = w.tab();
    let wdt = 360.0;
    let x = l.omnibox.x;
    let y = l.omnibox.bottom() + 6.0;
    let mut lines: Vec<(String, bool, Color)> = Vec::new();
    let host = tab.url().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let (icon, head, body, col): (Icon, &str, &str, Color) = match (&tab.security, &tab.view) {
        (_, View::Error(ErrorKind::Cert { .. })) | (Security::Dangerous, _) => (Icon::Warning, s::CONN_DANGEROUS, s::CONN_DANGEROUS_TEXT, t.danger),
        (Security::Secure(_), _) => (Icon::Lock, s::CONN_SECURE, s::CONN_SECURE_TEXT, t.text),
        (Security::Insecure, _) => (Icon::Warning, s::CONN_INSECURE, s::CONN_INSECURE_TEXT, t.warning),
        (Security::File, _) => (Icon::Document, s::CONN_FILE, "", t.text),
        _ => (Icon::Info, s::CONN_INTERNAL, "", t.text),
    };
    let fonts = p.fonts;
    let title = match host.is_empty() {
        true => vec![s::APP_NAME.to_string()],
        false => origin::lines(&host, str::to_string, |l| fonts.measure(l, 15.0, true) <= wdt - 70.0),
    };
    let extra = 22.0 * (title.len() - 1) as f32;
    if let Security::Secure(info) = &tab.security {
        lines.push((s::CERTIFICATE.into(), true, t.text));
        lines.push((format!("{} {} \u{00B7} {}", s::PROTOCOL, s::tls_version(&format!("{:?}", info.version)), info.cipher_suite), false, t.text_dim));
        if let Some(c) = info.chain.first() {
            for l in s::cert_lines(c) {
                lines.push((l, false, t.text_dim));
            }
        }
    }
    let origin = tab.url().map(|u| u.origin().serialize()).unwrap_or_default();
    let cookies = if host.is_empty() { 0 } else { sh.ctx(w.incognito).client.cookies().all().iter().filter(|c| host.ends_with(c.domain.as_str())).count() };
    let listed = super::permissions::listed(&sh.profile.settings, &sh.incog_permissions, w.incognito, &origin);
    let perms: Vec<(String, bool)> = listed.into_iter().map(|(k, granted)| (s::permission_short(k), granted)).collect();
    let body_lines = if body.is_empty() { Vec::new() } else { crate::ui::wrap(p.fonts, body, 12.0, wdt - 70.0) };
    // JavaScript solo se decide para paginas de la red.
    let scripts = tab.url().filter(|u| matches!(u.scheme(), "http" | "https") && !host.is_empty()).map(|u| sh.procs.scripts.allows_in(u, w.incognito));
    let third_party = tab
        .url()
        .filter(|u| matches!(u.scheme(), "http" | "https") && !host.is_empty())
        .map(|u| sh.ctx(w.incognito).client.cookies().third_party_allowed(&rsm_url::Site::from_url(u)));
    let h = if third_party.is_some() { 64.0 } else { 0.0 }
        + 64.0
        + body_lines.len() as f32 * 18.0
        + lines.len() as f32 * 20.0
        + 16.0
        + 40.0
        + perms.len() as f32 * 22.0
        + if perms.is_empty() { 0.0 } else { 40.0 }
        + if (tab.zoom - 1.0).abs() > 0.001 { 40.0 } else { 0.0 }
        + if scripts.is_some() { 40.0 } else { 0.0 }
        + extra
        + 50.0;
    let r = Rect::new(x, y, wdt, h);
    p.shadow(r, 10.0, 18.0, t.shadow);
    p.rrect(r, 10.0, t.menu);
    p.hit(r, Hit::Overlay);
    for (i, line) in title.iter().enumerate() {
        p.text_in(line, Rect::new(x + 20.0, y + 12.0 + i as f32 * 22.0, wdt - 70.0, 26.0), 15.0, t.text, true, Align::Left);
    }
    let cr = Rect::new(r.right() - 40.0, y + 10.0, 28.0, 28.0);
    if w.hover == Some(Hit::BubbleClose) {
        p.rrect(cr, 14.0, t.button_hover);
    }
    p.icon(Icon::Close, cr.inflate(-6.0, -6.0), t.icon);
    p.hit(cr, Hit::BubbleClose);
    let mut yy = y + 46.0 + extra;
    p.icon(icon, Rect::new(x + 20.0, yy, 20.0, 20.0), col);
    p.text_in(head, Rect::new(x + 50.0, yy - 2.0, wdt - 70.0, 24.0), 13.0, col, true, Align::Left);
    yy += 24.0;
    for bl in &body_lines {
        p.text_in(bl, Rect::new(x + 50.0, yy, wdt - 70.0, 18.0), 12.0, t.text_dim, false, Align::Left);
        yy += 18.0;
    }
    yy += 6.0;
    for (txt, bold, c) in &lines {
        p.text_in(txt, Rect::new(x + 50.0, yy, wdt - 70.0, 20.0), 12.0, *c, *bold, Align::Left);
        yy += 20.0;
    }
    p.rect(Rect::new(x, yy + 6.0, wdt, 1.0), t.separator);
    yy += 14.0;
    p.icon(Icon::Settings, Rect::new(x + 20.0, yy + 9.0, 18.0, 18.0), t.icon);
    p.text_in(&s::cookies_in_use(cookies), Rect::new(x + 50.0, yy, wdt - 70.0, 36.0), 13.0, t.text, false, Align::Left);
    yy += 40.0;
    if !perms.is_empty() {
        for (name, granted) in &perms {
            p.text_in(
                &format!("{name}: {}", if *granted { s::ALLOWED } else { s::BLOCKED }),
                Rect::new(x + 50.0, yy, wdt - 70.0, 22.0),
                12.0,
                t.text_dim,
                false,
                Align::Left,
            );
            yy += 22.0;
        }
        let br = Rect::new(x + 50.0, yy + 4.0, 190.0, 30.0);
        site_button(p, w, t, br, s::RESET_PERMISSIONS, Hit::BubbleAction(1));
        yy += 40.0;
    }
    if (tab.zoom - 1.0).abs() > 0.001 {
        p.text_in(&format!("{} {} %", s::ZOOM, (tab.zoom * 100.0).round()), Rect::new(x + 50.0, yy, 120.0, 32.0), 13.0, t.text, false, Align::Left);
        site_button(p, w, t, Rect::new(x + 180.0, yy + 1.0, 130.0, 30.0), s::RESET, Hit::BubbleAction(2));
        yy += 40.0;
    }
    if let Some(on) = scripts {
        p.text_in(
            &format!("{}: {}", s::JAVASCRIPT, if on { s::ALLOWED } else { s::BLOCKED }),
            Rect::new(x + 50.0, yy, 150.0, 32.0),
            13.0,
            t.text,
            false,
            Align::Left,
        );
        site_button(p, w, t, Rect::new(x + 200.0, yy + 1.0, 170.0, 30.0), if on { s::BLOCK_HERE } else { s::ALLOW_HERE }, Hit::BubbleAction(3));
        yy += 40.0;
    }
    if let Some(on) = third_party {
        p.text_in(
            &format!("{}: {}", s::THIRD_PARTY_COOKIES, if on { s::ALLOWED } else { s::BLOCKED }),
            Rect::new(x + 50.0, yy, wdt - 70.0, 24.0),
            13.0,
            t.text,
            false,
            Align::Left,
        );
        site_button(p, w, t, Rect::new(x + 50.0, yy + 28.0, 200.0, 30.0), if on { s::BLOCK_HERE } else { s::ALLOW_HERE }, Hit::BubbleAction(4));
        yy += 64.0;
    }
    if !host.is_empty() {
        site_button(p, w, t, Rect::new(x + 50.0, yy + 4.0, 230.0, 32.0), s::CLEAR_SITE_DATA, Hit::BubbleAction(0));
    }
}

/// Excepciones y accesos que se listan en la configuracion.
const MAX_COOKIE_SETTINGS_SHOWN: usize = 50;

/// Host de un sitio serializado (`https://ejemplo.com` -> `ejemplo.com`).
fn site_host(site: &str) -> &str {
    site.split_once("://").map_or(site, |(_, h)| h)
}

/// Estado del indicador de cookies de terceros de la pestana activa (ver
/// [`BrowserWindow::third_party`]).
pub fn third_party_state(w: &BrowserWindow, sh: &Shared) -> Option<bool> {
    let tab = w.tab();
    let u = tab.url().filter(|u| matches!(u.scheme(), "http" | "https") && matches!(tab.view, View::Web))?;
    let site = rsm_url::Site::from_url(u);
    let jar = sh.ctx(w.incognito).client.cookies();
    if jar.third_party_allowed(&site) { Some(true) } else { (!jar.blocked_third_parties(&site).is_empty()).then_some(false) }
}

/// Burbuja del indicador de cookies de terceros: que se bloqueo y la excepcion a mano.
pub fn paint_third_party(p: &mut P, w: &BrowserWindow, sh: &Shared, t: &Theme, l: &Layout) {
    let (Some(anchor), Some(allowed)) = (l.third_party, w.third_party) else { return };
    let Some(site) = w.tab().url().map(rsm_url::Site::from_url) else { return };
    let hosts: Vec<String> = sh.ctx(w.incognito).client.cookies().blocked_third_parties(&site).iter().map(|h| site_host(h).to_string()).collect();
    let wdt = 340.0;
    let lines = crate::ui::wrap(p.fonts, if allowed { s::TP_ALLOWED_TEXT } else { s::TP_BLOCKED_TEXT }, 12.0, wdt - 40.0);
    let list = (!allowed && !hosts.is_empty()).then(|| s::tp_sites(&hosts));
    let h = 52.0 + lines.len() as f32 * 18.0 + if list.is_some() { 24.0 } else { 0.0 } + 56.0;
    let r = Rect::new((anchor.right() - wdt).max(4.0), anchor.bottom() + 6.0, wdt, h);
    p.shadow(r, 10.0, 18.0, t.shadow);
    p.rrect(r, 10.0, t.menu);
    p.hit(r, Hit::Overlay);
    p.text_in(
        if allowed { s::TP_ALLOWED_TITLE } else { s::TP_BLOCKED_TITLE },
        Rect::new(r.x + 20.0, r.y + 12.0, wdt - 70.0, 26.0),
        15.0,
        t.text,
        true,
        Align::Left,
    );
    let cr = Rect::new(r.right() - 40.0, r.y + 10.0, 28.0, 28.0);
    if w.hover == Some(Hit::BubbleClose) {
        p.rrect(cr, 14.0, t.button_hover);
    }
    p.icon(Icon::Close, cr.inflate(-6.0, -6.0), t.icon);
    p.hit(cr, Hit::BubbleClose);
    let mut y = r.y + 46.0;
    for line in &lines {
        p.text_in(line, Rect::new(r.x + 20.0, y, wdt - 40.0, 18.0), 12.0, t.text_dim, false, Align::Left);
        y += 18.0;
    }
    if let Some(list) = list {
        p.text_in(&list, Rect::new(r.x + 20.0, y + 4.0, wdt - 40.0, 20.0), 12.0, t.text, false, Align::Left);
        y += 24.0;
    }
    site_button(p, w, t, Rect::new(r.x + 20.0, y + 12.0, 220.0, 32.0), if allowed { s::TP_BLOCK_BUTTON } else { s::TP_ALLOW_BUTTON }, Hit::BubbleAction(0));
}

fn site_button(p: &mut P, w: &BrowserWindow, t: &Theme, r: Rect, label: &str, h: Hit) {
    p.stroke_rrect(r, r.h / 2.0, 1.0, t.separator);
    if w.hover == Some(h) {
        p.rrect(r, r.h / 2.0, t.button_hover);
    }
    p.text_in(label, r, 12.0, t.accent, true, Align::Center);
    p.hit(r, h);
}

/// Burbuja de descargas recientes.
pub fn paint_downloads_bubble(p: &mut P, w: &BrowserWindow, sh: &Shared, t: &Theme, l: &Layout) {
    let Some(anchor) = l.downloads else { return };
    let list: Vec<&super::Download> = sh.downloads.iter().filter(|d| d.incognito == w.incognito).rev().take(5).collect();
    let wdt = 360.0;
    let h = 56.0 + list.len() as f32 * 62.0 + 52.0;
    let r = Rect::new((anchor.right() - wdt).max(4.0), anchor.bottom() + 6.0, wdt, h);
    p.shadow(r, 10.0, 18.0, t.shadow);
    p.rrect(r, 10.0, t.menu);
    p.hit(r, Hit::Overlay);
    p.text_in(s::RECENT_DOWNLOADS, Rect::new(r.x + 20.0, r.y + 12.0, wdt - 40.0, 30.0), 15.0, t.text, true, Align::Left);
    let mut y = r.y + 52.0;
    for d in list {
        p.icon(Icon::Document, Rect::new(r.x + 20.0, y + 14.0, 24.0, 24.0), t.icon);
        p.text_in(&d.rec.name, Rect::new(r.x + 58.0, y + 4.0, wdt - 80.0, 22.0), 13.0, t.text, false, Align::Left);
        p.text_in(&download_status(d), Rect::new(r.x + 58.0, y + 26.0, wdt - 80.0, 20.0), 12.0, t.text_dim, false, Align::Left);
        if d.rec.state == profile::DL_IN_PROGRESS && d.rec.total > 0 {
            let f = (d.rec.received as f32 / d.rec.total as f32).clamp(0.0, 1.0);
            let bar = Rect::new(r.x + 58.0, y + 50.0, wdt - 80.0, 3.0);
            p.rrect(bar, 1.5, t.separator);
            p.rrect(Rect::new(bar.x, bar.y, bar.w * f, bar.h), 1.5, t.accent);
        }
        y += 62.0;
    }
    p.rect(Rect::new(r.x, y, wdt, 1.0), t.separator);
    let row = Rect::new(r.x, y + 6.0, wdt, 40.0);
    if w.hover == Some(Hit::BubbleAction(0)) {
        p.rect(row, t.menu_hover);
    }
    p.text_in(s::SHOW_ALL_DOWNLOADS, Rect::new(r.x + 20.0, row.y, wdt - 40.0, row.h), 13.0, t.text, false, Align::Left);
    p.hit(row, Hit::BubbleAction(0));
}

#[cfg(test)]
mod tests {
    #[test]
    fn civil_dates() {
        assert_eq!(super::civil(0), (1970, 1, 1, 0, 0));
        assert_eq!(super::civil(1_797_379_200 + 3600 * 13 + 60 * 5), (2026, 12, 16, 13, 5));
        assert_eq!(super::civil(951_782_400), (2000, 2, 29, 0, 0));
    }

    #[test]
    fn local_dates_follow_windows() {
        for ts in [0, 951_782_400, 1_797_379_200, 1_782_900_000] {
            let o = rsm_sys::time::offsets_at(ts * 1000).unwrap();
            let off = i64::from(o.total_minutes) * 60;
            assert_eq!(super::local_offset(ts), off);
            assert_eq!(super::local_civil(ts), super::civil(ts + off));
            assert_eq!(super::local_day(ts), (ts + off).div_euclid(86_400));
        }
    }
}
