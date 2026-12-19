//! `navigator.userAgentData` (User-Agent Client Hints), nativo. Solo existe en contextos seguros y
//! si el proceso fijo sus datos ([`set_ua_data`]); las mismas marcas que manda la red en
//! `Sec-CH-UA`. Los valores de alta entropia (`getHighEntropyValues`) son los reducidos de Chrome:
//! version completa `<mayor>.0.0.0`, `x86` de 64 bits, sin modelo y sin WoW64; `platformVersion` es
//! la de Windows que da el proceso.

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use std::sync::OnceLock;

/// Lo que anuncia `navigator.userAgentData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UaData {
    /// (marca, version mayor, version completa), en el orden en que se anuncian.
    pub brands: Vec<(String, String, String)>,
    /// `platformVersion` (`"19.0.0"`...).
    pub platform_version: String,
    /// `uaFullVersion`.
    pub full_version: String,
}

static UA_DATA: OnceLock<UaData> = OnceLock::new();
const MAX_BRANDS: usize = 8;
const MAX_TEXT: usize = 64;

/// Fija los datos de este proceso, una vez. Se rechazan (y `userAgentData` no existe) si hay
/// demasiadas marcas o algun texto no es ASCII imprimible corto.
pub fn set_ua_data(d: UaData) -> bool {
    let ok = |s: &str| s.len() <= MAX_TEXT && s.bytes().all(|b| (0x20..0x7f).contains(&b));
    let valid = (1..=MAX_BRANDS).contains(&d.brands.len())
        && d.brands.iter().all(|(b, m, f)| !b.is_empty() && ok(b) && ok(m) && ok(f))
        && ok(&d.platform_version)
        && ok(&d.full_version);
    valid && UA_DATA.set(d).is_ok()
}

fn ua_data() -> Option<&'static UaData> {
    UA_DATA.get()
}

fn frozen(cx: &Cx, rt: &mut Runtime, v: Value) -> HostResult {
    let f = cx.misc(rt, "freeze");
    call(cx, rt, f, Value::UNDEFINED, &[v])
}

fn put(cx: &Cx, rt: &mut Runtime, o: Value, k: &str, v: Value) -> Res<()> {
    rt.define_property(o, k, v, true).map_err(|e| cx.jerr(e))
}

/// `brands` o `fullVersionList`: array congelado de `{ brand, version }` congelados.
fn brand_list(cx: &Cx, rt: &mut Runtime, full: bool) -> HostResult {
    let Some(d) = ua_data() else { return array(rt, &[]) };
    let mut items = Vec::with_capacity(d.brands.len());
    for (b, major, complete) in &d.brands {
        let o = rt.object();
        let (b, v) = (rt.string(b)?, rt.string(if full { complete } else { major })?);
        put(cx, rt, o, "brand", b)?;
        put(cx, rt, o, "version", v)?;
        items.push(frozen(cx, rt, o)?);
    }
    let a = array(rt, &items)?;
    frozen(cx, rt, a)
}

/// Lo de baja entropia, en el orden de Chrome: `brands`, `mobile`, `platform`.
fn low(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let o = rt.object();
    let brands = brand_list(cx, rt, false)?;
    put(cx, rt, o, "brands", brands)?;
    put(cx, rt, o, "mobile", Value::FALSE)?;
    let p = rt.string("Windows")?;
    put(cx, rt, o, "platform", p)?;
    Ok(o)
}

fn high(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let r = (|| -> Res<Value> {
        need(cx, rt, call, 1, "getHighEntropyValues")?;
        let hints = list_from(cx, rt, call.arg(0), 64)?;
        let mut names = Vec::with_capacity(hints.len());
        for h in hints {
            names.push(rt.value_to_string(h).map_err(|e| cx.jerr(e))?);
        }
        let o = low(cx, rt)?;
        let d = ua_data();
        for n in names {
            let v = match n.as_str() {
                "architecture" => rt.string("x86")?,
                "bitness" => rt.string("64")?,
                "model" => rt.string("")?,
                "wow64" => Value::FALSE,
                "formFactors" => {
                    let s = rt.string("Desktop")?;
                    let a = array(rt, &[s])?;
                    frozen(cx, rt, a)?
                }
                "fullVersionList" => brand_list(cx, rt, true)?,
                "platformVersion" => rt.string(d.map_or("", |d| d.platform_version.as_str()))?,
                "uaFullVersion" => rt.string(d.map_or("", |d| d.full_version.as_str()))?,
                _ => continue,
            };
            put(cx, rt, o, &n, v)?;
        }
        Ok(o)
    })();
    let p = rt.create_promise();
    match r {
        Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

/// Registra `NavigatorUAData` si el proceso fijo sus datos (si no, la interfaz no existe y el
/// nucleo quita `navigator.userAgentData`).
pub(crate) fn register(cx: &std::rc::Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    if ua_data().is_none() {
        return Ok(());
    }
    Cls::new(cx, "NavigatorUAData")
        .getter("brands", |cx, rt, _| brand_list(cx, rt, false))
        .getter("mobile", |_, _, _| boolean(false))
        .getter("platform", |_, rt, _| sv(rt, "Windows"))
        .method("getHighEntropyValues", 1, high)
        .method("toJSON", 0, |cx, rt, _| low(cx, rt))
        .obj(rt, reg);
    Ok(())
}
