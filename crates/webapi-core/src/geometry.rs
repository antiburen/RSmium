//! Geometria: `DOMRect`, `DOMRectList`, `getBoundingClientRect`, medidas de
//! cliente y desplazamiento, `offset*`, `scroll*` y `elementFromPoint`. Todo lo
//! calcula el integrador.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::element::this_element;
use crate::exc::dom_err;
use crate::host::{Rect, ScrollBehavior};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

pub(crate) fn union(rects: &[Rect]) -> Rect {
    let mut it = rects.iter().filter(|r| r.width != 0.0 || r.height != 0.0);
    let Some(first) = it.next().or(rects.first()) else { return Rect::default() };
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x + first.width, first.y + first.height);
    for r in it {
        x0 = x0.min(r.x);
        y0 = y0.min(r.y);
        x1 = x1.max(r.x + r.width);
        y1 = y1.max(r.y + r.height);
    }
    Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

fn make_rect(cx: &Cx, rt: &mut Runtime, class: &str, r: Rect, call: Option<&CallInfo>) -> HostResult {
    let c = cx.c().get(class);
    let v = match call {
        Some(call) => cx.new_obj_for(rt, call, c, ObjData::Plain)?,
        None => cx.new_obj(rt, c, ObjData::Plain)?,
    };
    for (k, n) in [("x", r.x), ("y", r.y), ("w", r.width), ("h", r.height)] {
        cx.slot_set(rt, v, k, Value::number(n))?;
    }
    Ok(v)
}
/// Interfaz de Geometry Interfaces de un objeto que se clona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Kind {
    Rect,
    RectReadOnly,
    Point,
    PointReadOnly,
    Matrix,
    MatrixReadOnly,
}

impl Kind {
    /// En el orden del numero con el que cada una viaja (y el que usa `matrix.rs`).
    const ALL: [Kind; 6] = [Kind::Rect, Kind::RectReadOnly, Kind::Point, Kind::PointReadOnly, Kind::Matrix, Kind::MatrixReadOnly];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Kind> {
        Kind::ALL.get(usize::from(code)).copied()
    }

    /// Cuantos numeros lleva: una matriz, 6 si es 2D y 16 si no.
    pub fn takes(self, n: usize) -> bool {
        match self {
            Kind::Matrix | Kind::MatrixReadOnly => n == 6 || n == 16,
            _ => n == 4,
        }
    }
}

/// `v` es un `DOMRect` o `DOMRectReadOnly` de esta ventana.
pub(crate) fn is_rect(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    rect_kind(cx, rt, v).is_some()
}

fn rect_kind(cx: &Cx, rt: &Runtime, v: Value) -> Option<Kind> {
    let (class, _) = cx.own_data(rt, v)?;
    if class == cx.c().get("DOMRect") { Some(Kind::Rect) } else { (class == cx.c().get("DOMRectReadOnly")).then_some(Kind::RectReadOnly) }
}

/// Los numeros de un `DOMPoint` o una `DOMMatrix` (de esta ventana o de otra del runtime), que
/// escribe `matrix.rs`: `[interfaz, numeros...]` o `undefined`.
fn scripted(cx: &Cx, rt: &mut Runtime, v: Value) -> HostResult {
    // Solo una instancia de una interfaz hecha en JS puede serlo.
    if rt.builtin_class(v) != Some("Platform") {
        return Ok(Value::UNDEFINED);
    }
    // Lo que guarda cada uno esta en la ventana de su constructor, que no siempre es la del objeto
    // (`new marco.DOMPointReadOnly()` crea uno de quien llama): se pregunta a las de este origen.
    let mut windows = crate::blank::family(cx);
    if let Some((agent, _)) = crate::agent::of(&windows[0]) {
        for page in agent.live() {
            windows.extend(std::iter::once(page.cx.clone()).chain(crate::blank::descendants(&page.cx).into_iter().map(|c| c.cx)));
        }
    }
    for w in std::iter::once(cx.self_rc()).chain(windows) {
        let f = w.misc(rt, "domRead");
        if f.is_object() {
            let found = rt.call_raw(f, Value::UNDEFINED, &[v])?;
            if found.is_object() {
                return Ok(found);
            }
        }
    }
    Ok(Value::UNDEFINED)
}

/// `v` es un objeto de Geometry Interfaces (un `DOMRect`, de la ventana `cx`).
pub(crate) fn is_geometry(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    Ok(is_rect(cx, rt, v) || scripted(cx, rt, v)?.is_object())
}

/// La interfaz y los numeros de `v`, si es de Geometry Interfaces; `cx` es su ventana.
pub(crate) fn read(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<(Kind, Vec<f64>)>> {
    if let Some(kind) = rect_kind(cx, rt, v) {
        let mut values = Vec::with_capacity(4);
        for k in ["x", "y", "w", "h"] {
            values.push(rect_field(cx, rt, v, k)?);
        }
        return Ok(Some((kind, values)));
    }
    let list = scripted(cx, rt, v)?;
    if !list.is_object() {
        return Ok(None);
    }
    let keep = rt.root(list);
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut all = Vec::with_capacity(17);
    for i in 0..n.min(17) {
        all.push(rt.get_index(list, i).map_err(|e| cx.jerr(e))?.as_number().unwrap_or(f64::NAN));
    }
    drop(keep);
    let Some((&code, values)) = all.split_first() else { return Ok(None) };
    Ok(Kind::from_code(code as u8).filter(|k| k.takes(values.len())).map(|k| (k, values.to_vec())))
}

/// El objeto de la interfaz `kind` con esos numeros, en el realm activo, que es el de `cx`.
pub(crate) fn build(cx: &Cx, rt: &mut Runtime, kind: Kind, values: &[f64]) -> HostResult {
    let class = match kind {
        Kind::Rect => "DOMRect",
        Kind::RectReadOnly => "DOMRectReadOnly",
        _ => {
            let list: Vec<Value> = values.iter().map(|&n| Value::number(n)).collect();
            let list = rt.array(&list)?;
            let keep = rt.root(list);
            let f = cx.misc(rt, "domMake");
            let v = rt.call_raw(f, Value::UNDEFINED, &[Value::number(f64::from(kind.code())), list]);
            drop(keep);
            return v;
        }
    };
    let &[x, y, width, height] = values else { return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned.")) };
    make_rect(cx, rt, class, Rect { x, y, width, height }, None)
}

#[doc(hidden)] // interno de rsm-webapi
pub fn dom_rect(cx: &Cx, rt: &mut Runtime, r: Rect) -> HostResult {
    make_rect(cx, rt, "DOMRect", r, None)
}
pub(crate) fn rect_list(cx: &Cx, rt: &mut Runtime, rects: &[Rect]) -> HostResult {
    let c = cx.c().get("DOMRectList");
    cx.new_obj(rt, c, ObjData::Rects(rects.to_vec()))
}
fn rects_of(cx: &Cx, d: u64) -> Option<Vec<Rect>> {
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Rects(r)) => Some(r.clone()),
        _ => None,
    }
}
fn rect_field(cx: &Cx, rt: &mut Runtime, v: Value, k: &str) -> Res<f64> {
    let x = cx.slot_get(rt, v, k)?;
    match x.as_number() {
        Some(n) => Ok(n),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn rect_get(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let x = rect_field(cx, rt, call.this, "x")?;
        let y = rect_field(cx, rt, call.this, "y")?;
        let w = rect_field(cx, rt, call.this, "w")?;
        let h = rect_field(cx, rt, call.this, "h")?;
        num(match which {
            "x" => x,
            "y" => y,
            "width" => w,
            "height" => h,
            "top" => y.min(y + h),
            "bottom" => y.max(y + h),
            "left" => x.min(x + w),
            _ => x.max(x + w),
        })
    }
}
fn rect_set(slot: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        rect_field(cx, rt, call.this, slot)?;
        let n = to_num(cx, rt, call.arg(0))?;
        cx.slot_set(rt, call.this, slot, Value::number(n))?;
        UNDEF
    }
}

fn client_rects(cx: &Cx, n: NodeId) -> Vec<Rect> {
    if !cx.doc().is_connected(n) {
        return Vec::new();
    }
    cx.with_host(|h, d| h.client_rects(d, n))
}

fn metrics(cx: &Cx, n: NodeId) -> crate::host::ScrollMetrics {
    let d = cx.doc();
    let is_root = d.document_element() == Some(n) || (d.quirks_mode == rsm_dom::QuirksMode::Quirks && crate::document::body_of(&d, d.root()) == Some(n));
    drop(d);
    cx.with_host(|h, d| h.scroll_metrics(d, if is_root { None } else { Some(n) }))
}

fn scroll_opts(cx: &Cx, rt: &mut Runtime, call: &CallInfo, rel: bool, n: Option<NodeId>) -> Res<()> {
    let cur = match n {
        Some(n) => metrics(cx, n),
        None => {
            let vp = cx.host().viewport();
            crate::host::ScrollMetrics { scroll_left: vp.scroll_x, scroll_top: vp.scroll_y, ..Default::default() }
        }
    };
    let (mut x, mut y, mut behavior) = (if rel { 0.0 } else { cur.scroll_left }, if rel { 0.0 } else { cur.scroll_top }, ScrollBehavior::Auto);
    if call.arg(0).is_object() {
        if let Some(v) = dict_num(cx, rt, call.arg(0), "left")? {
            x = v;
        }
        if let Some(v) = dict_num(cx, rt, call.arg(0), "top")? {
            y = v;
        }
        if let Some(b) = dict_str(cx, rt, call.arg(0), "behavior")? {
            behavior = match b.as_str() {
                "smooth" => ScrollBehavior::Smooth,
                "instant" => ScrollBehavior::Instant,
                _ => ScrollBehavior::Auto,
            };
        }
    } else if !call.args.is_empty() {
        x = to_num(cx, rt, call.arg(0))?;
        y = to_num(cx, rt, call.arg(1))?;
    }
    let fix = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (x, y) = if rel { (cur.scroll_left + fix(x), cur.scroll_top + fix(y)) } else { (fix(x), fix(y)) };
    cx.with_host(|h, d| if rel { h.scroll_relative(d, n, x, y, behavior) } else { h.scroll_to(d, n, x, y, behavior) });
    Ok(())
}
pub(crate) fn window_scroll(cx: &Cx, rt: &mut Runtime, call: &CallInfo, rel: bool) -> HostResult {
    scroll_opts(cx, rt, call, rel, None)?;
    UNDEF
}

fn metric(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let m = metrics(cx, n);
        num(match which {
            0 => m.client_top,
            1 => m.client_left,
            2 => m.client_width,
            3 => m.client_height,
            4 => m.scroll_top,
            5 => m.scroll_left,
            6 => m.scroll_width,
            _ => m.scroll_height,
        })
    }
}
fn set_scroll(top: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = to_num(cx, rt, call.arg(0))?;
        let v = if v.is_finite() { v } else { 0.0 };
        let m = metrics(cx, n);
        let (x, y) = if top { (m.scroll_left, v) } else { (v, m.scroll_top) };
        let root = cx.doc().document_element() == Some(n);
        cx.with_host(|h, d| h.scroll_to(d, if root { None } else { Some(n) }, x, y, ScrollBehavior::Auto));
        UNDEF
    }
}

pub(crate) fn element_mixin(c: Cls) -> Cls {
    c.method("getClientRects", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let r = client_rects(cx, n);
        rect_list(cx, rt, &r)
    })
    .method("getBoundingClientRect", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let r = client_rects(cx, n);
        dom_rect(cx, rt, union(&r))
    })
    .getter("clientTop", metric(0))
    .getter("clientLeft", metric(1))
    .getter("clientWidth", metric(2))
    .getter("clientHeight", metric(3))
    .accessor("scrollTop", metric(4), set_scroll(true))
    .accessor("scrollLeft", metric(5), set_scroll(false))
    .getter("scrollWidth", metric(6))
    .getter("scrollHeight", metric(7))
    .method("scroll", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        scroll_opts(cx, rt, call, false, Some(n))?;
        UNDEF
    })
    .method("scrollTo", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        scroll_opts(cx, rt, call, false, Some(n))?;
        UNDEF
    })
    .method("scrollBy", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        scroll_opts(cx, rt, call, true, Some(n))?;
        UNDEF
    })
    .method("scrollIntoView", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let a = call.arg(0);
        let (mut block, mut inline, mut behavior) = ("start".to_string(), "nearest".to_string(), ScrollBehavior::Auto);
        if a.is_object() {
            if let Some(b) = dict_str(cx, rt, a, "block")? {
                block = b;
            }
            if let Some(i) = dict_str(cx, rt, a, "inline")? {
                inline = i;
            }
            if dict_str(cx, rt, a, "behavior")?.as_deref() == Some("smooth") {
                behavior = ScrollBehavior::Smooth;
            }
        } else if !a.is_undefined() && !rt.to_boolean(a) {
            block = "end".into();
        }
        cx.with_host(|h, d| h.scroll_into_view(d, n, &block, &inline, behavior));
        UNDEF
    })
    .method("checkVisibility", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        boolean(cx.with_host(|h, d| h.computed_style(d, n, None)).is_some())
    })
}

fn offset(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !cx.doc().is_connected(n) {
            return if which == 0 { Ok(Value::NULL) } else { num(0.0) };
        }
        let b = cx.with_host(|h, d| h.offset_box(d, n));
        match which {
            0 => cx.wrap_opt(rt, b.parent),
            1 => num(b.top),
            2 => num(b.left),
            3 => num(b.width),
            _ => num(b.height),
        }
    }
}
pub(crate) fn offset_mixin(c: Cls) -> Cls {
    c.getter("offsetParent", offset(0))
        .getter("offsetTop", offset(1))
        .getter("offsetLeft", offset(2))
        .getter("offsetWidth", offset(3))
        .getter("offsetHeight", offset(4))
}

pub(crate) fn element_from_point(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 2, "elementFromPoint")?;
    let x = to_num(cx, rt, call.arg(0))?;
    let y = to_num(cx, rt, call.arg(1))?;
    if !x.is_finite() || !y.is_finite() {
        return Err(cx.type_error(rt, "The provided double value is non-finite."));
    }
    let r = cx.with_host(|h, d| h.element_from_point(d, x, y));
    let r = r.map(|n| retarget_to_this(cx, rt, call, n));
    cx.wrap_opt(rt, r)
}

/// Con arboles de sombra, el nodo visto desde el documento o la raiz de sombra de `this`.
fn retarget_to_this(cx: &Cx, rt: &Runtime, call: &CallInfo, n: NodeId) -> NodeId {
    let d = cx.doc();
    if !d.has_shadow_trees() {
        return n;
    }
    let ctx = cx.node_of(rt, call.this).unwrap_or_else(|| d.root());
    crate::shadow::retarget(&d, n, ctx)
}
pub(crate) fn elements_from_point(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 2, "elementsFromPoint")?;
    let x = to_num(cx, rt, call.arg(0))?;
    let y = to_num(cx, rt, call.arg(1))?;
    let mut seen = Vec::new();
    for n in cx.with_host(|h, d| h.elements_from_point(d, x, y)) {
        let n = retarget_to_this(cx, rt, call, n);
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    let mut items = Vec::with_capacity(seen.len());
    for n in seen {
        items.push(cx.wrap(rt, n)?);
    }
    array(rt, &items)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let ctor = |class: &'static str| {
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| -> HostResult {
            let mut v = [0.0; 4];
            for (i, x) in v.iter_mut().enumerate() {
                if !call.arg(i).is_undefined() {
                    *x = to_num(cx, rt, call.arg(i))?;
                }
            }
            make_rect(cx, rt, class, Rect { x: v[0], y: v[1], width: v[2], height: v[3] }, Some(call))
        }
    };
    let mut ro = Cls::new(cx, "DOMRectReadOnly").ctor(ctor("DOMRectReadOnly"));
    for k in ["x", "y", "width", "height", "top", "right", "bottom", "left"] {
        ro = ro.getter(k, rect_get(k));
    }
    let ro = ro
        .method("toJSON", 0, |cx, rt, call| {
            let o = rt.object();
            for k in ["x", "y", "width", "height", "top", "right", "bottom", "left"] {
                let v = rect_get(k)(cx, rt, call)?;
                define(cx, rt, o, k, v)?;
            }
            Ok(o)
        })
        .static_method("fromRect", 0, |cx, rt, call| {
            let o = call.arg(0);
            let mut v = [0.0; 4];
            for (i, k) in ["x", "y", "width", "height"].iter().enumerate() {
                v[i] = dict_num(cx, rt, o, k)?.unwrap_or(0.0);
            }
            make_rect(cx, rt, "DOMRectReadOnly", Rect { x: v[0], y: v[1], width: v[2], height: v[3] }, None)
        })
        .obj(rt, reg);
    Cls::new(cx, "DOMRect")
        .parent(ro)
        .ctor(ctor("DOMRect"))
        .accessor("x", rect_get("x"), rect_set("x"))
        .accessor("y", rect_get("y"), rect_set("y"))
        .accessor("width", rect_get("width"), rect_set("w"))
        .accessor("height", rect_get("height"), rect_set("h"))
        .static_method("fromRect", 0, |cx, rt, call| {
            let o = call.arg(0);
            let mut v = [0.0; 4];
            for (i, k) in ["x", "y", "width", "height"].iter().enumerate() {
                v[i] = dict_num(cx, rt, o, k)?.unwrap_or(0.0);
            }
            dom_rect(cx, rt, Rect { x: v[0], y: v[1], width: v[2], height: v[3] })
        })
        .obj(rt, reg);
    Cls::new(cx, "DOMRectList")
        .getter("length", |cx, rt, call| {
            let r = cx.obj_data(rt, call.this).and_then(|d| rects_of(cx, d));
            num(r.map_or(0, |r| r.len()) as f64)
        })
        .method("item", 1, |cx, rt, call| {
            let i = to_u32(cx, rt, call.arg(0))?;
            let r = cx.obj_data(rt, call.this).and_then(|d| rects_of(cx, d)).and_then(|r| r.get(i as usize).copied());
            match r {
                Some(r) => dom_rect(cx, rt, r),
                None => Ok(Value::NULL),
            }
        })
        .indexed(
            |cx, rt, d, i| match rects_of(cx, d).and_then(|r| r.get(i as usize).copied()) {
                Some(r) => dom_rect(cx, rt, r).map(Some),
                None => Ok(None),
            },
            |cx, _, d| rects_of(cx, d).map_or(0, |r| r.len() as u32),
        )
        .obj(rt, reg);
    Ok(())
}
