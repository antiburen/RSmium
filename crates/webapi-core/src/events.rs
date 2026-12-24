//! `EventTarget`, `Event` y sus subclases, despacho con captura y burbuja,
//! manejadores `on*` (de propiedad y de atributo) e informe de excepciones.

use crate::bind::*;
use crate::cx::{Cx, Listener, Res, UNDEF, slot};
use crate::exc::dom_err;
use crate::obj::ObjData;
use crate::shadow::Seen;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value, ValueType};
use std::cell::Cell;
use std::rc::Rc;

pub const NONE: u8 = 0;
pub const CAPTURING: u8 = 1;
pub const AT_TARGET: u8 = 2;
pub const BUBBLING: u8 = 3;

/// Campo de un evento.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum F {
    /// Numero (por defecto 0).
    N,
    /// Booleano.
    B,
    /// Cadena (por defecto "").
    S,
    /// Cadena o null (por defecto null).
    Sn,
    /// Valor JS (por defecto null).
    J,
    /// Valor JS (por defecto undefined).
    Ju,
}

/// Objetivo y antepasados de un despacho, con el envoltorio de los que ya lo tenian.
pub(crate) type Route = Rc<Vec<(Tgt, Value)>>;

/// Cuantas rutas vacias se guardan y con cuanto sitio como mucho: un despacho profundo no deja
/// su memoria ocupada.
const SPARE_ROUTES: usize = 4;
const SPARE_ROUTE_LEN: usize = 64;

/// Guarda el sitio de una ruta que ya nadie tiene para el siguiente despacho.
fn recycle(cx: &Cx, mut route: Route) {
    let Some(v) = Rc::get_mut(&mut route) else { return };
    v.clear();
    let mut s = cx.s.borrow_mut();
    if v.capacity() <= SPARE_ROUTE_LEN && s.spare_routes.len() < SPARE_ROUTES {
        s.spare_routes.push(route);
    }
}

/// Ruta de un despacho en curso, para `composedPath()`.
#[derive(Clone)]
struct Path {
    route: Route,
    /// Lo que ve cada punto, si el documento tiene arboles de sombra.
    seen: Option<Rc<Vec<Seen>>>,
    /// El punto cuyos oyentes se estan llamando.
    at: usize,
}

#[derive(Clone, Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct EventData {
    pub ty: Rc<str>,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub stop: bool,
    pub stop_immediate: bool,
    pub canceled: bool,
    pub in_passive: bool,
    pub initialized: bool,
    pub dispatching: bool,
    /// `isTrusted`. Privado: solo lo pone este modulo (`new_event_by`, y lo quita quien lo despacha o
    /// reinicia a mano).
    trusted: bool,
    pub phase: u8,
    pub time: f64,
    /// La ruta del despacho en curso sobre un nodo.
    path: Option<Path>,
    pub nums: Vec<(&'static str, f64)>,
    pub strs: Vec<(&'static str, Option<Rc<str>>)>,
}
impl EventData {
    /// `isTrusted`: lo creo el navegador.
    pub fn is_trusted(&self) -> bool {
        self.trusted
    }
    pub fn num(&self, k: &str) -> f64 {
        self.nums.iter().find(|x| x.0 == k).map_or(0.0, |x| x.1)
    }
    pub fn set_num(&mut self, k: &'static str, v: f64) {
        match self.nums.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 = v,
            None => self.nums.push((k, v)),
        }
    }
    pub fn str(&self, k: &str) -> Option<Rc<str>> {
        self.strs.iter().find(|x| x.0 == k).and_then(|x| x.1.clone())
    }
    pub fn set_str(&mut self, k: &'static str, v: Option<Rc<str>>) {
        match self.strs.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 = v,
            None => self.strs.push((k, v)),
        }
    }
}

/// Clases de evento: (nombre, padre, miembros del diccionario de inicializacion).
pub(crate) const EVENT_CLASSES: &[(&str, &str, &[(&str, F)])] = &[
    ("CustomEvent", "Event", &[("detail", F::J)]),
    ("TrackEvent", "Event", &[("track", F::J)]),
    ("PictureInPictureEvent", "Event", &[("pictureInPictureWindow", F::J)]),
    ("IDBVersionChangeEvent", "Event", &[("oldVersion", F::N), ("newVersion", F::J)]),
    ("UIEvent", "Event", &[("view", F::J), ("detail", F::N), ("sourceCapabilities", F::J)]),
    (
        "MouseEvent",
        "UIEvent",
        &[
            ("screenX", F::N),
            ("screenY", F::N),
            ("clientX", F::N),
            ("clientY", F::N),
            ("ctrlKey", F::B),
            ("shiftKey", F::B),
            ("altKey", F::B),
            ("metaKey", F::B),
            ("button", F::N),
            ("buttons", F::N),
            ("relatedTarget", F::J),
            ("movementX", F::N),
            ("movementY", F::N),
        ],
    ),
    (
        "PointerEvent",
        "MouseEvent",
        &[
            ("pointerId", F::N),
            ("width", F::N),
            ("height", F::N),
            ("pressure", F::N),
            ("tangentialPressure", F::N),
            ("tiltX", F::N),
            ("tiltY", F::N),
            ("twist", F::N),
            ("altitudeAngle", F::N),
            ("azimuthAngle", F::N),
            ("pointerType", F::S),
            ("isPrimary", F::B),
        ],
    ),
    (
        "WheelEvent",
        "MouseEvent",
        &[("deltaX", F::N), ("deltaY", F::N), ("deltaZ", F::N), ("deltaMode", F::N), ("wheelDeltaX", F::N), ("wheelDeltaY", F::N), ("wheelDelta", F::N)],
    ),
    ("DragEvent", "MouseEvent", &[("dataTransfer", F::J)]),
    ("FocusEvent", "UIEvent", &[("relatedTarget", F::J)]),
    (
        "KeyboardEvent",
        "UIEvent",
        &[
            ("key", F::S),
            ("code", F::S),
            ("location", F::N),
            ("ctrlKey", F::B),
            ("shiftKey", F::B),
            ("altKey", F::B),
            ("metaKey", F::B),
            ("repeat", F::B),
            ("isComposing", F::B),
            ("charCode", F::N),
            ("keyCode", F::N),
        ],
    ),
    ("InputEvent", "UIEvent", &[("data", F::Sn), ("isComposing", F::B), ("inputType", F::S), ("dataTransfer", F::J)]),
    ("ClipboardEvent", "Event", &[("clipboardData", F::J)]),
    ("CompositionEvent", "UIEvent", &[("data", F::S)]),
    ("ErrorEvent", "Event", &[("message", F::S), ("filename", F::S), ("lineno", F::N), ("colno", F::N), ("error", F::Ju)]),
    ("CloseEvent", "Event", &[("wasClean", F::B), ("code", F::N), ("reason", F::S)]),
    ("PromiseRejectionEvent", "Event", &[("promise", F::J), ("reason", F::Ju)]),
    ("MessageEvent", "Event", &[("data", F::J), ("origin", F::S), ("lastEventId", F::S), ("source", F::J), ("ports", F::J)]),
    ("ProgressEvent", "Event", &[("lengthComputable", F::B), ("loaded", F::N), ("total", F::N)]),
    ("HashChangeEvent", "Event", &[("oldURL", F::S), ("newURL", F::S)]),
    ("PopStateEvent", "Event", &[("state", F::J)]),
    ("PageTransitionEvent", "Event", &[("persisted", F::B)]),
    ("StorageEvent", "Event", &[("key", F::Sn), ("oldValue", F::Sn), ("newValue", F::Sn), ("url", F::S), ("storageArea", F::J)]),
    ("SubmitEvent", "Event", &[("submitter", F::J)]),
    ("FormDataEvent", "Event", &[("formData", F::J)]),
    ("ToggleEvent", "Event", &[("oldState", F::S), ("newState", F::S)]),
    ("BeforeUnloadEvent", "Event", &[]),
    ("MediaQueryListEvent", "Event", &[("media", F::S), ("matches", F::B)]),
    ("AnimationEvent", "Event", &[("animation", F::J), ("animationName", F::S), ("elapsedTime", F::N), ("pseudoElement", F::S)]),
    ("TransitionEvent", "Event", &[("animation", F::J), ("propertyName", F::S), ("elapsedTime", F::N), ("pseudoElement", F::S)]),
    ("WebGLContextEvent", "Event", &[("statusMessage", F::S)]),
    (
        "SecurityPolicyViolationEvent",
        "Event",
        &[
            ("documentURI", F::S),
            ("referrer", F::S),
            ("blockedURI", F::S),
            ("effectiveDirective", F::S),
            ("violatedDirective", F::S),
            ("originalPolicy", F::S),
            ("sourceFile", F::S),
            ("sample", F::S),
            ("disposition", F::S),
            ("statusCode", F::N),
            ("lineNumber", F::N),
            ("columnNumber", F::N),
        ],
    ),
];

/// `ToInt32` de WebIDL, para los miembros `long` de un diccionario.
fn to_int32(x: f64) -> i32 {
    if x.is_finite() { x.trunc().rem_euclid(4_294_967_296.0) as u32 as i32 } else { 0 }
}

/// `wheelDelta`: el eje vertical, o el horizontal si aquel no se movio.
pub(crate) fn wheel_delta(x: f64, y: f64) -> f64 {
    if y != 0.0 { y } else { x }
}

fn members_of(class: &str) -> Vec<(&'static str, F)> {
    // Miembros propios y heredados.
    let mut out = Vec::new();
    let mut cur = class;
    while let Some(&(_, parent, m)) = EVENT_CLASSES.iter().find(|c| c.0 == cur) {
        for &(n, f) in m.iter().rev() {
            if !out.iter().any(|x: &(&str, F)| x.0 == n) {
                out.push((n, f));
            }
        }
        cur = parent;
    }
    out.reverse();
    out
}

#[doc(hidden)] // interno de rsm-webapi
pub fn event_data(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Event(_))).then_some(d)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn with_event<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut EventData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Event(e)) => Some(f(e)),
        _ => None,
    }
}
fn this_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match event_data(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Crea un evento de la clase dada, ya inicializado.
#[doc(hidden)] // interno de rsm-webapi
pub fn new_event(cx: &Cx, rt: &mut Runtime, class: &str, ty: &str, bubbles: bool, cancelable: bool) -> Res<(Value, u64)> {
    let c = cx.c().get(class);
    let time = crate::window_api::coarse_now(cx);
    let data = EventData { ty: ty.into(), bubbles, cancelable, initialized: true, time, ..Default::default() };
    let v = cx.new_event_obj(rt, c, ObjData::Event(Box::new(data)))?;
    let d = cx.obj_data(rt, v).unwrap_or(0);
    Ok((v, d))
}

/// Un evento del navegador (`isTrusted`), recien creado aqui. Es la unica manera de que un evento
/// sea de confianza: nada marca un objeto que ya existe, asi que un guion (tampoco los internos)
/// no puede hacer pasar por del navegador un objeto elegido por la pagina.
#[doc(hidden)] // interno de rsm-webapi
pub fn new_trusted_event(cx: &Cx, rt: &mut Runtime, class: &str, ty: &str, bubbles: bool, cancelable: bool) -> Res<(Value, u64)> {
    new_event_by(cx, rt, class, ty, bubbles, cancelable, true)
}

/// Como `new_trusted_event` si `by_browser`; si no, un evento corriente.
#[doc(hidden)] // interno de rsm-webapi
pub fn new_event_by(cx: &Cx, rt: &mut Runtime, class: &str, ty: &str, bubbles: bool, cancelable: bool, by_browser: bool) -> Res<(Value, u64)> {
    let (v, d) = new_event(cx, rt, class, ty, bubbles, cancelable)?;
    with_event(cx, d, |e| e.trusted = by_browser);
    Ok((v, d))
}

/// Despacha en `target` un evento que ya nacio de confianza: el de las clases escritas en un guion
/// interno, que lo pide creado aqui y le pone despues su prototipo y sus datos. Uno corriente (o un
/// objeto que no sea un evento) no se despacha. Devuelve falso si algun oyente lo cancelo.
#[doc(hidden)] // interno de rsm-webapi
pub fn dispatch_trusted(cx: &Cx, rt: &mut Runtime, target: Value, ev: Value) -> Res<bool> {
    let Some(d) = cx.obj_data(rt, ev) else { return Ok(true) };
    if with_event(cx, d, |e| e.trusted) != Some(true) {
        return Ok(true);
    }
    let t = target_of(cx, rt, target)?;
    let keep = rt.root(ev);
    let kept = dispatch(cx, rt, t, target, ev, d);
    drop(keep);
    kept
}

/// Constructor de la clase de evento `class` con el diccionario de `members` (ella misma o, para las
/// que no estan en la tabla, su padre).
#[doc(hidden)] // interno de rsm-webapi
pub fn event_ctor(class: &'static str, members: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        if call.new_target.is_none() {
            return Err(cx.type_error(rt, &format!("Failed to construct '{class}': Please use the 'new' operator.")));
        }
        need(cx, rt, call, 1, class)?;
        let ty = arg_str(cx, rt, call, 0)?;
        let dict = call.arg(1);
        if !dict.is_nullish() && !dict.is_object() {
            return Err(cx.type_error(rt, "The provided value is not of type 'EventInit'."));
        }
        let bubbles = dict_bool(cx, rt, dict, "bubbles", false)?;
        let cancelable = dict_bool(cx, rt, dict, "cancelable", false)?;
        let composed = dict_bool(cx, rt, dict, "composed", false)?;
        let mut data =
            EventData { ty: ty.into(), bubbles, cancelable, composed, initialized: true, time: crate::window_api::coarse_now(cx), ..Default::default() };
        let mut js: Vec<(&'static str, Value)> = Vec::new();
        for (name, f) in members_of(members) {
            let v = dict_get(cx, rt, dict, name)?;
            match f {
                F::N => data.nums.push((name, if v.is_undefined() { 0.0 } else { to_num(cx, rt, v)? })),
                F::B => data.nums.push((name, if rt.to_boolean(v) { 1.0 } else { 0.0 })),
                F::S => data.strs.push((name, Some(if v.is_undefined() { "".into() } else { to_str(cx, rt, v)?.into() }))),
                F::Sn => data.strs.push((name, if v.is_nullish() { None } else { Some(to_str(cx, rt, v)?.into()) })),
                F::J | F::Ju => {
                    if name == "relatedTarget" && !v.is_nullish() && !is_event_target(cx, rt, v) {
                        return Err(cx.type_error(rt, "Failed to read the 'relatedTarget' property: The provided value is not of type 'EventTarget'."));
                    }
                    if !v.is_nullish()
                        && let Some(iface) = match name {
                            "dataTransfer" => Some("DataTransfer"),
                            "sourceCapabilities" => Some("InputDeviceCapabilities"),
                            _ => None,
                        }
                        && !is_platform_object(cx, rt, v, iface)
                    {
                        return Err(cx.type_error(
                            rt,
                            &format!(
                                "Failed to construct '{class}': Failed to read the '{name}' property from '{class}Init': Failed to convert value to '{iface}'."
                            ),
                        ));
                    }
                    if name == "promise" && class == "PromiseRejectionEvent" && !v.is_object() {
                        return Err(cx.type_error(rt, "Failed to read the 'promise' property: Required member is undefined."));
                    }
                    if name == "formData" && !is_platform_object(cx, rt, v, "FormData") {
                        return Err(cx.type_error(rt, "Failed to construct 'FormDataEvent': Failed to read the 'formData' property: not a 'FormData'."));
                    }
                    if name == "pictureInPictureWindow" && !v.is_object() {
                        return Err(cx.type_error(rt, "Failed to read the 'pictureInPictureWindow' property: Required member is undefined."));
                    }
                    js.push((name, if v.is_undefined() && f == F::J { Value::NULL } else { v }));
                }
            }
        }
        if class == "PointerEvent" {
            if dict_get(cx, rt, dict, "width")?.is_undefined() {
                data.set_num("width", 1.0);
            }
            if dict_get(cx, rt, dict, "height")?.is_undefined() {
                data.set_num("height", 1.0);
            }
            // De la inclinacion y los angulos, el juego que no se da sale del otro.
            let mut given = [false; 4];
            for (at, name) in given.iter_mut().zip(["tiltX", "tiltY", "altitudeAngle", "azimuthAngle"]) {
                *at = !dict_get(cx, rt, dict, name)?.is_undefined();
            }
            if !given[2] {
                data.set_num("altitudeAngle", std::f64::consts::FRAC_PI_2);
            }
            match (given[0] || given[1], given[2] || given[3]) {
                (true, false) => {
                    let (altitude, azimuth) = angles_from_tilt(data.num("tiltX"), data.num("tiltY"));
                    data.set_num("altitudeAngle", altitude);
                    data.set_num("azimuthAngle", azimuth);
                }
                (false, true) => {
                    let (x, y) = tilt_from_angles(data.num("altitudeAngle"), data.num("azimuthAngle"));
                    data.set_num("tiltX", x);
                    data.set_num("tiltY", y);
                }
                _ => {}
            }
        }
        if class == "WheelEvent" {
            // Como Chrome: cada par se rellena desde el otro, y los antiguos son `long`.
            for (old, new) in [("wheelDeltaX", "deltaX"), ("wheelDeltaY", "deltaY")] {
                let legacy = to_int32(data.num(old));
                if legacy == 0 {
                    data.set_num(old, f64::from(data.num(new) as i32));
                } else {
                    data.set_num(old, f64::from(legacy));
                    if data.num(new) == 0.0 {
                        data.set_num(new, f64::from(legacy.saturating_neg()));
                    }
                }
            }
            data.set_num("wheelDelta", wheel_delta(data.num("wheelDeltaX"), data.num("wheelDeltaY")));
        }
        if class == "KeyboardEvent" || class == "MouseEvent" || class == "UIEvent" {
            // `which` es heredado; se deja en el valor del diccionario.
        }
        let c = cx.c().get(class);
        let v = cx.new_obj_for_bare(rt, call, c, ObjData::Event(Box::new(data)))?;
        for (name, jv) in js {
            cx.slot_set(rt, v, name, jv)?;
        }
        Ok(v)
    }
}

/// `altitudeAngle` y `azimuthAngle` de una inclinacion en grados.
fn angles_from_tilt(tilt_x: f64, tilt_y: f64) -> (f64, f64) {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    let (x, y) = (tilt_x.to_radians(), tilt_y.to_radians());
    let flat = tilt_x.abs() == 90.0 || tilt_y.abs() == 90.0;
    let azimuth = if tilt_x == 0.0 {
        if tilt_y > 0.0 {
            FRAC_PI_2
        } else if tilt_y < 0.0 {
            3.0 * FRAC_PI_2
        } else {
            0.0
        }
    } else if tilt_y == 0.0 {
        if tilt_x < 0.0 { PI } else { 0.0 }
    } else if flat {
        0.0
    } else {
        (y.tan().atan2(x.tan()) + TAU) % TAU
    };
    let altitude = if flat {
        0.0
    } else if tilt_x == 0.0 {
        FRAC_PI_2 - y.abs()
    } else if tilt_y == 0.0 {
        FRAC_PI_2 - x.abs()
    } else {
        (1.0 / (x.tan().powi(2) + y.tan().powi(2)).sqrt()).atan()
    };
    (altitude, azimuth)
}

/// Y al reves: `tiltX` y `tiltY`, en grados enteros.
fn tilt_from_angles(altitude: f64, azimuth: f64) -> (f64, f64) {
    use std::f64::consts::FRAC_PI_2;
    let (x, y) = if altitude != 0.0 {
        let t = altitude.tan();
        ((azimuth.cos() / t).atan(), (azimuth.sin() / t).atan())
    } else {
        // Tumbado del todo: solo cuenta hacia donde mira.
        let sign = |v: f64| if v.abs() < 1e-9 { 0.0 } else { FRAC_PI_2.copysign(v) };
        (sign(azimuth.cos()), sign(azimuth.sin()))
    };
    // `+ 0.0` quita el signo a un cero.
    (x.to_degrees().round() + 0.0, y.to_degrees().round() + 0.0)
}

/// `v` es un objeto de la interfaz `iface` (una clase del anfitrion, o `DataTransfer`, que es JS).
fn is_platform_object(cx: &Cx, rt: &mut Runtime, v: Value, iface: &str) -> bool {
    let r = if iface == "DataTransfer" {
        let f = cx.misc(rt, "clipIs");
        rt.call_raw(f, Value::UNDEFINED, &[v])
    } else {
        let p = rt.class_prototype(cx.c().get(iface));
        let f = cx.misc(rt, "isProtoOf");
        rt.call_raw(f, p, &[v])
    };
    matches!(r, Ok(r) if rt.to_boolean(r))
}

fn is_event_target(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    if rt.strict_equals(v, rt.global_object()) || cx.node_of(rt, v).is_some() {
        return true;
    }
    let p = rt.class_prototype(cx.c().get("EventTarget"));
    let f = cx.misc(rt, "isProtoOf");
    matches!(rt.call_raw(f, p, &[v]), Ok(r) if rt.to_boolean(r))
}

fn ev_num(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_event(cx, rt, call)?;
        num(with_event(cx, d, |e| e.num(name)).unwrap_or(0.0))
    }
}
fn ev_bool(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_event(cx, rt, call)?;
        boolean(with_event(cx, d, |e| e.num(name) != 0.0).unwrap_or(false))
    }
}
fn ev_str(name: &'static str, nullable: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_event(cx, rt, call)?;
        match with_event(cx, d, |e| e.str(name)).flatten() {
            Some(s) => sv(rt, &s),
            None if nullable => Ok(Value::NULL),
            None => sv(rt, ""),
        }
    }
}
/// `target` del evento `ev` (`undefined` si no se ha despachado).
#[doc(hidden)] // interno de rsm-webapi
pub fn target_of_event(cx: &Cx, rt: &mut Runtime, ev: Value) -> Value {
    let k = cx.hp().target.get(rt);
    rt.host_slot(ev, k)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn set_event_target(cx: &Cx, rt: &mut Runtime, ev: Value, v: Value) {
    let k = cx.hp().target.get(rt);
    rt.put_host_slot(ev, k, v);
}
/// `currentTarget` del evento `ev` (`undefined` si no se ha despachado).
#[doc(hidden)] // interno de rsm-webapi
pub fn current_target_of_event(cx: &Cx, rt: &mut Runtime, ev: Value) -> Value {
    let k = cx.hp().current_target.get(rt);
    rt.host_slot(ev, k)
}
fn set_current_target(cx: &Cx, rt: &mut Runtime, ev: Value, v: Value) {
    let k = cx.hp().current_target.get(rt);
    rt.put_host_slot(ev, k, v);
}
fn target_getter(of: fn(&Cx, &mut Runtime, Value) -> Value) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        this_event(cx, rt, call)?;
        let v = of(cx, rt, call.this);
        Ok(if v.is_undefined() { Value::NULL } else { v })
    }
}

fn ev_js(name: &'static str, default_null: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        this_event(cx, rt, call)?;
        let v = cx.slot_get(rt, call.this, name)?;
        Ok(if v.is_undefined() && default_null { Value::NULL } else { v })
    }
}

fn modifier_state(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_event(cx, rt, call)?;
    let key = arg_str(cx, rt, call, 0)?;
    let field = match key.as_str() {
        "Control" => "ctrlKey",
        "Shift" => "shiftKey",
        "Alt" => "altKey",
        "Meta" => "metaKey",
        _ => return boolean(false),
    };
    boolean(with_event(cx, d, |e| e.num(field) != 0.0).unwrap_or(false))
}

/// `initEvent`: tambien lo primero que hacen los `init*Event` de las areas.
pub fn init_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_event(cx, rt, call)?;
    need(cx, rt, call, 1, "initEvent")?;
    let ty = arg_str(cx, rt, call, 0)?;
    let bubbles = to_bool(rt, call.arg(1));
    let cancelable = to_bool(rt, call.arg(2));
    with_event(cx, d, |e| {
        if e.dispatching {
            return;
        }
        e.initialized = true;
        e.stop = false;
        e.stop_immediate = false;
        e.canceled = false;
        e.trusted = false;
        e.ty = ty.into();
        e.bubbles = bubbles;
        e.cancelable = cancelable;
    });
    if !with_event(cx, d, |e| e.dispatching).unwrap_or(true) {
        set_event_target(cx, rt, call.this, Value::NULL);
    }
    UNDEF
}

fn prevent_default(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_event(cx, rt, call)?;
    with_event(cx, d, |e| {
        if e.cancelable && !e.in_passive {
            e.canceled = true;
        }
    });
    UNDEF
}

fn composed_path(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    this_event(cx, rt, call)?;
    let (dispatching, path) = event_data(cx, rt, call.this).and_then(|d| with_event(cx, d, |e| (e.dispatching, e.path.clone()))).unwrap_or((false, None));
    if dispatching {
        // El despacho solo envuelve los nodos con oyentes: aqui se ensenan todos.
        if let Some(path) = path {
            let visible = match &path.seen {
                Some(seen) => crate::shadow::visible_path(seen, path.at, &path.route),
                None => path.route.to_vec(),
            };
            let mut all = Vec::with_capacity(visible.len());
            for (t, v) in visible {
                all.push(if let Tgt::Node(n) = t { cx.wrap(rt, n)? } else { v });
            }
            return array(rt, &all);
        }
        // Las rutas que da el anfitrion ([`dispatch_along`]) estan en el evento.
        let p = cx.slot_get(rt, call.this, "path")?;
        if p.is_object() {
            let f = cx.misc(rt, "arrayCopy");
            return call_fn(cx, rt, f, &[p]);
        }
    }
    array(rt, &[])
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> HostResult {
    crate::bind::call(cx, rt, f, Value::UNDEFINED, args)
}

// ---- EventTarget ----

/// Objetivo de un despacho.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Tgt {
    Window,
    Node(NodeId),
    /// Otro `EventTarget` (XHR, AbortSignal, MessagePort...), por su dato.
    Obj(u64),
}

/// Si el `EventTarget` `v` tiene algun oyente, contando los de sus propiedades `on*`.
#[doc(hidden)] // interno de rsm-webapi
pub fn has_listeners(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    listener_key(cx, rt, v).is_some_and(|k| cx.s.borrow().listeners.get(&k).is_some_and(|l| !l.is_empty()))
}

/// Clave de los oyentes de un objeto JS (`None` si no es un `EventTarget`).
fn listener_key(cx: &Cx, rt: &mut Runtime, v: Value) -> Option<u64> {
    if v.is_undefined() || rt.strict_equals(v, rt.global_object()) {
        return Some(0);
    }
    let (_, d) = cx.own_data(rt, v)?;
    match crate::cx::unpack(d).0 {
        crate::cx::TAG_NODE => Some(d),
        crate::cx::TAG_OBJ => Some(d),
        _ => None,
    }
}
fn this_target(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(Value, u64)> {
    let this = if call.this.is_nullish() { rt.global_object() } else { call.this };
    match listener_key(cx, rt, this) {
        Some(k) => {
            cx.slots_or_stamp(rt, this)?;
            Ok((this, k))
        }
        None => {
            // Objeto JS que hereda de EventTarget (subclase sin envoltorio): se le da clave propia.
            if is_event_target(cx, rt, this) {
                let k = plain_target_key(cx, rt, this)?;
                return Ok((this, k));
            }
            Err(cx.type_error(rt, "Illegal invocation"))
        }
    }
}
/// `new EventTarget()` y subclases del script: clave guardada en su ranura privada.
fn plain_target_key(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    let k = cx.slot_get(rt, v, "key")?;
    if let Some(n) = k.as_number() {
        return Ok(n as u64);
    }
    let key = {
        let mut s = cx.s.borrow_mut();
        s.listener_serial += 1;
        (4u64 << 56) | s.listener_serial
    };
    cx.slot_set(rt, v, "key", Value::number(key as f64))?;
    Ok(key)
}

pub(crate) struct AddOptions {
    pub capture: bool,
    pub once: bool,
    pub passive: Option<bool>,
    pub signal: Value,
}

/// La funcion guardada para el oyente `id`. Las claves son numeros: se leen como indices, sin
/// formar la cadena en cada despacho.
fn listener_fn(cx: &Cx, rt: &mut Runtime, store: Value, id: u64) -> Res<Value> {
    match u32::try_from(id) {
        Ok(i) if i < u32::MAX => rt.get_index(store, i).map_err(|e| cx.jerr(e)),
        _ => get(cx, rt, store, &id.to_string()),
    }
}

/// `addEventListener` con todo ya convertido. Devuelve el id del oyente.
pub(crate) fn add_listener(cx: &Cx, rt: &mut Runtime, target: Value, key: u64, ty: &str, cb: Value, o: AddOptions) -> Res<Option<u64>> {
    if cb.is_nullish() {
        return Ok(None);
    }
    if o.signal.is_object() && crate::eventloop::signal_aborted(cx, rt, o.signal) {
        return Ok(None);
    }
    let existing: Vec<Listener> =
        cx.s.borrow()
            .listeners
            .get(&key)
            .map(|v| v.iter().filter(|l| &*l.ty == ty && l.capture == o.capture && !l.handler).cloned().collect())
            .unwrap_or_default();
    if !existing.is_empty() {
        let store = cx.slot_obj(rt, target, slot::LISTENERS)?;
        for l in existing {
            let f = listener_fn(cx, rt, store, l.id)?;
            if rt.strict_equals(f, cb) {
                return Ok(None);
            }
        }
    }
    if cx.s.borrow().listeners.get(&key).is_some_and(|v| v.len() >= crate::limits::MAX_LISTENERS) {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many event listeners."));
    }
    let passive = o.passive.unwrap_or_else(|| default_passive(cx, rt, key, ty));
    let id = {
        let mut s = cx.s.borrow_mut();
        s.listener_serial += 1;
        s.listener_serial
    };
    let store = cx.slot_obj(rt, target, slot::LISTENERS)?;
    define(cx, rt, store, &id.to_string(), cb)?;
    cx.s.borrow_mut().listeners.entry(key).or_default().push(Listener {
        id,
        ty: ty.into(),
        capture: o.capture,
        once: o.once,
        passive,
        removed: Rc::new(Cell::new(false)),
        handler: false,
    });
    if ty == "change" {
        crate::window_api::hold_mql(cx, rt, target, key)?;
    }
    watch_devices(cx, rt, key, ty)?;
    if o.signal.is_object() {
        crate::eventloop::signal_add_listener_removal(cx, rt, o.signal, key, id)?;
    }
    Ok(Some(id))
}

/// Pasivo por defecto: `touchstart`, `touchmove`, `wheel`, `mousewheel` en
/// ventana, documento, `<html>` o `<body>`.
fn default_passive(cx: &Cx, rt: &Runtime, key: u64, ty: &str) -> bool {
    if !matches!(ty, "touchstart" | "touchmove" | "wheel" | "mousewheel") {
        return false;
    }
    if key == 0 {
        return true;
    }
    let (_, _, idx) = crate::cx::unpack(key);
    let s = cx.s.borrow();
    let Some(n) = s.wraps.get(idx as usize).and_then(|w| (w.data == key).then_some(w.node).flatten()) else { return false };
    drop(s);
    let d = cx.doc();
    let _ = rt;
    n == d.root() || d.document_element() == Some(n) || crate::document::body_of(&d, d.root()) == Some(n)
}

/// `document.open()`: la ventana, el documento y sus nodos se quedan sin oyentes.
#[doc(hidden)] // para rsm-webapi-frames
pub fn erase_listeners(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let mut handlers = Vec::new();
    {
        let d = cx.doc();
        let mut s = cx.s.borrow_mut();
        let mut keys = vec![(0, None)];
        for n in d.shadow_including_inclusive_descendants(d.root()) {
            if let Some(w) = s.wraps.get(n.index()).filter(|w| w.node == Some(n)) {
                keys.push((w.data, Some(n)));
            }
        }
        for (k, n) in keys {
            let list = s.listeners.remove(&k).unwrap_or_default();
            if list.iter().any(|l| l.handler) {
                handlers.push(n);
            }
            for l in list {
                l.removed.set(true);
            }
        }
    }
    // Las propiedades `on...` dejan de leerse.
    for n in handlers {
        let v = match n {
            Some(n) => cx.wrap(rt, n)?,
            None => rt.global_object(),
        };
        cx.slot_set(rt, v, slot::HANDLERS, Value::UNDEFINED)?;
    }
    Ok(())
}

/// Quita un oyente por id (de una senal abortada).
pub(crate) fn remove_listener_id(cx: &Cx, key: u64, id: u64) {
    let mut s = cx.s.borrow_mut();
    if let Some(list) = s.listeners.get_mut(&key)
        && let Some(i) = list.iter().position(|l| l.id == id)
    {
        list[i].removed.set(true);
        list.remove(i);
    }
}

fn parse_options(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<AddOptions> {
    if !v.is_object() {
        return Ok(AddOptions { capture: rt.to_boolean(v), once: false, passive: None, signal: Value::UNDEFINED });
    }
    let capture = dict_bool(cx, rt, v, "capture", false)?;
    let once = dict_bool(cx, rt, v, "once", false)?;
    let p = dict_get(cx, rt, v, "passive")?;
    let passive = if p.is_undefined() { None } else { Some(rt.to_boolean(p)) };
    let signal = dict_get(cx, rt, v, "signal")?;
    if !signal.is_undefined() && !crate::eventloop::is_signal(cx, rt, signal) {
        return Err(cx.type_error(rt, "Failed to read the 'signal' property from 'AddEventListenerOptions': Failed to convert value to 'AbortSignal'."));
    }
    Ok(AddOptions { capture, once, passive, signal })
}

fn add_event_listener(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (target, key) = this_target(cx, rt, call)?;
    need(cx, rt, call, 2, "addEventListener")?;
    let ty = arg_str(cx, rt, call, 0)?;
    let cb = call.arg(1);
    if !cb.is_nullish() && !cb.is_object() {
        return Err(cx.type_error(rt, "Failed to execute 'addEventListener' on 'EventTarget': The callback provided as parameter 2 is not an object."));
    }
    let o = parse_options(cx, rt, call.arg(2))?;
    add_listener(cx, rt, target, key, &ty, cb, o)?;
    UNDEF
}
fn remove_event_listener(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (target, key) = this_target(cx, rt, call)?;
    need(cx, rt, call, 2, "removeEventListener")?;
    let ty = arg_str(cx, rt, call, 0)?;
    let cb = call.arg(1);
    let capture = if call.arg(2).is_object() { dict_bool(cx, rt, call.arg(2), "capture", false)? } else { rt.to_boolean(call.arg(2)) };
    if cb.is_nullish() {
        return UNDEF;
    }
    let cands: Vec<u64> =
        cx.s.borrow()
            .listeners
            .get(&key)
            .map(|v| v.iter().filter(|l| *l.ty == *ty && l.capture == capture && !l.handler).map(|l| l.id).collect())
            .unwrap_or_default();
    if cands.is_empty() {
        return UNDEF;
    }
    let store = cx.slot_obj(rt, target, slot::LISTENERS)?;
    for id in cands {
        let f = listener_fn(cx, rt, store, id)?;
        if rt.strict_equals(f, cb) {
            remove_listener_id(cx, key, id);
            rt.delete_property(store, &id.to_string()).map_err(|e| cx.jerr(e))?;
            break;
        }
    }
    UNDEF
}
fn dispatch_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (target, _) = this_target(cx, rt, call)?;
    let Some(d) = event_data(cx, rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'."));
    };
    let (dispatching, init) = with_event(cx, d, |e| (e.dispatching, e.initialized)).unwrap_or((true, false));
    if dispatching || !init {
        return Err(dom_err(cx, rt, "InvalidStateError", "The event is already being dispatched or was not initialized."));
    }
    with_event(cx, d, |e| e.trusted = false);
    let t = target_of(cx, rt, target)?;
    let r = dispatch(cx, rt, t, target, call.arg(0), d)?;
    boolean(r)
}

/// Si `v` no es la ventana ni un nodo. Los scripts internos solo piden eventos de confianza para
/// sus objetos, pero con el `super()` cambiado la pagina elige cual es el objeto.
#[doc(hidden)] // interno de rsm-webapi
pub fn own_object(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    !rt.strict_equals(v, rt.global_object()) && cx.node_of(rt, v).is_none()
}

/// `Tgt` de un objeto JS.
#[doc(hidden)] // interno de rsm-webapi
pub fn target_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Tgt> {
    if rt.strict_equals(v, rt.global_object()) {
        return Ok(Tgt::Window);
    }
    if let Some(n) = cx.node_of(rt, v) {
        return Ok(Tgt::Node(n));
    }
    match listener_key(cx, rt, v) {
        Some(k) => Ok(Tgt::Obj(k)),
        None => Ok(Tgt::Obj(plain_target_key(cx, rt, v)?)),
    }
}

/// Ruta del evento: objetivo, antepasados y (si procede) la ventana.
/// La ruta de un despacho sobre `target` y, si hay arboles de sombra, lo que ve cada punto
/// (entonces puede salir vacia: ver `shadow::event_path`).
/// Deja en `path` (vacia) el objetivo y sus antepasados; queda vacia si nadie puede enterarse.
fn event_path(
    cx: &Cx,
    rt: &mut Runtime,
    (target, target_val): (Tgt, Value),
    ev: Value,
    ty: &str,
    composed: bool,
    path: &mut Vec<(Tgt, Value)>,
) -> Res<Option<Vec<Seen>>> {
    let Tgt::Node(n) = target else {
        path.push((target, target_val));
        return Ok(None);
    };
    let shadow = cx.doc().has_shadow_trees();
    let related = if shadow {
        let v = cx.slot_get(rt, ev, "relatedTarget")?;
        cx.node_of(rt, v)
    } else {
        None
    };
    // De una vez: crecer a tirones es lo que mas cuesta en una ruta corta.
    path.reserve(8);
    path.push((target, target_val));
    let mut seen: Option<Vec<Seen>> = None;
    if shadow {
        let found = crate::shadow::event_path(&cx.doc(), n, composed, related);
        if found.is_empty() {
            path.clear();
            return Ok(Some(Vec::new()));
        }
        seen = Some(found.iter().map(|p| p.1).collect());
        path.extend(found.iter().skip(1).map(|p| (Tgt::Node(p.0), Value::UNDEFINED)));
    } else {
        path.extend(cx.doc().ancestors(n).map(|a| (Tgt::Node(a), Value::UNDEFINED)));
    }
    let top = match path.last() {
        Some(&(Tgt::Node(a), _)) if path.len() > 1 => a,
        _ => n,
    };
    let reaches_main = top == cx.doc().root() || n == cx.doc().root();
    // La forma de la ruta queda fijada antes de crear ningun envoltorio.
    for (t, v) in path.iter_mut().skip(1) {
        if let Tgt::Node(a) = *t {
            *v = node_value_if_needed(cx, rt, a, ty)?;
        }
    }
    if reaches_main && ty != "load" {
        path.push((Tgt::Window, rt.global_object()));
        if let Some(seen) = &mut seen {
            let last = seen[seen.len() - 1];
            seen.push(Seen::window(&cx.doc(), last, related));
        }
    }
    Ok(seen)
}

/// Si no hay nada que llamar al despachar `ty` sobre `target` fuera de arboles de sombra: ni
/// oyentes del tipo (o de su nombre antiguo) ni atributos `on*`. Ante la duda, falso.
fn nobody_listens(cx: &Cx, target: Tgt, ty: &str) -> bool {
    let old = legacy_type(ty);
    let s = cx.s.borrow();
    let hears = |key: u64| s.listeners.get(&key).is_some_and(|v| v.iter().any(|l| *l.ty == *ty || old == Some(&*l.ty)));
    let has_attr = |e: &rsm_dom::Element| {
        e.attributes
            .iter()
            .any(|a| a.name.as_str().strip_prefix("on").is_some_and(|x| x.eq_ignore_ascii_case(ty) || old.is_some_and(|o| x.eq_ignore_ascii_case(o))))
    };
    // Los de la ventana pueden estar en los atributos del `<body>`.
    let window = |d: &rsm_dom::Document| !hears(0) && !crate::document::body_of(d, d.root()).and_then(|b| d.element(b)).is_some_and(has_attr);
    match target {
        Tgt::Obj(k) => !hears(k),
        Tgt::Window => window(&cx.doc()),
        Tgt::Node(n) => {
            let d = cx.doc();
            let mut top = n;
            for at in std::iter::once(n).chain(d.ancestors(n)) {
                top = at;
                let key = s.wraps.get(at.index()).filter(|w| w.node == Some(at)).map(|w| w.data);
                if key.is_some_and(hears) || d.element(at).is_some_and(has_attr) {
                    return false;
                }
            }
            top != d.root() || ty == "load" || window(&d)
        }
    }
}

/// Envoltorio si el nodo puede tener oyentes (o un atributo `on*` para el tipo).
fn node_value_if_needed(cx: &Cx, rt: &mut Runtime, n: NodeId, ty: &str) -> Res<Value> {
    if let Some(w) = cx.existing_wrapper(rt, n) {
        return Ok(w);
    }
    let has_attr = {
        let d = cx.doc();
        d.element(n).is_some_and(|e| {
            e.attributes.iter().any(|a| a.namespace.is_none() && a.name.as_str().strip_prefix("on").is_some_and(|x| x.eq_ignore_ascii_case(ty)))
        })
    };
    if has_attr { cx.wrap(rt, n) } else { Ok(Value::UNDEFINED) }
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Excepciones informadas en este hilo (para saber si un oyente lanzo).
    static REPORTED: Cell<u64> = const { Cell::new(0) };
}

/// Cuantas excepciones se han informado hasta ahora en este hilo.
#[doc(hidden)] // interno de rsm-webapi
pub fn reported() -> u64 {
    REPORTED.with(|x| x.get())
}

/// Algun objeto de `path` escucha eventos `ty` (si nadie escucha, despachar no se ve).
#[doc(hidden)] // interno de rsm-webapi
pub fn anyone_listens(cx: &Cx, rt: &mut Runtime, path: &[Value], ty: &str) -> bool {
    for v in path {
        let Some(k) = listener_key(cx, rt, *v) else { return true };
        if cx.s.borrow().listeners.get(&k).is_some_and(|l| l.iter().any(|x| *x.ty == *ty || legacy_type(ty) == Some(&*x.ty))) {
            return true;
        }
    }
    false
}

/// Despacha un evento por una ruta dada (objetivo y sus padres, como la de IndexedDB:
/// peticion, transaccion y base de datos). Devuelve falso si se cancelo.
#[doc(hidden)] // interno de rsm-webapi
pub fn dispatch_along(cx: &Cx, rt: &mut Runtime, path: &[Value], ev: Value, d: u64) -> Res<bool> {
    let depth = DEPTH.with(|x| x.get());
    if depth >= crate::limits::MAX_DISPATCH_DEPTH || path.is_empty() {
        return Err(cx.range_error(rt, "Maximum event dispatch depth exceeded"));
    }
    DEPTH.with(|x| x.set(depth + 1));
    let r = (|| -> Res<bool> {
        let ty = with_event(cx, d, |e| e.ty.clone()).unwrap_or_else(|| "".into());
        set_event_target(cx, rt, ev, path[0]);
        let mut tg = Vec::with_capacity(path.len());
        for v in path {
            tg.push((target_of(cx, rt, *v)?, *v));
        }
        let pv = array(rt, path)?;
        // En despacho solo con el camino creado: un fallo antes no deja el evento a medias.
        with_event(cx, d, |e| e.dispatching = true);
        cx.slot_set(rt, ev, "path", pv)?;
        let bubbles = with_event(cx, d, |e| e.bubbles).unwrap_or(false);
        let stopped = || with_event(cx, d, |e| e.stop).unwrap_or(true);
        for i in (1..tg.len()).rev() {
            if stopped() {
                break;
            }
            invoke_listeners(cx, rt, tg[i].0, tg[i].1, ev, d, &ty, (true, CAPTURING, false))?;
        }
        if !stopped() {
            invoke_listeners(cx, rt, tg[0].0, tg[0].1, ev, d, &ty, (true, AT_TARGET, false))?;
        }
        for (i, &(t, v)) in tg.iter().enumerate() {
            if stopped() || (i > 0 && !bubbles) {
                break;
            }
            invoke_listeners(cx, rt, t, v, ev, d, &ty, (false, if i == 0 { AT_TARGET } else { BUBBLING }, false))?;
        }
        set_current_target(cx, rt, ev, Value::NULL);
        let canceled = with_event(cx, d, |e| {
            e.dispatching = false;
            e.phase = NONE;
            e.stop = false;
            e.stop_immediate = false;
            e.canceled
        })
        .unwrap_or(false);
        Ok(!canceled)
    })();
    DEPTH.with(|x| x.set(depth));
    if r.is_err() {
        with_event(cx, d, |e| {
            e.dispatching = false;
            e.phase = NONE;
        });
    }
    r
}

/// Despacha un evento. Devuelve falso si se cancelo la accion por defecto.
#[doc(hidden)] // interno de rsm-webapi
pub fn dispatch(cx: &Cx, rt: &mut Runtime, target: Tgt, target_val: Value, ev: Value, d: u64) -> Res<bool> {
    let depth = DEPTH.with(|x| x.get());
    if depth >= crate::limits::MAX_DISPATCH_DEPTH {
        // Recursion de eventos sin fin: se corta como lo haria la pila.
        return Err(cx.range_error(rt, "Maximum event dispatch depth exceeded"));
    }
    DEPTH.with(|x| x.set(depth + 1));
    let r = dispatch_inner(cx, rt, target, target_val, ev, d);
    DEPTH.with(|x| x.set(depth));
    if r.is_err() {
        with_event(cx, d, |e| {
            e.path = None;
            e.dispatching = false;
            e.phase = NONE;
        });
    }
    r
}

/// Una ruta apuntada como en curso hasta que se suelte.
struct Held<'a>(&'a Cx);

impl<'a> Held<'a> {
    fn new(cx: &'a Cx, route: Route) -> Self {
        cx.s.borrow_mut().routes.push(route);
        Held(cx)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.s.borrow_mut().routes.pop();
    }
}

fn dispatch_inner(cx: &Cx, rt: &mut Runtime, target: Tgt, target_val: Value, ev: Value, d: u64) -> Res<bool> {
    let ty = with_event(cx, d, |e| e.ty.clone()).unwrap_or_else(|| "".into());
    // El `load` de la ventana lleva el documento como objetivo.
    let keep = target == Tgt::Window && &*ty == "load" && target_of_event(cx, rt, ev).is_object();
    let shadow = matches!(target, Tgt::Node(_)) && cx.doc().has_shadow_trees();
    if shadow && with_event(cx, d, |e| e.trusted).unwrap_or(false) && crate::shadow::composed_type(&ty) {
        with_event(cx, d, |e| e.composed = true);
    }
    if !shadow && nobody_listens(cx, target, &ty) {
        // Sin nada que llamar en la ruta no se arma: solo quedan `target` y las banderas.
        if !keep {
            set_event_target(cx, rt, ev, target_val);
        }
        let canceled = with_event(cx, d, |e| {
            e.stop = false;
            e.stop_immediate = false;
            e.canceled
        });
        return Ok(!canceled.unwrap_or(false));
    }
    let composed = with_event(cx, d, |e| e.composed).unwrap_or(false);
    // La primera referencia es unica: la ruta sale vacia del almacen o es nueva.
    let mut path: Route = cx.s.borrow_mut().spare_routes.pop().unwrap_or_default();
    let seen = event_path(cx, rt, (target, target_val), ev, &ty, composed, Rc::make_mut(&mut path))?;
    if path.is_empty() {
        // `relatedTarget` y el objetivo son el mismo visto desde fuera: nadie se entera.
        return Ok(!with_event(cx, d, |e| e.canceled).unwrap_or(false));
    }
    if !keep {
        set_event_target(cx, rt, ev, target_val);
    }
    let seen = seen.map(Rc::new);
    // Mientras dure el despacho sus nodos no se liberan, tengan envoltorio o no.
    let held = matches!(target, Tgt::Node(_)).then(|| Held::new(cx, path.clone()));
    // Lo mismo los `relatedTarget` redirigidos, que no tienen por que estar en la ruta.
    let _related = seen.as_ref().map(|s| {
        let related: Vec<(Tgt, Value)> = s.iter().filter_map(|x| x.related).map(|n| (Tgt::Node(n), Value::UNDEFINED)).collect();
        Held::new(cx, Rc::new(related))
    });
    let route = Path { route: path.clone(), seen: seen.clone(), at: 0 };
    with_event(cx, d, |e| {
        e.dispatching = true;
        e.path = Some(route);
    });
    let bubbles = with_event(cx, d, |e| e.bubbles).unwrap_or(false);
    // Un antepasado sin envoltorio al empezar puede tenerlo ya (un oyente puede anadirle otro).
    // Solo se busca si desde entonces se ha creado algun envoltorio.
    let serial = cx.s.borrow().wrap_serial;
    let current = |rt: &Runtime, (t, v): (Tgt, Value)| match t {
        Tgt::Node(n) if v.is_undefined() && cx.s.borrow().wrap_serial != serial => (t, cx.existing_wrapper(rt, n).unwrap_or(v)),
        _ => (t, v),
    };
    // El objetivo y, sin arboles de sombra, solo el, se ve en la fase `AT_TARGET`.
    let at_target = |i: usize| seen.as_ref().map_or(i == 0, |s| s[i].at_target);
    let stopped = || with_event(cx, d, |e| e.stop).unwrap_or(true);
    // Primero la captura, de la ventana al objetivo; despues el resto, del objetivo a la ventana.
    let steps = (0..path.len()).rev().map(|i| (i, true)).chain((0..path.len()).map(|i| (i, false)));
    // Los envoltorios de la ruta no tienen por que alcanzarse desde otro sitio mientras dure el
    // despacho (un oyente puede sacar nodos del documento, y con sombras `target` cambia).
    let held_values = if path.len() > 1 { path.len() } else { 0 };
    rt.with_pinned(path.iter().take(held_values).map(|p| p.1), |rt| -> Res<()> {
        for (i, capture) in steps {
            let phase = match (at_target(i), capture) {
                (true, _) => AT_TARGET,
                (false, true) => CAPTURING,
                (false, false) if bubbles => BUBBLING,
                (false, false) => continue,
            };
            if stopped() {
                break;
            }
            let (t, v) = current(rt, path[i]);
            if v.is_undefined() {
                continue;
            }
            if let Some(s) = &seen {
                show(cx, rt, ev, s[i])?;
                with_event(cx, d, |e| {
                    if let Some(p) = &mut e.path {
                        p.at = i;
                    }
                });
            }
            let in_shadow = seen.as_ref().is_some_and(|s| s[i].in_shadow);
            invoke_listeners(cx, rt, t, v, ev, d, &ty, (capture, phase, in_shadow))?;
        }
        Ok(())
    })?;
    // Sin ningun oyente llamado, `currentTarget` no se ha tocado.
    if with_event(cx, d, |e| e.phase != NONE).unwrap_or(true) {
        set_current_target(cx, rt, ev, Value::NULL);
    }
    // Al acabar quedan los del ultimo punto en el que el objetivo cambia, salvo que esten dentro
    // de una sombra ("clear targets").
    if let Some(&last) = seen.as_ref().and_then(|s| s.iter().rev().find(|x| x.at_target)) {
        let inside = last.inside_shadow(&cx.doc());
        if inside {
            set_event_target(cx, rt, ev, Value::NULL);
            if last.related.is_some() {
                cx.slot_set(rt, ev, "relatedTarget", Value::NULL)?;
            }
        } else {
            show(cx, rt, ev, last)?;
        }
    }
    let canceled = with_event(cx, d, |e| {
        e.dispatching = false;
        e.path = None;
        e.phase = NONE;
        e.stop = false;
        e.stop_immediate = false;
        e.canceled
    })
    .unwrap_or(false);
    drop(held);
    recycle(cx, path);
    Ok(!canceled)
}

/// Deja en el evento el objetivo y el `relatedTarget` que se ven desde un punto.
fn show(cx: &Cx, rt: &mut Runtime, ev: Value, seen: Seen) -> Res<()> {
    let target = cx.wrap(rt, seen.target)?;
    set_event_target(cx, rt, ev, target);
    if let Some(r) = seen.related {
        let related = cx.wrap(rt, r)?;
        cx.slot_set(rt, ev, "relatedTarget", related)?;
    }
    Ok(())
}

/// `window.event` mientras dura un oyente; al soltarlo vuelve el de antes.
struct Current<'a>(&'a Cell<Value>, Value);

impl Drop for Current<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

/// Llama a los oyentes de `t`: los de captura o los demas (`capture`), con `phase` en
/// `eventPhase`. En un punto dentro de una sombra (`in_shadow`) `window.event` no cambia.
fn invoke_listeners(cx: &Cx, rt: &mut Runtime, t: Tgt, tv: Value, ev: Value, d: u64, ty: &str, (capture, phase, in_shadow): (bool, u8, bool)) -> Res<()> {
    if tv.is_undefined() {
        return Ok(());
    }
    let key = match t {
        Tgt::Window => 0,
        Tgt::Obj(k) => k,
        Tgt::Node(_) => match rt.host_data(tv) {
            Some((_, k)) => k,
            None => return Ok(()),
        },
    };
    // Manejador de atributo aun no registrado (nodos del parser).
    ensure_attribute_handler(cx, rt, t, tv, key, ty)?;
    // `None` si nadie escucha ese tipo; si no, los de esta vuelta (captura o no), fijados antes de
    // llamar a ninguno. El primero va aparte: con un solo oyente, lo habitual, no se reserva nada.
    let listening = |ty: &str| -> Option<(Option<Listener>, Vec<Listener>)> {
        let s = cx.s.borrow();
        let mut of_type = s.listeners.get(&key)?.iter().filter(|l| *l.ty == *ty).peekable();
        of_type.peek()?;
        let mut now = of_type.filter(|l| l.capture == capture).cloned();
        Some((now.next(), now.collect()))
    };
    let mut list = listening(ty);
    // Si aqui nadie escucha un evento del navegador, se ofrece con su tipo antiguo.
    let mut legacy = None;
    if list.is_none()
        && let Some(old) = legacy_type(ty)
        && with_event(cx, d, |e| e.trusted).unwrap_or(false)
    {
        ensure_attribute_handler(cx, rt, t, tv, key, old)?;
        list = listening(old);
        legacy = list.is_some().then_some(old);
    }
    let Some((Some(first), rest)) = list else { return Ok(()) };
    let current = ty;
    let ty = legacy.unwrap_or(ty);
    if let Some(old) = legacy {
        with_event(cx, d, |e| e.ty = old.into());
    }
    with_event(cx, d, |e| e.phase = phase);
    set_current_target(cx, rt, ev, tv);
    for l in std::iter::once(first).chain(rest) {
        if l.removed.get() {
            continue;
        }
        if l.once {
            remove_listener_id(cx, key, l.id);
        }
        let store = cx.slot_get(rt, tv, slot::LISTENERS)?;
        let cb = if l.handler {
            handler_value(cx, rt, t, tv, ty)?
        } else if store.is_object() {
            listener_fn(cx, rt, store, l.id)?
        } else {
            Value::UNDEFINED
        };
        if l.once && store.is_object() {
            rt.delete_property(store, &l.id.to_string()).map_err(|e| cx.jerr(e))?;
        }
        // El codigo de un documento retirado no corre como oyente, como en los navegadores.
        let realm = rt.realm_of(cb);
        if cb.is_nullish() || realm.is_some_and(|r| !rt.realm_is_alive(r)) {
            continue;
        }
        // `window.event` es el de la ventana del oyente, que puede ser otra del mismo runtime.
        let other = if realm == cx.realm.get() { None } else { crate::blank::owner_of(cx, rt, cb) };
        let window = other.as_ref().map_or(cx, |o| &*o.0);
        let _current = (!in_shadow).then(|| Current(&window.current_event, window.current_event.replace(ev)));
        with_event(cx, d, |e| e.in_passive = l.passive);
        if l.handler {
            call_handler(cx, rt, t, tv, cb, ev, d, ty)?;
        } else if rt.type_of(cb) == ValueType::Function {
            cx.invoke(rt, cb, tv, &[ev])?;
        } else {
            match rt.get_property(cb, "handleEvent") {
                Ok(f) if rt.type_of(f) == ValueType::Function => {
                    cx.invoke(rt, f, cb, &[ev])?;
                }
                Ok(_) => {
                    let e = cx.type_error(rt, "handleEvent is not a function");
                    report_exception(cx, rt, e)?;
                }
                Err(e) => {
                    let v = cx.jerr(e);
                    if cx.is_term(v) {
                        return Err(v);
                    }
                    report_exception(cx, rt, v)?;
                }
            }
        }
        with_event(cx, d, |e| e.in_passive = false);
        if with_event(cx, d, |e| e.stop_immediate).unwrap_or(true) {
            break;
        }
    }
    if legacy.is_some() {
        with_event(cx, d, |e| e.ty = current.into());
    }
    Ok(())
}

// ---- manejadores on* ----

/// Manejadores globales (de `GlobalEventHandlers`) que exponen elementos, documento y ventana.
pub(crate) const GLOBAL_HANDLERS: &[&str] = &[
    "abort",
    "auxclick",
    "beforeinput",
    "beforematch",
    "beforetoggle",
    "blur",
    "cancel",
    "canplay",
    "canplaythrough",
    "change",
    "click",
    "close",
    "contextlost",
    "contextmenu",
    "contextrestored",
    "copy",
    "cuechange",
    "cut",
    "dblclick",
    "drag",
    "dragend",
    "dragenter",
    "dragleave",
    "dragover",
    "dragstart",
    "drop",
    "durationchange",
    "emptied",
    "ended",
    "error",
    "focus",
    "formdata",
    "input",
    "invalid",
    "keydown",
    "keypress",
    "keyup",
    "load",
    "loadeddata",
    "loadedmetadata",
    "loadstart",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mousemove",
    "mouseout",
    "mouseover",
    "mouseup",
    "paste",
    "pause",
    "play",
    "playing",
    "progress",
    "ratechange",
    "reset",
    "resize",
    "scroll",
    "scrollend",
    "securitypolicyviolation",
    "seeked",
    "seeking",
    "select",
    "selectionchange",
    "selectstart",
    "slotchange",
    "stalled",
    "submit",
    "suspend",
    "timeupdate",
    "toggle",
    "volumechange",
    "waiting",
    "wheel",
    "mousewheel",
    "pointerdown",
    "pointermove",
    "pointerup",
    "pointercancel",
    "pointerover",
    "pointerout",
    "pointerenter",
    "pointerleave",
    "gotpointercapture",
    "lostpointercapture",
    "animationstart",
    "animationend",
    "animationiteration",
    "animationcancel",
    "transitionrun",
    "transitionstart",
    "transitionend",
    "transitioncancel",
    "mousewheel",
    "webkitAnimationEnd",
    "webkitAnimationIteration",
    "webkitAnimationStart",
    "webkitTransitionEnd",
];

/// Manejadores que Chrome conoce como atributo y no estan en las listas de arriba.
const OTHER_HANDLERS: &[&str] = &[
    "beforecopy",
    "beforecut",
    "beforepaste",
    "beforexrselect",
    "begin",
    "command",
    "contentvisibilityautostatechange",
    "devicemotion",
    "deviceorientation",
    "deviceorientationabsolute",
    "encrypted",
    "end",
    "enterpictureinpicture",
    "focusin",
    "focusout",
    "fullscreenchange",
    "fullscreenerror",
    "leavepictureinpicture",
    "orientationchange",
    "pointerrawupdate",
    "repeat",
    "search",
    "waitingforkey",
    "webkitfullscreenchange",
    "webkitfullscreenerror",
    "zoom",
];
/// Si `on<suffix>` es un atributo de manejador de los que Chrome conoce. Con Trusted Types solo
/// esos son un sumidero, y solo esos se ejecutan.
#[doc(hidden)] // para rsm-webapi
pub fn known_handler(suffix: &str) -> bool {
    [GLOBAL_HANDLERS, WINDOW_HANDLERS, BODY_FORWARDED, OTHER_HANDLERS].iter().any(|l| l.iter().any(|t| t.eq_ignore_ascii_case(suffix)))
        && !suffix.bytes().any(|b| b.is_ascii_uppercase())
}
/// El tipo de evento del manejador `on<suffix>`: los antiguos con prefijo llevan mayusculas.
pub(crate) fn handler_type(suffix: &str) -> &str {
    GLOBAL_HANDLERS.iter().copied().find(|t| t.starts_with("webkit") && t.eq_ignore_ascii_case(suffix)).unwrap_or(suffix)
}

/// El tipo antiguo con el que se ofrece un evento del navegador a quien solo escucha ese.
fn legacy_type(ty: &str) -> Option<&'static str> {
    match ty {
        "animationend" => Some("webkitAnimationEnd"),
        "animationiteration" => Some("webkitAnimationIteration"),
        "animationstart" => Some("webkitAnimationStart"),
        "transitionend" => Some("webkitTransitionEnd"),
        "wheel" => Some("mousewheel"),
        _ => None,
    }
}
/// Manejadores de ventana (`WindowEventHandlers`), reflejados tambien en `<body>`.
pub(crate) const WINDOW_HANDLERS: &[&str] = &[
    "afterprint",
    "beforeprint",
    "beforeunload",
    "gamepadconnected",
    "gamepaddisconnected",
    "hashchange",
    "languagechange",
    "message",
    "messageerror",
    "offline",
    "online",
    "pagehide",
    "pageshow",
    "popstate",
    "rejectionhandled",
    "storage",
    "unhandledrejection",
    "unload",
    "pagereveal",
    "pageswap",
];
/// Manejadores de `<body>` que en realidad son de la ventana.
const BODY_FORWARDED: &[&str] = &["blur", "error", "focus", "load", "resize", "scroll"];

fn handler_store(cx: &Cx, rt: &mut Runtime, tv: Value) -> Res<Value> {
    cx.slot_obj(rt, tv, slot::HANDLERS)
}

/// Destino real del manejador: `<body onload>` se refiere a la ventana.
fn handler_owner(cx: &Cx, rt: &mut Runtime, tv: Value, ty: &str) -> Res<(Value, Tgt)> {
    if let Some(n) = cx.node_of(rt, tv) {
        let is_body = cx.doc().element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"));
        if is_body && (WINDOW_HANDLERS.contains(&ty) || BODY_FORWARDED.contains(&ty)) {
            return Ok((rt.global_object(), Tgt::Window));
        }
        return Ok((tv, Tgt::Node(n)));
    }
    let t = target_of(cx, rt, tv)?;
    Ok((tv, t))
}

fn ensure_handler_listener(cx: &Cx, rt: &mut Runtime, key: u64, ty: &str) -> Res<()> {
    let mut s = cx.s.borrow_mut();
    let list = s.listeners.entry(key).or_default();
    if !list.iter().any(|l| l.handler && *l.ty == *ty) {
        let id = {
            // El id solo distingue; no hay funcion guardada por id.
            u64::MAX - list.len() as u64
        };
        list.push(Listener { id, ty: ty.into(), capture: false, once: false, passive: false, removed: Rc::new(Cell::new(false)), handler: true });
    }
    drop(s);
    watch_devices(cx, rt, key, ty)
}

/// Escuchar en la ventana a un aparato es pedirlo: el navegador no dice nada a quien no.
fn watch_devices(cx: &Cx, rt: &mut Runtime, key: u64, ty: &str) -> Res<()> {
    if key != 0 || crate::blank::is_blank_frame(cx) {
        return Ok(());
    }
    if matches!(ty, "gamepadconnected" | "gamepaddisconnected") {
        cx.with_host(|h, _| {
            if h.device_allowed(rsm_webapi_host::devices::Policy::Gamepad) {
                h.device_send(rsm_webapi_host::devices::DeviceOp::WatchPads {});
            }
        });
    } else if matches!(ty, "devicemotion" | "deviceorientation" | "deviceorientationabsolute") && cx.host().devices() {
        (crate::areas::areas().device_listen)(cx, rt, ty)?;
    }
    Ok(())
}
fn remove_handler_listener(cx: &Cx, key: u64, ty: &str) {
    let mut s = cx.s.borrow_mut();
    if let Some(list) = s.listeners.get_mut(&key)
        && let Some(i) = list.iter().position(|l| l.handler && *l.ty == *ty)
    {
        list[i].removed.set(true);
        list.remove(i);
    }
}
fn key_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    match listener_key(cx, rt, v) {
        Some(k) => Ok(k),
        None => plain_target_key(cx, rt, v),
    }
}

/// Fija el manejador `on<ty>` (propiedad).
pub(crate) fn set_handler(cx: &Cx, rt: &mut Runtime, tv: Value, ty: &str, f: Value) -> Res<()> {
    let (owner, _) = handler_owner(cx, rt, tv, ty)?;
    let key = key_of(cx, rt, owner)?;
    let store = handler_store(cx, rt, owner)?;
    rt.delete_property(store, &format!("src:{ty}")).map_err(|e| cx.jerr(e))?;
    if f.is_object() {
        define(cx, rt, store, ty, f)?;
        ensure_handler_listener(cx, rt, key, ty)?;
        if ty == "change" {
            crate::window_api::hold_mql(cx, rt, owner, key)?;
        }
    } else {
        rt.delete_property(store, ty).map_err(|e| cx.jerr(e))?;
        remove_handler_listener(cx, key, ty);
    }
    Ok(())
}

/// Atributo de contenido `on<ty>` cambiado en un elemento.
pub(crate) fn attribute_handler_changed(cx: &Cx, rt: &mut Runtime, el: NodeId, ty: &str, value: Option<&str>) -> Res<()> {
    let w = cx.wrap(rt, el)?;
    let (owner, _) = handler_owner(cx, rt, w, ty)?;
    let key = key_of(cx, rt, owner)?;
    let store = handler_store(cx, rt, owner)?;
    match value {
        Some(src) => {
            let s = rt.string(src)?;
            rt.delete_property(store, ty).map_err(|e| cx.jerr(e))?;
            define(cx, rt, store, &format!("src:{ty}"), s)?;
            // El elemento que da el codigo (body puede reflejar a la ventana).
            define(cx, rt, store, &format!("el:{ty}"), w)?;
            ensure_handler_listener(cx, rt, key, ty)?;
        }
        None => {
            rt.delete_property(store, ty).map_err(|e| cx.jerr(e))?;
            rt.delete_property(store, &format!("src:{ty}")).map_err(|e| cx.jerr(e))?;
            remove_handler_listener(cx, key, ty);
        }
    }
    Ok(())
}

fn ensure_attribute_handler(cx: &Cx, rt: &mut Runtime, t: Tgt, tv: Value, key: u64, ty: &str) -> Res<()> {
    // Solo los nodos y la ventana tienen atributos `on*`.
    if matches!(t, Tgt::Obj(_)) {
        return Ok(());
    }
    let already = cx.s.borrow().listeners.get(&key).is_some_and(|v| v.iter().any(|l| l.handler && *l.ty == *ty));
    if already {
        return Ok(());
    }
    let src = match t {
        Tgt::Node(n) => {
            let d = cx.doc();
            let is_body = d.element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"));
            if is_body && (WINDOW_HANDLERS.contains(&ty) || BODY_FORWARDED.contains(&ty)) {
                return Ok(());
            }
            d.element(n).and_then(|e| {
                e.attributes
                    .iter()
                    .find(|a| a.namespace.is_none() && a.name.as_str().strip_prefix("on").is_some_and(|s| handler_type(s) == ty))
                    .map(|a| a.value.to_string())
            })
        }
        Tgt::Window => {
            if !(WINDOW_HANDLERS.contains(&ty) || BODY_FORWARDED.contains(&ty)) {
                return Ok(());
            }
            let d = cx.doc();
            // Como `attr("on{ty}")`, sin formar el nombre.
            let on = |e: &rsm_dom::Element| {
                e.attributes.iter().find(|a| a.namespace.is_none() && a.name.as_str().strip_prefix("on") == Some(ty)).map(|a| a.value.to_string())
            };
            crate::document::body_of(&d, d.root()).and_then(|b| d.element(b).and_then(on))
        }
        Tgt::Obj(_) => None,
    };
    let Some(src) = src else { return Ok(()) };
    // Un `on*` que Chrome no conoce no paso por ningun sumidero: con Trusted Types no corre.
    if !known_handler(&ty.to_ascii_lowercase()) && crate::csp::requires_trusted(cx) {
        return Ok(());
    }
    // Solo una vez por objetivo y tipo: si el script lo quito, no se resucita.
    let marker = format!("seen:{ty}");
    let store = handler_store(cx, rt, tv)?;
    if !get(cx, rt, store, &marker)?.is_undefined() {
        return Ok(());
    }
    let s = rt.string(&src)?;
    define(cx, rt, store, &marker, Value::TRUE)?;
    define(cx, rt, store, &format!("src:{ty}"), s)?;
    let el = match t {
        Tgt::Window => {
            let b = {
                let d = cx.doc();
                crate::document::body_of(&d, d.root())
            };
            cx.wrap_opt(rt, b)?
        }
        _ => tv,
    };
    define(cx, rt, store, &format!("el:{ty}"), el)?;
    ensure_handler_listener(cx, rt, key, ty)?;
    Ok(())
}

/// Valor actual del manejador (compilando el atributo si hace falta).
fn handler_value(cx: &Cx, rt: &mut Runtime, t: Tgt, tv: Value, ty: &str) -> Res<Value> {
    let _ = t;
    let store = handler_store(cx, rt, tv)?;
    let src = get(cx, rt, store, &format!("src:{ty}"))?;
    if src.is_string() {
        let el = get(cx, rt, store, &format!("el:{ty}"))?;
        rt.delete_property(store, &format!("src:{ty}")).map_err(|e| cx.jerr(e))?;
        let code = to_str(cx, rt, src)?;
        let f = compile_handler(cx, rt, tv, el, ty, &code)?;
        if f.is_object() {
            define(cx, rt, store, ty, f)?;
        } else {
            rt.delete_property(store, ty).map_err(|e| cx.jerr(e))?;
        }
        return Ok(f);
    }
    let v = get(cx, rt, store, ty)?;
    Ok(if v.is_undefined() { Value::NULL } else { v })
}

/// Compila el codigo de un atributo `on*` con el ambito del estandar.
fn compile_handler(cx: &Cx, rt: &mut Runtime, tv: Value, el: Value, ty: &str, code: &str) -> Res<Value> {
    let el_node = cx.node_of(rt, el);
    if !crate::scripts::inline_handler_allowed(cx, rt, el_node, code)? {
        return Ok(Value::NULL);
    }
    let is_window = rt.strict_equals(tv, rt.global_object());
    // En un elemento de SVG el parametro se llama `evt`, como en Chrome; `event` es `window.event`.
    let svg = el_node.is_some_and(|n| cx.doc().element(n).is_some_and(|e| e.namespace == rsm_dom::Namespace::Svg));
    let args = if is_window && ty == "error" {
        "event, source, lineno, colno, error"
    } else if svg {
        "evt"
    } else {
        "event"
    };
    let (doc, form) = match el_node {
        Some(n) => {
            let doc = crate::document::doc_of(cx, &cx.doc(), n);
            let form = crate::forms::form_owner(cx, &cx.doc(), n);
            (cx.wrap(rt, doc)?, cx.wrap_opt(rt, form)?)
        }
        None => (Value::NULL, Value::NULL),
    };
    let f = cx.misc(rt, "compileHandler");
    let a = rt.string(args)?;
    let c = rt.string(code)?;
    let el_scope = if el.is_object() { el } else { Value::NULL };
    match rt.call_raw(f, Value::UNDEFINED, &[a, c, doc, form, el_scope]) {
        Ok(v) => Ok(v),
        Err(e) if cx.is_term(e) => Err(e),
        Err(e) => {
            report_exception(cx, rt, e)?;
            Ok(Value::NULL)
        }
    }
}

fn call_handler(cx: &Cx, rt: &mut Runtime, t: Tgt, tv: Value, f: Value, ev: Value, d: u64, ty: &str) -> Res<()> {
    if rt.type_of(f) != ValueType::Function {
        return Ok(());
    }
    let is_error = t == Tgt::Window && ty == "error" && cx.c().get("ErrorEvent") == rt.host_data(ev).map(|x| x.0).unwrap_or(cx.c().get("Event"));
    let r = if is_error {
        let msg = ev_field_str(cx, d, "message");
        let file = ev_field_str(cx, d, "filename");
        let line = with_event(cx, d, |e| e.num("lineno")).unwrap_or(0.0);
        let col = with_event(cx, d, |e| e.num("colno")).unwrap_or(0.0);
        let err = cx.slot_get(rt, ev, "error")?;
        let m = rt.string(&msg)?;
        let fv = rt.string(&file)?;
        cx.invoke(rt, f, tv, &[m, fv, Value::number(line), Value::number(col), err])?
    } else {
        cx.invoke(rt, f, tv, &[ev])?
    };
    let Some(r) = r else { return Ok(()) };
    if is_error {
        if r == Value::TRUE {
            with_event(cx, d, |e| {
                if e.cancelable {
                    e.canceled = true
                }
            });
        }
    } else if ty == "beforeunload" {
        if !r.is_nullish() {
            with_event(cx, d, |e| {
                if e.cancelable {
                    e.canceled = true
                }
            });
            let s = to_str(cx, rt, r)?;
            with_event(cx, d, |e| e.set_str("returnValue", Some(s.into())));
        }
    } else if r == Value::FALSE {
        with_event(cx, d, |e| {
            if e.cancelable && !e.in_passive {
                e.canceled = true
            }
        });
    }
    Ok(())
}

fn ev_field_str(cx: &Cx, d: u64, k: &str) -> String {
    with_event(cx, d, |e| e.str(k)).flatten().map(|s| s.to_string()).unwrap_or_default()
}

/// `v` es el prototipo de su constructor: hereda de `EventTarget`, pero no es un destino.
fn is_prototype(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    if !v.is_object() {
        return Ok(false);
    }
    let c = rt.get_property(v, "constructor").map_err(|e| cx.jerr(e))?;
    if !c.is_object() {
        return Ok(false);
    }
    let p = rt.get_property(c, "prototype").map_err(|e| cx.jerr(e))?;
    Ok(rt.strict_equals(p, v))
}

/// `TypeError` si sobre `v` no se puede usar un atributo `on<tipo>`: no es un destino de eventos,
/// o es el prototipo de uno.
fn require_target(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<()> {
    if listener_key(cx, rt, v).is_none() && (!is_event_target(cx, rt, v) || is_prototype(cx, rt, v)?) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(())
}

/// Anade las propiedades `on<tipo>` a una clase.
#[doc(hidden)] // interno de rsm-webapi
pub fn handler_props(mut c: Cls, types: &'static [&'static str]) -> Cls {
    for &ty in types {
        // Con `_` al final, un tipo sin propiedad (`DOMContentLoaded`).
        if ty.ends_with('_') {
            continue;
        }
        let name: &'static str = Box::leak(format!("on{}", ty.to_ascii_lowercase()).into_boxed_str());
        c = c.accessor(
            name,
            move |cx, rt, call| {
                let this = if call.this.is_nullish() { rt.global_object() } else { call.this };
                let (owner, t) = handler_owner(cx, rt, this, ty)?;
                require_target(cx, rt, owner)?;
                let key = key_of(cx, rt, owner)?;
                ensure_attribute_handler(cx, rt, t, owner, key, ty)?;
                handler_value(cx, rt, t, owner, ty)
            },
            move |cx, rt, call| {
                let this = if call.this.is_nullish() { rt.global_object() } else { call.this };
                let (owner, _) = handler_owner(cx, rt, this, ty)?;
                require_target(cx, rt, owner)?;
                let v = call.arg(0);
                let f = if v.is_object() { v } else { Value::NULL };
                set_handler(cx, rt, this, ty, f)?;
                UNDEF
            },
        );
    }
    c
}

// ---- informe de errores ----

/// Informa de una excepcion no capturada: evento `error` en la ventana y, si
/// nadie lo cancela, la consola.
#[doc(hidden)] // interno de rsm-webapi
pub fn report_exception(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<()> {
    if cx.is_term(v) {
        return Err(v);
    }
    REPORTED.with(|x| x.set(x.get() + 1));
    crate::worker::note_uncaught(cx);
    let (mut message, source, line, col, stack) = describe_full(cx, rt, v);
    if !message.starts_with("Uncaught") {
        message = format!("Uncaught {message}");
    }
    let depth = cx.reporting.get();
    let mut handled = false;
    if depth == 0 {
        cx.reporting.set(1);
        let r = (|| -> Res<bool> {
            let (ev, d) = new_trusted_event(cx, rt, "ErrorEvent", "error", false, true)?;
            with_event(cx, d, |e| {
                e.set_str("message", Some(message.as_str().into()));
                e.set_str("filename", Some(source.as_str().into()));
                e.set_num("lineno", line as f64);
                e.set_num("colno", col as f64);
            });
            cx.slot_set(rt, ev, "error", v)?;
            let g = rt.global_object();
            dispatch(cx, rt, Tgt::Window, g, ev, d).map(|ok| !ok)
        })();
        cx.reporting.set(0);
        match r {
            Ok(h) => handled = h,
            Err(e) if cx.is_term(e) => return Err(e),
            Err(_) => {}
        }
    }
    if !handled && !crate::worker::forward_error(cx, &message, &source, line, col) {
        cx.host().console(crate::host::ConsoleLevel::Error, &console_text(&message, &stack), &source, line);
    }
    Ok(())
}

/// Mensaje, fuente, linea y columna de un valor lanzado.
#[doc(hidden)] // interno de rsm-webapi
pub fn describe(cx: &Cx, rt: &mut Runtime, v: Value) -> (String, String, u32, u32) {
    let (m, s, l, c, _) = describe_full(cx, rt, v);
    (m, s, l, c)
}
/// Como [`describe`], con la traza (`    at ...`) si el valor la tiene.
pub(crate) fn describe_full(cx: &Cx, rt: &mut Runtime, v: Value) -> (String, String, u32, u32, String) {
    if cx.obj_data(rt, v).is_some() {
        // Objetos del anfitrion (DOMException): nombre y mensaje por sus getters.
        let n = rt.get_property(v, "name").ok().and_then(|x| rt.value_to_string(x).ok()).unwrap_or_default();
        let m = rt.get_property(v, "message").ok().and_then(|x| rt.value_to_string(x).ok()).unwrap_or_default();
        return (if m.is_empty() { n } else { format!("{n}: {m}") }, String::new(), 0, 0, String::new());
    }
    let e = rt.to_js_error(v);
    let msg = if e.name.is_empty() { e.message.clone() } else { format!("{}: {}", e.name, e.message) };
    (msg, e.source, e.line, e.column, e.stack)
}
/// Texto de consola de un error: el mensaje y, debajo, su traza, como en los demas navegadores.
fn console_text(message: &str, stack: &str) -> String {
    if stack.is_empty() { message.to_string() } else { format!("{message}\n{stack}") }
}

// ---- createEvent ----

pub(crate) fn create_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "createEvent")?;
    let name = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
    let class = match name.as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => "Event",
        "customevent" => "CustomEvent",
        "uievent" | "uievents" => "UIEvent",
        "mouseevent" | "mouseevents" => "MouseEvent",
        "keyboardevent" => "KeyboardEvent",
        "focusevent" => "FocusEvent",
        "messageevent" => "MessageEvent",
        "hashchangeevent" => "HashChangeEvent",
        "storageevent" => "StorageEvent",
        "compositionevent" => "CompositionEvent",
        "textevent" => "TextEvent",
        "dragevent" => "DragEvent",
        "beforeunloadevent" => "BeforeUnloadEvent",
        other => {
            if matches!(other, "devicemotionevent" | "deviceorientationevent")
                && let Some(ev) = (crate::areas::areas().device_event)(cx, rt, other)?
            {
                return Ok(ev);
            }
            return Err(dom_err(cx, rt, "NotSupportedError", &format!("The provided event type ('{name}') is invalid.")));
        }
    };
    let c = cx.c().get(class);
    let mut data = EventData { ty: "".into(), time: crate::window_api::coarse_now(cx), ..Default::default() };
    for (n, f) in members_of(class) {
        match f {
            F::N | F::B => data.nums.push((n, 0.0)),
            F::S => data.strs.push((n, Some("".into()))),
            F::Sn => data.strs.push((n, None)),
            _ => {}
        }
    }
    cx.new_event_obj(rt, c, ObjData::Event(Box::new(data)))
}

fn init_custom_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    init_event(cx, rt, call)?;
    let d = this_event(cx, rt, call)?;
    if !with_event(cx, d, |e| e.dispatching).unwrap_or(true) {
        cx.slot_set(rt, call.this, "detail", call.arg(3))?;
    }
    UNDEF
}
fn init_ui_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    init_event(cx, rt, call)?;
    let d = this_event(cx, rt, call)?;
    let detail = to_i32(cx, rt, call.arg(4))?;
    cx.slot_set(rt, call.this, "view", if call.arg(3).is_undefined() { Value::NULL } else { call.arg(3) })?;
    with_event(cx, d, |e| e.set_num("detail", detail as f64));
    UNDEF
}
fn init_mouse_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    init_ui_event(cx, rt, call)?;
    let d = this_event(cx, rt, call)?;
    let names = ["screenX", "screenY", "clientX", "clientY"];
    for (i, n) in names.iter().enumerate() {
        let v = to_i32(cx, rt, call.arg(5 + i))?;
        with_event(cx, d, |e| e.set_num(n, v as f64));
    }
    let mods = ["ctrlKey", "altKey", "shiftKey", "metaKey"];
    for (i, n) in mods.iter().enumerate() {
        let v = to_bool(rt, call.arg(9 + i));
        with_event(cx, d, |e| e.set_num(n, if v { 1.0 } else { 0.0 }));
    }
    let b = to_i32(cx, rt, call.arg(13))? as i16;
    with_event(cx, d, |e| e.set_num("button", b as f64));
    cx.slot_set(rt, call.this, "relatedTarget", if call.arg(14).is_undefined() { Value::NULL } else { call.arg(14) })?;
    UNDEF
}
fn init_keyboard_event(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    init_ui_event(cx, rt, call)?;
    let d = this_event(cx, rt, call)?;
    let key = opt_str(cx, rt, call.arg(4))?.unwrap_or_default();
    let loc = to_u32(cx, rt, call.arg(5))?;
    with_event(cx, d, |e| {
        e.set_str("key", Some(key.into()));
        e.set_num("location", loc as f64);
        e.set_num("detail", 0.0);
    });
    let mods = ["ctrlKey", "altKey", "shiftKey", "metaKey"];
    for (i, n) in mods.iter().enumerate() {
        let v = to_bool(rt, call.arg(6 + i));
        with_event(cx, d, |e| e.set_num(n, if v { 1.0 } else { 0.0 }));
    }
    UNDEF
}

fn mouse_page(axis: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_event(cx, rt, call)?;
        let (c, dispatching) = with_event(cx, d, |e| (e.num(if axis == 0 { "clientX" } else { "clientY" }), e.dispatching)).unwrap_or((0.0, false));
        let _ = dispatching;
        let vp = cx.host().viewport();
        num(c + if axis == 0 { vp.scroll_x } else { vp.scroll_y })
    }
}
fn mouse_offset(axis: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_event(cx, rt, call)?;
        let c = with_event(cx, d, |e| e.num(if axis == 0 { "clientX" } else { "clientY" })).unwrap_or(0.0);
        let t = target_of_event(cx, rt, call.this);
        let origin = match cx.node_of(rt, t) {
            Some(n) => cx.with_host(|h, doc| h.client_rects(doc, n)).first().map(|r| if axis == 0 { r.x } else { r.y }).unwrap_or(0.0),
            None => 0.0,
        };
        num(c - origin)
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let et = Cls::new(cx, "EventTarget")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("EventTarget");
            let v = cx.new_obj_for(rt, call, c, ObjData::Plain)?;
            Ok(v)
        })
        .method("addEventListener", 2, add_event_listener)
        .method("removeEventListener", 2, remove_event_listener)
        .method("dispatchEvent", 1, dispatch_event)
        .obj(rt, reg);
    let _ = et;
    let ev = Cls::new(cx, "Event")
        .ctor(event_ctor("Event", "Event"))
        .getter("type", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            let t = with_event(cx, d, |e| e.ty.clone()).unwrap_or_else(|| "".into());
            sv(rt, &t)
        })
        .getter("target", target_getter(target_of_event))
        .getter("srcElement", target_getter(target_of_event))
        .getter("currentTarget", target_getter(current_target_of_event))
        .method("composedPath", 0, composed_path)
        .getter("eventPhase", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            num(with_event(cx, d, |e| e.phase).unwrap_or(0) as f64)
        })
        .method("stopPropagation", 0, |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            with_event(cx, d, |e| e.stop = true);
            UNDEF
        })
        .accessor(
            "cancelBubble",
            |cx, rt, call| {
                let d = this_event(cx, rt, call)?;
                boolean(with_event(cx, d, |e| e.stop).unwrap_or(false))
            },
            |cx, rt, call| {
                let d = this_event(cx, rt, call)?;
                if to_bool(rt, call.arg(0)) {
                    with_event(cx, d, |e| e.stop = true);
                }
                UNDEF
            },
        )
        .method("stopImmediatePropagation", 0, |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            with_event(cx, d, |e| {
                e.stop = true;
                e.stop_immediate = true
            });
            UNDEF
        })
        .getter("bubbles", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            boolean(with_event(cx, d, |e| e.bubbles).unwrap_or(false))
        })
        .getter("cancelable", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            boolean(with_event(cx, d, |e| e.cancelable).unwrap_or(false))
        })
        .accessor(
            "returnValue",
            |cx, rt, call| {
                let d = this_event(cx, rt, call)?;
                boolean(!with_event(cx, d, |e| e.canceled).unwrap_or(false))
            },
            |cx, rt, call| {
                let d = this_event(cx, rt, call)?;
                if !to_bool(rt, call.arg(0)) {
                    with_event(cx, d, |e| {
                        if e.cancelable && !e.in_passive {
                            e.canceled = true
                        }
                    });
                }
                UNDEF
            },
        )
        .method("preventDefault", 0, prevent_default)
        .getter("defaultPrevented", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            boolean(with_event(cx, d, |e| e.canceled).unwrap_or(false))
        })
        .getter("composed", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            boolean(with_event(cx, d, |e| e.composed).unwrap_or(false))
        })
        .getter("isTrusted", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            boolean(with_event(cx, d, |e| e.trusted).unwrap_or(false))
        })
        .getter("timeStamp", |cx, rt, call| {
            let d = this_event(cx, rt, call)?;
            num(with_event(cx, d, |e| e.time).unwrap_or(0.0))
        })
        .method("initEvent", 1, init_event)
        .obj(rt, reg);
    crate::classes::constants(rt, ev, &[("NONE", 0), ("CAPTURING_PHASE", 1), ("AT_TARGET", 2), ("BUBBLING_PHASE", 3)])?;
    for &(name, parent, members) in EVENT_CLASSES {
        let mut c = Cls::new(cx, name).parent(reg.get(parent)).ctor(event_ctor(name, name));
        for &(m, f) in members {
            c = match f {
                F::N => c.getter(m, ev_num(m)),
                F::B => c.getter(m, ev_bool(m)),
                F::S => c.getter(m, ev_str(m, false)),
                F::Sn => c.getter(m, ev_str(m, true)),
                F::J => c.getter(m, ev_js(m, true)),
                F::Ju => c.getter(m, ev_js(m, false)),
            };
        }
        c = match name {
            "CustomEvent" => c.method("initCustomEvent", 1, init_custom_event),
            "UIEvent" => c.method("initUIEvent", 1, init_ui_event),
            "MouseEvent" => c
                .method("initMouseEvent", 1, init_mouse_event)
                .method("getModifierState", 1, modifier_state)
                .getter("pageX", mouse_page(0))
                .getter("pageY", mouse_page(1))
                .getter("x", ev_num("clientX"))
                .getter("y", ev_num("clientY"))
                .getter("offsetX", mouse_offset(0))
                .getter("offsetY", mouse_offset(1)),
            "KeyboardEvent" => c.method("initKeyboardEvent", 1, init_keyboard_event).method("getModifierState", 1, modifier_state),
            "PointerEvent" => c.method("getCoalescedEvents", 0, |_, rt, _| array(rt, &[])).method("getPredictedEvents", 0, |_, rt, _| array(rt, &[])),
            "BeforeUnloadEvent" => c.accessor(
                "returnValue",
                |cx, rt, call| {
                    let d = this_event(cx, rt, call)?;
                    let v = with_event(cx, d, |e| e.str("returnValue")).flatten().unwrap_or_else(|| "".into());
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let d = this_event(cx, rt, call)?;
                    let v = arg_str(cx, rt, call, 0)?;
                    with_event(cx, d, |e| {
                        if e.cancelable {
                            e.canceled = true
                        }
                        e.set_str("returnValue", Some(v.into()))
                    });
                    UNDEF
                },
            ),
            _ => c,
        };
        let id = (crate::areas::areas().dom_members)(name, c).obj(rt, reg);
        match name {
            "KeyboardEvent" => crate::classes::constants(
                rt,
                id,
                &[("DOM_KEY_LOCATION_STANDARD", 0), ("DOM_KEY_LOCATION_LEFT", 1), ("DOM_KEY_LOCATION_RIGHT", 2), ("DOM_KEY_LOCATION_NUMPAD", 3)],
            )?,
            "WheelEvent" => crate::classes::constants(rt, id, &[("DOM_DELTA_PIXEL", 0), ("DOM_DELTA_LINE", 1), ("DOM_DELTA_PAGE", 2)])?,
            _ => {}
        }
    }
    Ok(())
}

/// Despacha un evento simple (`Event`) en un objetivo.
#[doc(hidden)] // interno de rsm-webapi
pub fn fire(cx: &Cx, rt: &mut Runtime, target: Tgt, ty: &str, bubbles: bool, cancelable: bool, trusted: bool) -> Res<bool> {
    let tv = match target {
        Tgt::Window => rt.global_object(),
        Tgt::Node(n) => cx.wrap(rt, n)?,
        Tgt::Obj(_) => return Ok(true),
    };
    let (ev, d) = new_event_by(cx, rt, "Event", ty, bubbles, cancelable, trusted)?;
    dispatch(cx, rt, target, tv, ev, d)
}
/// Despacha un evento simple en un objeto JS (XHR, senales...).
#[doc(hidden)] // interno de rsm-webapi
pub fn fire_at(cx: &Cx, rt: &mut Runtime, tv: Value, ty: &str, bubbles: bool, cancelable: bool) -> Res<bool> {
    let t = target_of(cx, rt, tv)?;
    let (ev, d) = new_trusted_event(cx, rt, "Event", ty, bubbles, cancelable)?;
    dispatch(cx, rt, t, tv, ev, d)
}

/// `unhandledrejection` en la ventana; si nadie lo cancela, a la consola.
#[doc(hidden)] // interno de rsm-webapi
pub fn unhandled_rejection(cx: &Cx, rt: &mut Runtime, promise: Value) -> Res<()> {
    let reason = match rt.promise_state(promise) {
        Some(Err(r)) => r,
        _ => return Ok(()),
    };
    let (ev, d) = new_trusted_event(cx, rt, "PromiseRejectionEvent", "unhandledrejection", false, true)?;
    cx.slot_set(rt, ev, "promise", promise)?;
    cx.slot_set(rt, ev, "reason", reason)?;
    let g = rt.global_object();
    if dispatch(cx, rt, Tgt::Window, g, ev, d)? {
        let (msg, src, line, _, stack) = describe_full(cx, rt, reason);
        cx.host().console(crate::host::ConsoleLevel::Error, &console_text(&format!("Uncaught (in promise) {msg}"), &stack), &src, line);
    }
    Ok(())
}
