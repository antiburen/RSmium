//! Lo que la interfaz ofrece por sitio: las cookies en los ajustes, la burbuja de las de
//! terceros y la del zoom. Lo dibuja el navegador.

use crate::app::Shared;
use crate::app::cmd::{PageAction, SettingChange};
use crate::app::pages::{P, Pg, section, site_button};
use crate::app::window::*;
use crate::strings as s;
use crate::ui::{Align, Icon, origin, theme::Theme};
use rsm_gfx::Rect;

/// Excepciones y accesos que se listan en la configuracion.
const MAX_COOKIE_SETTINGS_SHOWN: usize = 50;

/// Host de un sitio serializado (`https://ejemplo.com` -> `ejemplo.com`).
fn site_host(site: &str) -> &str {
    site.split_once("://").map_or(site, |(_, h)| h)
}

/// Las secciones de cookies de la pagina de ajustes: las de terceros y las reglas por sitio.
pub(crate) fn cookie_settings(g: &mut Pg, w: &BrowserWindow, sh: &Shared, x: f32, cw: f32, y: &mut f32) {
    let t = g.t;
    let st = &sh.profile.settings;
    // Cookies de terceros: excepciones y accesos recordados del perfil de la ventana.
    use crate::host::storage_access as sa;
    let jar = sh.ctx(w.incognito).client.cookies();
    // Cada host, recortado por la izquierda a lo que le toca de la linea.
    let (fonts, room) = (g.p.fonts, cw - 150.0);
    let width = |t: &str| fonts.measure(t, 13.0, false);
    let mut items: Vec<(String, String)> = jar
        .third_party_exceptions()
        .iter()
        .take(MAX_COOKIE_SETTINGS_SHOWN)
        .map(|e| (s::tp_exception(&origin::elide_line(site_host(e), |h| width(&s::tp_exception(h)) <= room)), format!("{}{e}", sa::EXCEPTION_PREFIX)))
        .collect();
    items.extend(jar.storage_access_decisions().iter().take(MAX_COOKIE_SETTINGS_SHOWN).map(|(e, top, g)| {
        let [a, b] = origin::share([site_host(e), site_host(top)], room - width(&s::tp_access("", "", *g)), width);
        (s::tp_access(&a, &b, *g), format!("{}{e} {top}", sa::ACCESS_PREFIX))
    }));
    items.truncate(MAX_COOKIE_SETTINGS_SHOWN);
    let card = section(g, x, y, cw, s::THIRD_PARTY_COOKIES, 5 + items.len().max(1));
    let chosen = sa::third_party_setting(&st.permissions);
    let options =
        [(sa::THIRD_PARTY_BLOCK, s::SET_THIRD_BLOCK), (sa::THIRD_PARTY_BLOCK_INCOGNITO, s::SET_THIRD_INCOGNITO), (sa::THIRD_PARTY_ALLOW, s::SET_THIRD_ALLOW)];
    for (i, (v, label)) in options.into_iter().enumerate() {
        let ry = card.y + 4.0 + i as f32 * 44.0;
        g.radio(Rect::new(card.x, ry, cw, 44.0), label, chosen == v, PageAction::Setting(SettingChange::ThirdPartyCookies(v)));
    }
    g.p.paragraph(s::SET_THIRD_ALLOW_TEXT, card.x + 48.0, card.y + 138.0, cw - 64.0, 12.0, t.text_dim, 19.0);
    g.p.paragraph(s::SET_THIRD_PARTY_TEXT, card.x + 16.0, card.y + 184.0, cw - 32.0, 12.0, t.text_dim, 19.0);
    if items.is_empty() {
        g.text(s::SET_THIRD_PARTY_NONE, Rect::new(card.x + 16.0, card.y + 220.0, cw - 32.0, 44.0), 13.0, t.text, false);
    }
    for (i, (label, key)) in items.into_iter().enumerate() {
        let ry = card.y + 220.0 + i as f32 * 44.0;
        g.text(&label, Rect::new(card.x + 16.0, ry, cw - 150.0, 44.0), 13.0, t.text, false);
        g.button(Rect::new(card.right() - 120.0, ry + 7.0, 104.0, 30.0), s::REMOVE, PageAction::RemoveCookieSetting(key), false);
    }
    // Reglas por sitio de la ventana: permitir o bloquear sus cookies y datos.
    let rules: Vec<(String, bool)> = jar.site_rules().into_iter().take(MAX_COOKIE_SETTINGS_SHOWN).collect();
    let card = section(g, x, y, cw, s::SET_SITE_DATA, 2 + rules.len());
    g.p.paragraph(s::SET_SITE_DATA_TEXT, card.x + 16.0, card.y + 6.0, cw - 32.0, 12.0, t.text_dim, 18.0);
    let f = Rect::new(card.x + 16.0, card.y + 48.0, (cw - 260.0).max(120.0), 32.0);
    let focused = w.focus == Focus::PageField && w.page_ui.on_site;
    g.p.rrect(f, 16.0, t.omnibox);
    if focused {
        g.p.stroke_rrect(f, 16.0, 2.0, t.focus_ring);
    }
    let text = w.page_ui.site.text.clone();
    let tw = if text.is_empty() && !focused {
        g.p.text_in(s::SITE_FIELD_HINT, Rect::new(f.x + 14.0, f.y, f.w - 20.0, f.h), 13.0, t.text_dim, false, Align::Left);
        0.0
    } else {
        g.p.text_in(&text, Rect::new(f.x + 14.0, f.y, f.w - 20.0, f.h), 13.0, t.text, false, Align::Left)
    };
    if focused {
        g.p.rect(Rect::new(f.x + 14.0 + tw, f.y + 8.0, 1.0, 16.0), t.text);
    }
    let visible = f.intersect(&g.c);
    if !visible.is_empty() {
        g.p.hit(visible, Hit::SiteField);
    }
    g.button(Rect::new(card.right() - 228.0, f.y + 1.0, 104.0, 30.0), s::ALLOW_SITE, PageAction::AddSiteRule(true), false);
    g.button(Rect::new(card.right() - 120.0, f.y + 1.0, 104.0, 30.0), s::BLOCK_SITE, PageAction::AddSiteRule(false), false);
    for (i, (host, allow)) in rules.into_iter().enumerate() {
        let ry = card.y + 88.0 + i as f32 * 44.0;
        let label = s::site_rule(&origin::elide_line(&host, |h| width(&s::site_rule(h, allow)) <= room), allow);
        g.text(&label, Rect::new(card.x + 16.0, ry, cw - 150.0, 44.0), 13.0, t.text, false);
        let key = format!("{}{host}", sa::RULE_PREFIX);
        g.button(Rect::new(card.right() - 120.0, ry + 7.0, 104.0, 30.0), s::REMOVE, PageAction::RemoveCookieSetting(key), false);
    }
}

/// En la informacion del sitio, la regla que rige para sus cookies y datos, con sus botones.
/// `at` es donde empieza; devuelve donde sigue lo siguiente.
pub(crate) fn site_rule_rows(p: &mut P, w: &BrowserWindow, t: &Theme, at: Rect, rule: Option<bool>) -> f32 {
    let (x, mut yy, wdt) = (at.x, at.y, at.w);
    let state = match rule {
        Some(true) => s::COOKIES_ALLOWED.get(),
        Some(false) => s::COOKIES_BLOCKED.get(),
        None => s::SITE_COOKIES_DEFAULT.get(),
    };
    p.text_in(&s::site_cookies(state), Rect::new(x + 50.0, yy, wdt - 70.0, 24.0), 13.0, t.text, false, Align::Left);
    yy += 26.0;
    // La que rige va rellena.
    for (dx, label, allow, action) in [(50.0, s::ALLOW_SITE, true, 5), (190.0, s::BLOCK_SITE, false, 6)] {
        let r = Rect::new(x + dx, yy, 130.0, 30.0);
        if rule == Some(allow) {
            p.rrect(r, r.h / 2.0, t.accent);
            p.text_in(label, r, 12.0, t.on_accent, true, Align::Center);
            p.hit(r, Hit::BubbleAction(action));
        } else {
            site_button(p, w, t, r, label, Hit::BubbleAction(action));
        }
    }
    yy += 36.0;
    // Lo guardado se queda: el boton de abajo lo borra, como en Chrome.
    if rule == Some(false) {
        p.text_in(s::SITE_COOKIES_KEPT, Rect::new(x + 50.0, yy, wdt - 60.0, 18.0), 11.0, t.text_dim, false, Align::Left);
        yy += 20.0;
    }
    yy
}

/// Burbuja del indicador de cookies de terceros: que se bloqueo y la excepcion a mano.
pub fn paint_third_party(p: &mut P, w: &BrowserWindow, sh: &Shared, t: &Theme, l: &Layout) {
    let (Some(anchor), Some(allowed)) = (l.third_party, w.third_party) else { return };
    let Some(site) = w.tab().url().map(rsm_url::Site::from_url) else { return };
    let fits = |h: &str| p.fonts.measure(h, 12.0, false) <= 260.0;
    let hosts: Vec<String> = sh.ctx(w.incognito).client.cookies().blocked_third_parties(&site).iter().map(|h| origin::elide_line(site_host(h), fits)).collect();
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

/// Burbuja del zoom: el de la pestana, con quitar, poner y restablecer.
pub fn paint_zoom_bubble(p: &mut P, w: &BrowserWindow, t: &Theme, l: &Layout) {
    let anchor = l.zoom.unwrap_or(l.star);
    let wdt = 280.0;
    let r = Rect::new((anchor.right() - wdt).max(4.0), anchor.bottom() + 6.0, wdt, 56.0);
    p.shadow(r, 10.0, 18.0, t.shadow);
    p.rrect(r, 10.0, t.menu);
    p.hit(r, Hit::Overlay);
    let percent = format!("{} %", (w.tab().zoom * 100.0).round());
    p.text_in(&percent, Rect::new(r.x + 16.0, r.y, 60.0, r.h), 14.0, t.text, true, Align::Left);
    for (k, (icon, h)) in [(Icon::ZoomOut, Hit::ZoomOut), (Icon::ZoomIn, Hit::ZoomIn)].into_iter().enumerate() {
        let b = Rect::new(r.x + 80.0 + k as f32 * 34.0, r.y + 13.0, 30.0, 30.0);
        if w.hover == Some(h) {
            p.rrect(b, 15.0, t.button_hover);
        }
        p.icon(icon, b.inflate(-6.0, -6.0), t.icon);
        p.hit(b, h);
    }
    site_button(p, w, t, Rect::new(r.x + 156.0, r.y + 13.0, 110.0, 30.0), s::ZOOM_RESET, Hit::BubbleAction(0));
}
