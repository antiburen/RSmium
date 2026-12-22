//! Hojas construidas por los scripts: `new CSSStyleSheet()`, `replace()` y `replaceSync()`. Las
//! guarda el nucleo (`shadow`), que las publica donde estan adoptadas.

use crate::bind::*;
use crate::cx::{Cx, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use crate::rules::{SheetData, SheetRec, detach_all, refill, this_sheet};
use crate::shadow::{CONSTRUCTED, add_constructed_sheet, modify_style_sheet};
use rsm_js::{CallInfo, HostResult, Runtime};

fn parse_sheet(cx: &Cx, text: &str) -> rsm_css::StyleSheet {
    let base = cx.page.borrow().url.as_str().to_string();
    let mut s = rsm_css::StyleSheet::parse(&rsm_css::svg::preprocess(text), rsm_css::ParseOptions { quirks: false, base: Some(base.into()) });
    // Las hojas construidas no admiten `@import`.
    s.rules
        .retain(|r| !matches!(r, rsm_css::CssRule::Import(_)) && !matches!(r, rsm_css::CssRule::Unknown { name, .. } if name.eq_ignore_ascii_case("import")));
    s
}

/// `new CSSStyleSheet(options)`.
pub(crate) fn sheet_ctor(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    if c.new_target.is_none() {
        return Err(cx.type_error(rt, "Failed to construct 'CSSStyleSheet': Please use the 'new' operator."));
    }
    let media = dict_get(cx, rt, c.arg(0), "media")?;
    let media = if media.is_undefined() { String::new() } else { to_str(cx, rt, media)? };
    let disabled = dict_bool(cx, rt, c.arg(0), "disabled", false)?;
    let sheet = rsm_css::StyleSheet { media: rsm_css::MediaList::parse_str(&media), disabled, ..Default::default() };
    let id = add_constructed_sheet(cx, rt, sheet)?;
    let data = SheetData { rec: SheetRec::by_id(id), href: None, title: None };
    let class = cx.c().get("CSSStyleSheet");
    cx.new_obj_for(rt, c, class, ObjData::area_new(data))
}

/// `replace()` y `replaceSync()`.
pub(crate) fn sheet_replace(cx: &Cx, rt: &mut Runtime, c: &CallInfo, promise: bool) -> HostResult {
    let Some(id) = this_sheet(cx, rt, c)?.id().filter(|id| id & CONSTRUCTED != 0) else {
        let e = dom_err(cx, rt, "NotAllowedError", "Can't call replace on non-constructed CSSStyleSheets.");
        if promise {
            let p = rt.create_promise();
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            return Ok(p);
        }
        return Err(e);
    };
    let text = arg_str(cx, rt, c, 0)?;
    let new = parse_sheet(cx, &text);
    // Las reglas que ya se entregaron dejan de estar en la hoja; la lista pasa a las nuevas.
    detach_all(cx, rt, c.this)?;
    modify_style_sheet(cx, id, &mut |s| {
        s.rules = new.rules.clone();
    });
    refill(cx, rt, c.this)?;
    if promise {
        let p = rt.create_promise();
        rt.fulfill_promise(p, c.this).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    UNDEF
}
