//! `SubtleCrypto` y `CryptoKey` (WebCrypto) sobre `rsm-crypto`: solo las conversiones de WebIDL, la
//! lectura de los diccionarios de algoritmo en el orden que dicta `rsm_crypto::dictionary` y las
//! promesas. El material de las claves vive en `rsm-crypto` y se borra cuando el recolector suelta
//! su `CryptoKey`.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::jobs::{Job, Out, Outcome, Wiped};
use crate::obj::ObjData;
use rsm_crypto::{self as c, AlgValue, Format, KeyData, Normalized, Op, Ty, Usages};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;
use std::sync::Arc;

/// Mayor lista de usos o de `key_ops` que se lee.
const MAX_LIST: usize = 1024;

/// Fallo de una operacion: de la especificacion o un valor ya lanzado por el script.
enum Fail {
    C(c::Error),
    Js(Value),
}

impl From<Value> for Fail {
    fn from(v: Value) -> Fail {
        Fail::Js(v)
    }
}

impl From<c::Error> for Fail {
    fn from(e: c::Error) -> Fail {
        Fail::C(e)
    }
}

type R<T> = Result<T, Fail>;

fn type_err(msg: &'static str) -> Fail {
    Fail::C(c::Error::Type(msg))
}

/// Valor con el que se rechaza una promesa por `f`.
fn fail_value(cx: &Cx, rt: &mut Runtime, f: Fail) -> Value {
    match f {
        Fail::Js(e) => e,
        Fail::C(e) => match e.dom_name() {
            Some(n) => dom_err(cx, rt, n, e.message()),
            None => cx.type_error(rt, e.message()),
        },
    }
}

/// Hace los pasos sincronos (`f`: WebIDL y normalizacion) y devuelve la promesa; la operacion se
/// ejecuta en la llamada o en otro hilo ([`crate::jobs`]).
fn promised(cx: &Cx, rt: &mut Runtime, f: impl FnOnce(&Cx, &mut Runtime) -> R<Job>) -> HostResult {
    let p = rt.create_promise();
    match f(cx, rt) {
        Ok(job) => crate::jobs::submit(cx, rt, p, job, settle)?,
        Err(Fail::Js(e)) if cx.is_term(e) => return Err(e),
        Err(f) => {
            let e = fail_value(cx, rt, f);
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(p)
}

/// Resuelve `p` con el resultado de una operacion (en el hilo de la ventana).
fn settle(cx: &Cx, rt: &mut Runtime, p: Value, r: Outcome) -> Res<()> {
    let v = match r {
        Ok(out) => out_value(cx, rt, out),
        Err(e) => Err(Fail::C(e)),
    };
    match v {
        Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e)),
        Err(Fail::Js(e)) if cx.is_term(e) => Err(e),
        Err(f) => {
            let e = fail_value(cx, rt, f);
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))
        }
    }
}

fn out_value(cx: &Cx, rt: &mut Runtime, out: Out) -> R<Value> {
    match out {
        Out::Bytes(b) => buffer(cx, rt, &b.0),
        Out::Bool(b) => Ok(Value::boolean(b)),
        Out::Key(k) => new_key(cx, rt, *k),
        Out::Generated(c::Generated::Key(k)) => new_key(cx, rt, *k),
        Out::Generated(c::Generated::Pair { public, private }) => {
            let o = rt.object();
            let p = new_key(cx, rt, *public)?;
            define(cx, rt, o, "publicKey", p)?;
            let s = new_key(cx, rt, *private)?;
            define(cx, rt, o, "privateKey", s)?;
            Ok(o)
        }
        Out::Data(d) => exported(cx, rt, &d),
    }
}

/// Datos de mas de esto van a otro hilo.
const LARGE: usize = 1 << 20;
/// PBKDF2 con mas iteraciones que esto va a otro hilo.
const MANY_ITERATIONS: u32 = 10_000;

fn is_rsa(a: c::Alg) -> bool {
    matches!(a, c::Alg::RsassaPkcs1 | c::Alg::RsaPss | c::Alg::RsaOaep)
}

/// `bytes`: lo que la operacion retiene mientras espera (datos y parametros copiados).
fn job(heavy: bool, bytes: usize, work: impl FnOnce() -> Outcome + Send + 'static) -> R<Job> {
    Ok(Job { heavy, bytes, work: Box::new(work) })
}

/// Cota de lo que ocupa el resultado de generar una clave.
fn generated_bytes(n: &Normalized) -> usize {
    let num = |m: &str| n.members.iter().find(|(k, _)| *k == m).and_then(|(_, v)| if let c::Value::Num(x) = v { Some(*x as usize) } else { None });
    match n.alg {
        c::Alg::Hmac => num("length").map_or(128, |l| l.div_ceil(8)),
        a if is_rsa(a) => num("modulusLength").map_or(0, |l| l.div_ceil(8) * 6),
        // Un par EC u OKP (P-521: escalar y dos coordenadas de 66 bytes, y la publica) y su estado.
        _ => 1024,
    }
}

/// Cota del secreto que da `deriveBits` (o la clave derivada).
fn derived_bytes(length: Option<u32>) -> usize {
    length.map_or(256, |l| (l as usize).div_ceil(8))
}

/// Cota de la clave que deriva `deriveKey` (su `length` o el bloque del resumen de HMAC).
fn derived_key_bytes(n: &Normalized) -> usize {
    n.members
        .iter()
        .find(|(k, _)| *k == "length")
        .and_then(|(_, v)| if let c::Value::Num(x) = v { Some(*x) } else { None })
        .map_or(256, |l| derived_bytes(Some(l)))
}

/// Cota de lo que ocupa exportar una clave (en JWK, base64url de su material mas los miembros).
fn exported_bytes(k: &c::Key) -> usize {
    2 * k.material_len() + 4096
}

/// Resultados de tamano acotado pequeno (resumenes, firmas, claves exportadas): su cota.
const SMALL_RESULT: usize = 16 * 1024;

/// Bytes copiados en los parametros de un algoritmo (`iv`, `additionalData`, `label`...).
fn n_bytes(n: &Normalized) -> usize {
    n.members.iter().map(|(_, v)| if let c::Value::Bytes(b) = v { b.len() } else { 0 }).sum()
}

fn bytes_out(v: Vec<u8>) -> Out {
    Out::Bytes(Wiped(v))
}

/// Comprobaciones de WebIDL antes de convertir argumentos: `this` es un `SubtleCrypto` de esta
/// ventana (si no, «Illegal invocation») y hay al menos `n` argumentos.
fn args(cx: &Cx, rt: &Runtime, call: &CallInfo, n: usize) -> R<()> {
    let class = cx.c().get("SubtleCrypto");
    if !cx.own_data(rt, call.this).is_some_and(|(c, _)| c == class) {
        return Err(type_err("Illegal invocation"));
    }
    if call.args.len() < n { Err(type_err("Not enough arguments")) } else { Ok(()) }
}

/// Comprueba el tipo `BufferSource` (conversion de WebIDL); los bytes se copian despues de normalizar,
/// como pide la especificacion.
fn is_buffer(rt: &Runtime, v: Value) -> R<Value> {
    bytes(rt, v).map(|_| v)
}

fn bytes(rt: &Runtime, v: Value) -> R<Vec<u8>> {
    rt.buffer_bytes(v).map(<[u8]>::to_vec).ok_or(type_err("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'"))
}

/// `[EnforceRange]` de un entero sin signo de hasta `max`.
fn enforce(cx: &Cx, rt: &mut Runtime, v: Value, max: f64) -> R<u32> {
    let n = to_num(cx, rt, v)?;
    if !n.is_finite() || n.trunc() < 0.0 || n.trunc() > max {
        return Err(type_err("Value is outside the 'unsigned long' value range"));
    }
    Ok(n.trunc() as u32)
}

/// `CryptoKey`: su material se borra al soltarse la ultima referencia.
pub(crate) struct CryptoKeyData(pub Arc<c::Key>);

#[doc(hidden)] // interno de rsm-webapi
pub fn key_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<Arc<c::Key>> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<CryptoKeyData>).map(|k| k.0.clone())
}

fn key_arg(cx: &Cx, rt: &Runtime, v: Value) -> R<Arc<c::Key>> {
    key_of(cx, rt, v).ok_or(type_err("The provided value is not of type 'CryptoKey'"))
}

/// Normaliza un algoritmo para `op` (WebCrypto, 18.4.4).
fn normalize(cx: &Cx, rt: &mut Runtime, alg: Value, op: Op) -> R<Normalized> {
    let (name, obj) = if alg.is_object() {
        let n = get(cx, rt, alg, "name")?;
        if n.is_undefined() {
            return Err(type_err("Algorithm: name: Missing or not a string"));
        }
        (to_str(cx, rt, n)?, Some(alg))
    } else {
        (to_str(cx, rt, alg)?, None)
    };
    let (a, members) = c::dictionary(op, &name)?;
    let mut n = Normalized::new(a);
    for m in members {
        let v = match obj {
            Some(o) => get(cx, rt, o, m.name)?,
            None => Value::UNDEFINED,
        };
        if v.is_undefined() {
            if m.required {
                return Err(type_err("A required member of the algorithm dictionary is missing"));
            }
            continue;
        }
        let val = match m.ty {
            Ty::Buffer => c::Value::Bytes(bytes(rt, v)?),
            Ty::Octet => c::Value::Num(enforce(cx, rt, v, 255.0)?),
            Ty::UShort => c::Value::Num(enforce(cx, rt, v, 65535.0)?),
            Ty::ULong => c::Value::Num(enforce(cx, rt, v, u32::MAX as f64)?),
            Ty::Hash => {
                let h = normalize(cx, rt, v, Op::Digest)?;
                c::Value::Hash(h.alg.hash().ok_or(c::Error::NotSupported("Algorithm: Unrecognized name"))?)
            }
            Ty::Str => c::Value::Str(to_str(cx, rt, v)?),
            Ty::Key => c::Value::Key(key_arg(cx, rt, v)?),
            Ty::BigInt => {
                if rt.typed_array_type(v) != Some("Uint8Array") {
                    return Err(type_err("The provided value is not of type 'Uint8Array'"));
                }
                c::Value::Bytes(bytes(rt, v)?)
            }
        };
        n.members.push((m.name, val));
    }
    Ok(n)
}

fn format(cx: &Cx, rt: &mut Runtime, v: Value) -> R<Format> {
    let s = to_str(cx, rt, v)?;
    Format::from_name(&s).ok_or(type_err("The provided value is not a valid enum value of type KeyFormat"))
}

fn usages(cx: &Cx, rt: &mut Runtime, v: Value) -> R<Usages> {
    let mut list = Vec::new();
    for item in list_from(cx, rt, v, MAX_LIST)? {
        let s = to_str(cx, rt, item)?;
        list.push(c::Usage::from_name(&s).ok_or(type_err("The provided value is not a valid enum value of type KeyUsage"))?);
    }
    Ok(Usages::from_list(&list))
}

/// `(BufferSource or JsonWebKey)` segun el formato.
fn key_data(cx: &Cx, rt: &mut Runtime, f: Format, v: Value) -> R<KeyData> {
    // Sin `[AllowShared]`: una vista compartida tampoco es un `JsonWebKey`.
    let buffer = rt.buffer_bytes(v).is_some() || rt.is_shared_source(v);
    if f != Format::Jwk {
        return Ok(KeyData::Bytes(bytes(rt, v)?));
    }
    if buffer || !(v.is_object() || v.is_undefined() || v.is_null()) {
        return Err(type_err("The keyData is not a JsonWebKey"));
    }
    let mut j = c::Jwk::default();
    // Orden lexicografico de los miembros de `JsonWebKey`.
    for name in ["alg", "crv", "d", "dp", "dq", "e", "ext", "k", "key_ops", "kty", "n", "oth", "p", "q", "qi", "use", "x", "y"] {
        let m = dict_get(cx, rt, v, name)?;
        if m.is_undefined() {
            continue;
        }
        match name {
            "ext" => j.ext = Some(to_bool(rt, m)),
            "key_ops" => {
                let mut ops = Vec::new();
                for o in list_from(cx, rt, m, MAX_LIST)? {
                    ops.push(to_str(cx, rt, o)?);
                }
                j.key_ops = Some(ops);
            }
            "oth" => {
                list_from(cx, rt, m, MAX_LIST)?;
                j.oth = true;
            }
            n => {
                // Un miembro de texto que ya pasa del tope no se copia.
                if m.is_string() && get(cx, rt, m, "length").ok().and_then(|l| l.as_number()).is_some_and(|l| l > c::MAX_KEY_DATA as f64) {
                    return Err(Fail::C(c::Error::Data("The key data is too large")));
                }
                let s = to_str(cx, rt, m)?;
                if let Some(f) = j.field_mut(n) {
                    *f = Some(s);
                }
            }
        }
        // No se retiene un JWK enorme: se rechaza en cuanto pasa del tope de importacion.
        if j.text_len() > c::MAX_KEY_DATA {
            return Err(Fail::C(c::Error::Data("The key data is too large")));
        }
    }
    Ok(KeyData::Jwk(Box::new(j)))
}

fn new_key(cx: &Cx, rt: &mut Runtime, k: c::Key) -> R<Value> {
    Ok(wrap_key_object(cx, rt, Arc::new(k))?)
}

/// `CryptoKey` de este realm para una clave (tambien al recibirla por clonado estructurado).
#[doc(hidden)] // interno de rsm-webapi
pub fn wrap_key_object(cx: &Cx, rt: &mut Runtime, k: Arc<c::Key>) -> Res<Value> {
    let class = cx.c().get("CryptoKey");
    cx.new_obj(rt, class, ObjData::area_new(CryptoKeyData(k)))
}

fn exported(cx: &Cx, rt: &mut Runtime, d: &KeyData) -> R<Value> {
    match d {
        KeyData::Bytes(b) => Ok(rt.array_buffer(b).map_err(|e| cx.jerr(e))?),
        KeyData::Jwk(j) => {
            let o = rt.object();
            for (name, v) in j.entries() {
                let val = match v {
                    c::jwk::JwkValue::Str(s) => rt.string(s).map_err(|e| cx.jerr(e))?,
                    c::jwk::JwkValue::Bool(b) => Value::boolean(b),
                    c::jwk::JwkValue::List(l) => {
                        let items = l.iter().map(|s| rt.string(s)).collect::<Result<Vec<_>, _>>().map_err(|e| cx.jerr(e))?;
                        array(rt, &items)?
                    }
                };
                define(cx, rt, o, name, val)?;
            }
            Ok(o)
        }
    }
}

fn buffer(cx: &Cx, rt: &mut Runtime, b: &[u8]) -> R<Value> {
    Ok(rt.array_buffer(b).map_err(|e| cx.jerr(e))?)
}

fn encrypt(cx: &Cx, rt: &mut Runtime, call: &CallInfo, decrypt: bool) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 3)?;
        let key = key_arg(cx, rt, call.arg(1))?;
        let data = is_buffer(rt, call.arg(2))?;
        let n = normalize(cx, rt, call.arg(0), if decrypt { Op::Decrypt } else { Op::Encrypt })?;
        let data = bytes(rt, data)?;
        let heavy = (decrypt && is_rsa(n.alg)) || data.len() > LARGE;
        job(heavy, 2 * data.len() + 16 + n_bytes(&n), move || {
            let out = if decrypt { c::decrypt(&n, &key, &data) } else { c::encrypt(&n, &key, &data) };
            out.map(bytes_out)
        })
    })
}

fn sign(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 3)?;
        let key = key_arg(cx, rt, call.arg(1))?;
        let data = is_buffer(rt, call.arg(2))?;
        let n = normalize(cx, rt, call.arg(0), Op::Sign)?;
        let data = bytes(rt, data)?;
        job(is_rsa(n.alg) || data.len() > LARGE, data.len() + SMALL_RESULT + n_bytes(&n), move || c::sign(&n, &key, &data).map(bytes_out))
    })
}

fn verify(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 4)?;
        let key = key_arg(cx, rt, call.arg(1))?;
        let sig = is_buffer(rt, call.arg(2))?;
        let data = is_buffer(rt, call.arg(3))?;
        let n = normalize(cx, rt, call.arg(0), Op::Verify)?;
        let (sig, data) = (bytes(rt, sig)?, bytes(rt, data)?);
        job(data.len() > LARGE, data.len() + sig.len() + n_bytes(&n), move || c::verify(&n, &key, &sig, &data).map(Out::Bool))
    })
}

fn digest(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 2)?;
        let data = is_buffer(rt, call.arg(1))?;
        let n = normalize(cx, rt, call.arg(0), Op::Digest)?;
        let data = bytes(rt, data)?;
        job(data.len() > LARGE, data.len() + SMALL_RESULT, move || c::digest(&n, &data).map(bytes_out))
    })
}

fn generate_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 3)?;
        let extractable = to_bool(rt, call.arg(1));
        let u = usages(cx, rt, call.arg(2))?;
        let n = normalize(cx, rt, call.arg(0), Op::GenerateKey)?;
        job(is_rsa(n.alg), n_bytes(&n) + generated_bytes(&n), move || c::generate_key(&n, extractable, u).map(Out::Generated))
    })
}

/// `length` de `deriveBits`: `optional [EnforceRange] unsigned long? = null`.
fn length_arg(cx: &Cx, rt: &mut Runtime, v: Value) -> R<Option<u32>> {
    if v.is_undefined() || v.is_null() { Ok(None) } else { enforce(cx, rt, v, u32::MAX as f64).map(Some) }
}

/// PBKDF2 con muchas iteraciones.
fn slow_kdf(n: &Normalized) -> bool {
    n.alg == c::Alg::Pbkdf2 && n.members.iter().any(|(m, v)| *m == "iterations" && matches!(v, c::Value::Num(i) if *i > MANY_ITERATIONS))
}

fn derive_bits(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 2)?;
        let key = key_arg(cx, rt, call.arg(1))?;
        let length = length_arg(cx, rt, call.arg(2))?;
        let n = normalize(cx, rt, call.arg(0), Op::DeriveBits)?;
        job(slow_kdf(&n), n_bytes(&n) + derived_bytes(length), move || c::derive_bits(&n, &key, length).map(bytes_out))
    })
}

fn derive_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 5)?;
        let base = key_arg(cx, rt, call.arg(1))?;
        let extractable = to_bool(rt, call.arg(3));
        let u = usages(cx, rt, call.arg(4))?;
        let n = normalize(cx, rt, call.arg(0), Op::DeriveBits)?;
        let import = normalize(cx, rt, call.arg(2), Op::ImportKey)?;
        let length = normalize(cx, rt, call.arg(2), Op::GetKeyLength)?;
        job(slow_kdf(&n), n_bytes(&n) + n_bytes(&import) + derived_key_bytes(&length), move || {
            c::derive_key(&n, &base, &import, &length, extractable, u).map(|k| Out::Key(Box::new(k)))
        })
    })
}

fn import_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 5)?;
        let f = format(cx, rt, call.arg(0))?;
        let jwk = if f == Format::Jwk { Some(key_data(cx, rt, f, call.arg(1))?) } else { is_buffer(rt, call.arg(1)).map(|_| None)? };
        let extractable = to_bool(rt, call.arg(3));
        let u = usages(cx, rt, call.arg(4))?;
        let n = normalize(cx, rt, call.arg(2), Op::ImportKey)?;
        let data = match jwk {
            Some(j) => j,
            None => {
                // Lo que pasa del tope no llega a copiarse ni a la cola.
                if rt.buffer_bytes(call.arg(1)).map_or(0, <[u8]>::len) > c::MAX_KEY_DATA {
                    return Err(Fail::C(c::Error::Data("The key data is too large")));
                }
                KeyData::Bytes(bytes(rt, call.arg(1))?)
            }
        };
        let held = match &data {
            KeyData::Bytes(b) => b.len(),
            KeyData::Jwk(j) => j.text_len(),
        };
        // Importar una privada RSA la comprueba con una firma de prueba.
        job(is_rsa(n.alg), 2 * held + SMALL_RESULT, move || c::import_key(f, &data, &n, extractable, u).map(|k| Out::Key(Box::new(k))))
    })
}

fn export_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 2)?;
        let f = format(cx, rt, call.arg(0))?;
        let key = key_arg(cx, rt, call.arg(1))?;
        job(false, exported_bytes(&key), move || c::export_key(f, &key).map(Out::Data))
    })
}

/// Normaliza para envolver o desenvolver y, si el algoritmo no esta registrado para ello, para
/// cifrar o descifrar.
fn normalize_wrap(cx: &Cx, rt: &mut Runtime, v: Value, unwrap: bool) -> R<Normalized> {
    match normalize(cx, rt, v, if unwrap { Op::UnwrapKey } else { Op::WrapKey }) {
        Err(Fail::C(c::Error::NotSupported(_))) => normalize(cx, rt, v, if unwrap { Op::Decrypt } else { Op::Encrypt }),
        r => r,
    }
}

fn wrap_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 4)?;
        let f = format(cx, rt, call.arg(0))?;
        let key = key_arg(cx, rt, call.arg(1))?;
        let wrapping = key_arg(cx, rt, call.arg(2))?;
        let n = normalize_wrap(cx, rt, call.arg(3), false)?;
        job(false, n_bytes(&n) + 2 * exported_bytes(&key), move || c::wrap_key(f, &key, &wrapping, &n).map(bytes_out))
    })
}

fn unwrap_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    promised(cx, rt, |cx, rt| {
        args(cx, rt, call, 7)?;
        let f = format(cx, rt, call.arg(0))?;
        let wrapped = is_buffer(rt, call.arg(1))?;
        let unwrapping = key_arg(cx, rt, call.arg(2))?;
        let extractable = to_bool(rt, call.arg(5));
        let u = usages(cx, rt, call.arg(6))?;
        let n = normalize_wrap(cx, rt, call.arg(3), true)?;
        let import = normalize(cx, rt, call.arg(4), Op::ImportKey)?;
        let wrapped = bytes(rt, wrapped)?;
        let heavy = is_rsa(n.alg) || is_rsa(import.alg);
        job(heavy, 2 * wrapped.len() + n_bytes(&n) + n_bytes(&import), move || {
            c::unwrap_key(f, &wrapped, &unwrapping, &n, &import, extractable, u).map(|k| Out::Key(Box::new(k)))
        })
    })
}

/// Entrega lo que acabaron los hilos de esta ventana (lo llama el bucle de eventos).
pub fn pump(cx: &Cx) -> bool {
    crate::jobs::pump(cx, settle)
}

/// Hay resultados de otros hilos por entregar.
pub fn ready(cx: &Cx) -> bool {
    crate::jobs::ready(cx)
}

/// Miembro de `CryptoKey` (`this` debe ser una).
fn this_key(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Arc<c::Key>> {
    key_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

/// Objeto `algorithm` de una clave (se crea una vez y se guarda en la clave).
fn algorithm(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let k = this_key(cx, rt, call)?;
    let cached = cx.slot_get(rt, call.this, "algorithm")?;
    if cached.is_object() {
        return Ok(cached);
    }
    let o = rt.object();
    for (name, v) in k.algorithm().describe() {
        let val = match v {
            AlgValue::Str(s) => rt.string(s)?,
            AlgValue::Num(n) => Value::number(n as f64),
            AlgValue::Hash(h) => {
                let ho = rt.object();
                let s = rt.string(h)?;
                define(cx, rt, ho, "name", s)?;
                ho
            }
            AlgValue::Bytes(b) => {
                let ab = rt.array_buffer(&b).map_err(|e| cx.jerr(e))?;
                let u8 = cx.misc(rt, "u8");
                call_fn(cx, rt, u8, ab)?
            }
        };
        define(cx, rt, o, name, val)?;
    }
    cx.slot_set(rt, call.this, "algorithm", o)?;
    Ok(o)
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, arg: Value) -> Res<Value> {
    crate::bind::call(cx, rt, f, Value::UNDEFINED, &[arg])
}

fn key_usages(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let k = this_key(cx, rt, call)?;
    let cached = cx.slot_get(rt, call.this, "usages")?;
    if cached.is_object() {
        return Ok(cached);
    }
    let items = k.usages().names().into_iter().map(|s| rt.string(s)).collect::<Result<Vec<_>, _>>()?;
    let a = array(rt, &items)?;
    cx.slot_set(rt, call.this, "usages", a)?;
    Ok(a)
}

/// `[SecureContext]`: fuera de un contexto seguro no existen `SubtleCrypto`, `CryptoKey` ni
/// `crypto.subtle`.
#[doc(hidden)] // interno de rsm-webapi
pub fn hide_if_insecure(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if crate::page::secure_context(cx) {
        return Ok(());
    }
    let g = rt.global_object();
    for n in ["SubtleCrypto", "CryptoKey"] {
        rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
    }
    let proto = rt.class_prototype(cx.c().get("Crypto"));
    rt.delete_property(proto, "subtle").map_err(|e| cx.jerr(e))?;
    Ok(())
}

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "CryptoKey")
        .getter("type", |cx, rt, call| {
            let k = this_key(cx, rt, call)?;
            sv(rt, k.key_type().name())
        })
        .getter("extractable", |cx, rt, call| boolean(this_key(cx, rt, call)?.extractable()))
        .getter("algorithm", algorithm)
        .getter("usages", key_usages)
        .obj(rt, reg);
    Cls::new(cx, "SubtleCrypto")
        .method("encrypt", 3, |cx, rt, call| encrypt(cx, rt, call, false))
        .method("decrypt", 3, |cx, rt, call| encrypt(cx, rt, call, true))
        .method("sign", 3, sign)
        .method("verify", 4, verify)
        .method("digest", 2, digest)
        .method("generateKey", 3, generate_key)
        .method("deriveKey", 5, derive_key)
        .method("deriveBits", 2, derive_bits)
        .method("importKey", 5, import_key)
        .method("exportKey", 2, export_key)
        .method("wrapKey", 4, wrap_key)
        .method("unwrapKey", 7, unwrap_key)
        .obj(rt, reg);
    Ok(())
}
