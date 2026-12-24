//! Paginas internas del gestor de contrasenas (`rsm://contrasenas/`) y de direcciones
//! (`rsm://ajustes/direcciones`).

use super::super::Shared;
use super::super::cmd::PageAction;
use super::super::window::{BrowserWindow, Focus, Hit};
use super::{Pg, column, page_title};
use crate::autofill_ui::{EditTarget, PwAction};
use crate::passwords::store::{PREF_ADDRESSES, PREF_INCOGNITO, PREF_OFFER_SAVE, display_origin};
use crate::strings as s;
use crate::ui::{Align, Icon, origin};
use rsm_gfx::Rect;

/// Campo de texto de un formulario en edicion; `n` es su posicion.
fn form_field(g: &mut Pg, w: &BrowserWindow, r: Rect, label: &str, n: usize, secret: bool) {
    let t = g.t;
    g.text(label, Rect::new(r.x, r.y, r.w, 18.0), 11.0, t.text_dim, false);
    let f = Rect::new(r.x, r.y + 18.0, r.w, 32.0);
    let active = w.focus == Focus::PageField && w.page_ui.form_field == n;
    let hot = g.act(f, PageAction::Pw(PwAction::EditField(n)));
    g.p.stroke_rrect(
        f,
        6.0,
        if active { 2.0 } else { 1.0 },
        if active {
            t.focus_ring
        } else if hot {
            t.text_dim
        } else {
            t.separator
        },
    );
    let text = w.page_ui.form.get(n).map(|e| e.text.clone()).unwrap_or_default();
    let shown = if secret && !active { "\u{2022}".repeat(text.chars().count().min(32)) } else { text };
    let tw = g.p.text_in(&shown, Rect::new(f.x + 8.0, f.y, f.w - 16.0, f.h), 13.0, t.text, false, Align::Left);
    if active {
        g.p.rect(Rect::new(f.x + 8.0 + tw, f.y + 7.0, 1.0, f.h - 14.0), t.text);
    }
}

fn message(g: &mut Pg, sh: &Shared, x: f32, y: &mut f32, cw: f32) {
    if let Some(m) = &sh.autofill.message {
        let t = g.t;
        let r = g.r(x, *y, cw, 36.0);
        g.p.rrect(r, 8.0, t.card);
        g.p.icon(Icon::Info, Rect::new(r.x + 12.0, r.y + 9.0, 18.0, 18.0), t.accent);
        g.p.text_in(m, Rect::new(r.x + 40.0, r.y, r.w - 50.0, r.h), 12.0, t.text, false, Align::Left);
        *y += 48.0;
    }
}

/// Sin haber podido leer lo guardado, el aviso; debajo, lo anadido desde entonces.
fn unread(g: &mut Pg, text: &str, x: f32, y: f32, cw: f32) {
    let t = g.t;
    let card = g.r(x, y, cw, 72.0);
    g.card(card);
    g.p.icon(Icon::Warning, Rect::new(card.x + 16.0, card.y + 16.0, 22.0, 22.0), t.danger);
    g.p.paragraph(text, card.x + 50.0, card.y + 14.0, cw - 70.0, 12.0, t.text, 18.0);
}

pub(super) fn passwords(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let a = &sh.autofill;
    let (x, cw) = column(g.c, 760.0);
    let mut y = page_title(g, x, cw, s::PASSWORDS);
    message(g, sh, x, &mut y, cw);
    if a.store.unread() {
        unread(g, s::PW_UNREAD, x, y, cw);
        if a.store.blocked() {
            return;
        }
        y += 84.0;
    }
    // Preferencias.
    let card = g.r(x, y, cw, 96.0);
    g.card(card);
    g.toggle(Rect::new(card.x, card.y + 4.0, cw, 44.0), s::PW_OFFER_SAVE, a.store.pref(PREF_OFFER_SAVE), PageAction::Pw(PwAction::Pref(PREF_OFFER_SAVE)));
    g.toggle(Rect::new(card.x, card.y + 48.0, cw, 44.0), s::PW_INCOGNITO, a.store.pref(PREF_INCOGNITO), PageAction::Pw(PwAction::Pref(PREF_INCOGNITO)));
    y += 108.0;
    // Busqueda (el campo de la pagina, salvo mientras se edita una contrasena).
    let editing = a.editing.is_some();
    let f = g.r(x, y, (cw - 370.0).clamp(160.0, 420.0), 36.0);
    let focused = w.focus == Focus::PageField && !editing;
    g.p.rrect(f, 18.0, t.omnibox);
    if focused {
        g.p.stroke_rrect(f, 18.0, 2.0, t.focus_ring);
    }
    g.p.icon(Icon::Search, Rect::new(f.x + 12.0, f.y + 9.0, 18.0, 18.0), t.icon);
    let q = w.page_ui.search.text.clone();
    let tw = if q.is_empty() && !focused {
        g.p.text_in(s::PW_SEARCH, Rect::new(f.x + 40.0, f.y, f.w - 50.0, f.h), 13.0, t.text_dim, false, Align::Left);
        0.0
    } else {
        g.p.text_in(&q, Rect::new(f.x + 40.0, f.y, f.w - 50.0, f.h), 13.0, t.text, false, Align::Left)
    };
    if focused {
        g.p.rect(Rect::new(f.x + 40.0 + tw, f.y + 9.0, 1.0, 18.0), t.text);
    }
    if !editing {
        let fc = f.intersect(&g.c);
        if !fc.is_empty() {
            g.p.hit(fc, Hit::PageField);
        }
    }
    g.button(g.r(x + cw - 170.0, y, 170.0, 36.0), s::PW_EXPORT, PageAction::Pw(PwAction::ExportAsk), false);
    g.button(g.r(x + cw - 350.0, y, 170.0, 36.0), s::PW_IMPORT, PageAction::Pw(PwAction::Import), false);
    y += 52.0;
    if a.export_warning {
        let card = g.r(x, y, cw, 130.0);
        g.p.rrect(card, 10.0, t.card);
        g.p.stroke_rrect(card, 10.0, 1.0, t.danger);
        g.p.icon(Icon::Warning, Rect::new(card.x + 16.0, card.y + 16.0, 22.0, 22.0), t.danger);
        g.p.paragraph(s::PW_EXPORT_WARNING, card.x + 50.0, card.y + 14.0, cw - 70.0, 12.0, t.text, 18.0);
        g.button(Rect::new(card.right() - 200.0, card.bottom() - 46.0, 184.0, 32.0), s::PW_EXPORT_CONFIRM, PageAction::Pw(PwAction::Export), true);
        g.button(Rect::new(card.right() - 310.0, card.bottom() - 46.0, 100.0, 32.0), s::CANCEL, PageAction::Pw(PwAction::ExportAsk), false);
        y += 142.0;
    }
    let list = a.store.search(&q);
    if list.is_empty() {
        g.text(if a.store.is_empty() { s::PW_EMPTY } else { s::PW_NONE_FOUND }, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        y += 40.0;
    }
    for i in list {
        let Some(c) = a.store.get(i) else { continue };
        let in_edit = matches!(a.editing, Some(EditTarget::Credential(e)) if e == i);
        let h = if in_edit { 150.0 } else { 56.0 };
        let row = g.r(x, y, cw, h);
        y += h + 6.0;
        if !g.visible(&row) {
            continue;
        }
        g.card(row);
        g.p.icon(Icon::Globe, Rect::new(row.x + 14.0, row.y + 19.0, 18.0, 18.0), t.icon);
        let fonts = g.p.fonts;
        let site = origin::elide_line(&display_origin(&c.origin), |o| fonts.measure(o, 13.0, true) <= cw * 0.4);
        g.p.text_in(&site, Rect::new(row.x + 44.0, row.y + 6.0, cw * 0.4, 22.0), 13.0, t.text, true, Align::Left);
        let user: &str = if c.username.is_empty() { s::PW_NO_USERNAME } else { &c.username };
        g.p.text_in(user, Rect::new(row.x + 44.0, row.y + 28.0, cw * 0.4, 20.0), 12.0, t.text_dim, false, Align::Left);
        if in_edit {
            form_field(g, w, Rect::new(row.x + 44.0, row.y + 52.0, cw * 0.4, 50.0), s::PW_USERNAME, 0, false);
            form_field(g, w, Rect::new(row.x + 60.0 + cw * 0.4, row.y + 52.0, cw * 0.4, 50.0), s::PW_PASSWORD, 1, true);
            g.button(Rect::new(row.right() - 170.0, row.bottom() - 42.0, 154.0, 32.0), s::PW_SAVE_CHANGES, PageAction::Pw(PwAction::SaveEdit), true);
            g.button(Rect::new(row.right() - 280.0, row.bottom() - 42.0, 100.0, 32.0), s::CANCEL, PageAction::Pw(PwAction::CancelEdit), false);
            continue;
        }
        let shown = a.revealed.contains(&i);
        let pw = if shown { c.password.clone() } else { "\u{2022}".repeat(10) };
        g.p.text_in(&pw, Rect::new(row.x + cw * 0.42, row.y, cw * 0.22, row.h), 13.0, t.text, false, Align::Left);
        let bx = row.right() - 4.0;
        let b =
            |g: &mut Pg, k: f32, label: &str, act: PwAction| g.button(Rect::new(bx - k * 76.0, row.y + 12.0, 70.0, 32.0), label, PageAction::Pw(act), false);
        b(g, 4.0, if shown { s::PW_HIDE } else { s::PW_SHOW }, PwAction::Reveal(i));
        b(g, 3.0, s::PW_COPY, PwAction::Copy(i));
        b(g, 2.0, s::PW_EDIT, PwAction::Edit(i));
        b(g, 1.0, s::PW_DELETE, PwAction::Delete(i));
    }
    // Sitios marcados como «nunca».
    let never = a.store.never_list();
    if !never.is_empty() {
        y += 12.0;
        g.text(s::PW_NEVER_LIST, g.r(x, y, cw, 30.0), 15.0, t.text, true);
        y += 36.0;
        for o in never {
            let row = g.r(x, y, cw, 40.0);
            y += 40.0;
            if !g.visible(&row) {
                continue;
            }
            let fonts = g.p.fonts;
            let site = origin::elide_line(&display_origin(o), |o| fonts.measure(o, 13.0, false) <= cw - 80.0);
            g.p.text_in(&site, Rect::new(row.x + 16.0, row.y, cw - 80.0, row.h), 13.0, t.text, false, Align::Left);
            let xr = Rect::new(row.right() - 38.0, row.y + 6.0, 28.0, 28.0);
            if g.act(xr, PageAction::Pw(PwAction::RemoveNever(o.clone()))) {
                g.p.rrect(xr, 14.0, t.button_hover);
            }
            g.p.icon(Icon::Close, xr.inflate(-6.0, -6.0), t.icon);
        }
    }
}

pub(super) fn addresses(g: &mut Pg, w: &BrowserWindow, sh: &Shared) {
    let t = g.t;
    let a = &sh.autofill;
    let (x, cw) = column(g.c, 720.0);
    let mut y = page_title(g, x, cw, s::ADDRESSES);
    message(g, sh, x, &mut y, cw);
    if a.addresses.unread() {
        unread(g, s::ADDR_UNREAD, x, y, cw);
        if a.addresses.blocked() {
            return;
        }
        y += 84.0;
    }
    let on = a.store.pref(PREF_ADDRESSES);
    let card = g.r(x, y, cw, 84.0);
    g.card(card);
    g.toggle(Rect::new(card.x, card.y + 4.0, cw, 44.0), s::ADDR_ENABLE, on, PageAction::Pw(PwAction::Pref(PREF_ADDRESSES)));
    g.p.text_in(s::ADDR_ENABLE_TEXT, Rect::new(card.x + 16.0, card.y + 48.0, cw - 32.0, 28.0), 12.0, t.text_dim, false, Align::Left);
    y += 100.0;
    if matches!(a.editing, Some(EditTarget::Address)) {
        let card = g.r(x, y, cw, 5.0 * 58.0 + 60.0);
        g.card(card);
        for (n, label) in s::ADDR_FIELDS.iter().enumerate() {
            let (col, rowi) = (n % 2, n / 2);
            let fw = (cw - 48.0) / 2.0;
            form_field(g, w, Rect::new(card.x + 16.0 + col as f32 * (fw + 16.0), card.y + 12.0 + rowi as f32 * 58.0, fw, 50.0), label, n, false);
        }
        g.button(Rect::new(card.right() - 170.0, card.bottom() - 46.0, 154.0, 32.0), s::PW_SAVE_CHANGES, PageAction::Pw(PwAction::SaveEdit), true);
        g.button(Rect::new(card.right() - 280.0, card.bottom() - 46.0, 100.0, 32.0), s::CANCEL, PageAction::Pw(PwAction::CancelEdit), false);
        y += card.h + 16.0;
    } else {
        g.button(g.r(x, y, 170.0, 36.0), s::ADDR_ADD, PageAction::Pw(PwAction::AddAddress), true);
        y += 52.0;
    }
    if a.addresses.list.is_empty() {
        g.text(s::ADDR_EMPTY, g.r(x, y, cw, 24.0), 13.0, t.text_dim, false);
        return;
    }
    for (i, ad) in a.addresses.list.iter().enumerate() {
        let row = g.r(x, y, cw, 56.0);
        y += 62.0;
        if !g.visible(&row) {
            continue;
        }
        g.card(row);
        g.p.icon(Icon::Home, Rect::new(row.x + 14.0, row.y + 19.0, 18.0, 18.0), t.icon);
        g.p.text_in(&ad.name, Rect::new(row.x + 44.0, row.y + 6.0, cw - 120.0, 22.0), 13.0, t.text, true, Align::Left);
        g.p.text_in(&ad.summary(), Rect::new(row.x + 44.0, row.y + 28.0, cw - 120.0, 20.0), 12.0, t.text_dim, false, Align::Left);
        let xr = Rect::new(row.right() - 44.0, row.y + 14.0, 28.0, 28.0);
        if g.act(xr, PageAction::Pw(PwAction::RemoveAddress(i))) {
            g.p.rrect(xr, 14.0, t.button_hover);
        }
        g.p.icon(Icon::Trash, xr.inflate(-6.0, -6.0), t.icon);
    }
}
