//! Las opciones de `create()` y `get()` leidas como las lee Chrome: miembros en orden
//! alfabetico (primero los heredados), mismos textos de error y mismos valores por defecto.
//! Leer puede ejecutar codigo de la pagina; cada miembro se lee una vez.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{call, dict_get, list_from, to_i32, to_str, to_u32};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::data::reject_shared;
use rsm_webapi_host::credentials::{Attachment, Conveyance, Requirement, TRANSPORTS};
use rsm_webapi_host::host::ConsoleLevel;

/// Elementos que se admiten al recorrer una secuencia (los topes propios se miran despues).
const MAX_SEQUENCE: usize = 4096;

/// Una entrada de `allowCredentials` o `excludeCredentials` de un tipo que se conoce.
pub(crate) struct Descriptor {
    pub id: Vec<u8>,
    pub transports: u32,
}

#[derive(Default)]
pub(crate) struct Extensions {
    pub appid: bool,
    pub cred_blob: bool,
    pub cred_props: bool,
    pub get_cred_blob: bool,
    pub hmac_create_secret: bool,
    pub large_blob: Option<LargeBlob>,
    pub payment: bool,
    pub prf: Option<Prf>,
}

#[derive(Default)]
pub(crate) struct LargeBlob {
    pub read: Option<bool>,
    pub support: Option<String>,
    /// Longitud de lo que se quiere escribir.
    pub write: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Prf {
    /// Las claves de `evalByCredential`, sin decodificar.
    pub by_credential: Option<Vec<String>>,
}

pub(crate) struct Creation {
    pub attestation: Conveyance,
    pub attachment: Attachment,
    pub resident_key: Requirement,
    pub user_verification: Requirement,
    pub challenge: Vec<u8>,
    pub exclude: Vec<Descriptor>,
    pub extensions: Extensions,
    /// Algoritmos de `pubKeyCredParams` de tipo conocido; `None` si habia entradas y ninguna lo era.
    pub algorithms: Option<Vec<i32>>,
    pub rp_id: Option<String>,
    pub rp_name: String,
    pub timeout: Option<u32>,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
}

pub(crate) struct Assertion {
    pub allow: Vec<Descriptor>,
    pub challenge: Vec<u8>,
    pub extensions: Extensions,
    pub rp_id: Option<String>,
    pub timeout: Option<u32>,
    pub user_verification: Requirement,
}

/// `{at}Failed to read the '{name}' property from '{dict}': `
pub(crate) fn reading(at: &str, name: &str, dict: &str) -> String {
    format!("{at}Failed to read the '{name}' property from '{dict}': ")
}

/// Un valor que tiene que ser un diccionario (`undefined` y `null` valen como uno vacio).
pub(crate) fn dictionary(cx: &Cx, rt: &mut Runtime, v: Value, at: &str, kind: &str) -> Res<Value> {
    if v.is_object() || v.is_undefined() || v.is_null() {
        return Ok(v);
    }
    Err(cx.type_error(rt, &format!("{at}The provided value is not of type '{kind}'.")))
}

/// Miembro obligatorio, con el prefijo de sus errores.
fn required(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, dict: &str, at: &str) -> Res<(Value, String)> {
    let v = dict_get(cx, rt, o, name)?;
    let here = reading(at, name, dict);
    if v.is_undefined() {
        return Err(cx.type_error(rt, &format!("{here}Required member is undefined.")));
    }
    Ok((v, here))
}

fn buffer(cx: &Cx, rt: &mut Runtime, v: Value, at: &str) -> Res<Vec<u8>> {
    // Ningun miembro es `[AllowShared]`.
    reject_shared(cx, rt, v, at.trim_end_matches(": "))?;
    match rt.buffer_bytes(v) {
        Some(b) => Ok(b.to_vec()),
        None => Err(cx.type_error(rt, &format!("{at}The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."))),
    }
}

fn sequence(cx: &Cx, rt: &mut Runtime, v: Value, at: &str) -> Res<Vec<Value>> {
    let iterable = v.is_object() && {
        let has = cx.misc(rt, "hasIterator");
        call(cx, rt, has, Value::UNDEFINED, &[v])? == Value::TRUE
    };
    if !iterable {
        return Err(cx.type_error(rt, &format!("{at}The provided value cannot be converted to a sequence.")));
    }
    list_from(cx, rt, v, MAX_SEQUENCE)
}

fn optional_string(cx: &Cx, rt: &mut Runtime, o: Value, name: &str) -> Res<Option<String>> {
    let v = dict_get(cx, rt, o, name)?;
    if v.is_undefined() { Ok(None) } else { to_str(cx, rt, v).map(Some) }
}

fn optional_u32(cx: &Cx, rt: &mut Runtime, o: Value, name: &str) -> Res<Option<u32>> {
    let v = dict_get(cx, rt, o, name)?;
    if v.is_undefined() { Ok(None) } else { to_u32(cx, rt, v).map(Some) }
}

/// Valor de un atributo que admite unas palabras; otra se ignora con un aviso.
fn known<T: Copy>(cx: &Cx, value: Option<&str>, name: &str, words: &[(&str, T)]) -> Option<T> {
    let value = value?;
    let found = words.iter().find(|w| w.0 == value).map(|w| w.1);
    if found.is_none() {
        cx.console(ConsoleLevel::Warn, &format!("Ignoring unknown {name} value"));
    }
    found
}

const REQUIREMENTS: &[(&str, Requirement)] =
    &[("required", Requirement::Required), ("preferred", Requirement::Preferred), ("discouraged", Requirement::Discouraged)];

const TRANSPORT_NAMES: &[(&str, u32)] =
    &[("usb", 0x1), ("nfc", 0x2), ("ble", 0x4), ("internal", 0x10), ("hybrid", 0x20), ("cable", 0x20), ("smart-card", 0x40)];

fn descriptors(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, dict: &str, at: &str) -> Res<Vec<Descriptor>> {
    let v = dict_get(cx, rt, o, name)?;
    let mut out = Vec::new();
    if v.is_undefined() {
        return Ok(out);
    }
    let here = reading(at, name, dict);
    const DICT: &str = "PublicKeyCredentialDescriptor";
    for item in sequence(cx, rt, v, &here)? {
        let item = dictionary(cx, rt, item, &here, DICT)?;
        let (id, at_id) = required(cx, rt, item, "id", DICT, &here)?;
        let id = buffer(cx, rt, id, &at_id)?;
        let list = dict_get(cx, rt, item, "transports")?;
        let mut transports = TRANSPORTS;
        if !list.is_undefined() {
            let at_list = reading(&here, "transports", DICT);
            let names = sequence(cx, rt, list, &at_list)?;
            if !names.is_empty() {
                transports = 0;
                for n in names {
                    let n = to_str(cx, rt, n)?;
                    transports |= TRANSPORT_NAMES.iter().find(|t| t.0 == n).map_or(0, |t| t.1);
                }
            }
        }
        let (kind, _) = required(cx, rt, item, "type", DICT, &here)?;
        // Los tipos que no se conocen se descartan.
        if to_str(cx, rt, kind)? == "public-key" {
            out.push(Descriptor { id, transports });
        }
    }
    Ok(out)
}

fn extensions(cx: &Cx, rt: &mut Runtime, o: Value, dict: &str, at: &str) -> Res<Extensions> {
    let v = dict_get(cx, rt, o, "extensions")?;
    let v = dictionary(cx, rt, v, &reading(at, "extensions", dict), "AuthenticationExtensionsClientInputs")?;
    let here = reading(at, "extensions", dict);
    const INPUTS: &str = "AuthenticationExtensionsClientInputs";
    let appid = optional_string(cx, rt, v, "appid")?.is_some();
    // Se lee para convertirlo como Chrome; esa extension no se atiende.
    optional_string(cx, rt, v, "appidExclude")?;
    let blob = dict_get(cx, rt, v, "credBlob")?;
    let cred_blob = !blob.is_undefined();
    if cred_blob {
        buffer(cx, rt, blob, &reading(&here, "credBlob", INPUTS))?;
    }
    let cred_props = flag(cx, rt, v, "credProps")?;
    let get_cred_blob = flag(cx, rt, v, "getCredBlob")?;
    let hmac_create_secret = flag(cx, rt, v, "hmacCreateSecret")?;
    let large_blob = large_blob(cx, rt, v, &here)?;
    let payment = dict_get(cx, rt, v, "payment")?;
    let payment = !payment.is_undefined();
    let prf = prf(cx, rt, v, &here)?;
    Ok(Extensions { appid, cred_blob, cred_props, get_cred_blob, hmac_create_secret, large_blob, payment, prf })
}

fn flag(cx: &Cx, rt: &mut Runtime, o: Value, name: &str) -> Res<bool> {
    let v = dict_get(cx, rt, o, name)?;
    Ok(rt.to_boolean(v))
}

fn large_blob(cx: &Cx, rt: &mut Runtime, o: Value, at: &str) -> Res<Option<LargeBlob>> {
    const DICT: &str = "AuthenticationExtensionsLargeBlobInputs";
    let v = dict_get(cx, rt, o, "largeBlob")?;
    if v.is_undefined() {
        return Ok(None);
    }
    let here = reading(at, "largeBlob", "AuthenticationExtensionsClientInputs");
    let v = dictionary(cx, rt, v, &here, DICT)?;
    let read = dict_get(cx, rt, v, "read")?;
    let read = (!read.is_undefined()).then(|| rt.to_boolean(read));
    let support = optional_string(cx, rt, v, "support")?;
    let write = dict_get(cx, rt, v, "write")?;
    let write = match write.is_undefined() {
        true => None,
        false => Some(buffer(cx, rt, write, &reading(&here, "write", DICT))?.len()),
    };
    Ok(Some(LargeBlob { read, support, write }))
}

/// `AuthenticationExtensionsPRFValues`.
fn prf_values(cx: &Cx, rt: &mut Runtime, v: Value, at: &str) -> Res<()> {
    const DICT: &str = "AuthenticationExtensionsPRFValues";
    let v = dictionary(cx, rt, v, at, DICT)?;
    let (first, here) = required(cx, rt, v, "first", DICT, at)?;
    buffer(cx, rt, first, &here)?;
    let second = dict_get(cx, rt, v, "second")?;
    if !second.is_undefined() {
        buffer(cx, rt, second, &reading(at, "second", DICT))?;
    }
    Ok(())
}

fn prf(cx: &Cx, rt: &mut Runtime, o: Value, at: &str) -> Res<Option<Prf>> {
    const DICT: &str = "AuthenticationExtensionsPRFInputs";
    let v = dict_get(cx, rt, o, "prf")?;
    if v.is_undefined() {
        return Ok(None);
    }
    let here = reading(at, "prf", "AuthenticationExtensionsClientInputs");
    let v = dictionary(cx, rt, v, &here, DICT)?;
    let eval = dict_get(cx, rt, v, "eval")?;
    if !eval.is_undefined() {
        prf_values(cx, rt, eval, &reading(&here, "eval", DICT))?;
    }
    let record = dict_get(cx, rt, v, "evalByCredential")?;
    if record.is_undefined() {
        return Ok(Some(Prf::default()));
    }
    let at = reading(&here, "evalByCredential", DICT);
    if !record.is_object() {
        return Err(cx.type_error(rt, &format!("{at}The provided value is not an object.")));
    }
    let keys = rt.own_property_names(record).map_err(|e| cx.jerr(e))?;
    if keys.len() > MAX_SEQUENCE {
        return Err(cx.range_error(rt, "Sequence too long"));
    }
    for key in &keys {
        let value = dict_get(cx, rt, record, key)?;
        prf_values(cx, rt, value, &at)?;
    }
    Ok(Some(Prf { by_credential: Some(keys) }))
}

/// `hints`: se comprueba que es una secuencia; no cambia nada.
fn hints(cx: &Cx, rt: &mut Runtime, o: Value, dict: &str, at: &str) -> Res<()> {
    let v = dict_get(cx, rt, o, "hints")?;
    if !v.is_undefined() {
        for h in sequence(cx, rt, v, &reading(at, "hints", dict))? {
            to_str(cx, rt, h)?;
        }
    }
    Ok(())
}

/// `PublicKeyCredentialCreationOptions`.
pub(crate) fn creation(cx: &Cx, rt: &mut Runtime, o: Value, at: &str) -> Res<Creation> {
    const DICT: &str = "PublicKeyCredentialCreationOptions";
    let attestation = optional_string(cx, rt, o, "attestation")?;
    let selection = dict_get(cx, rt, o, "authenticatorSelection")?;
    let selection = dictionary(cx, rt, selection, &reading(at, "authenticatorSelection", DICT), "AuthenticatorSelectionCriteria")?;
    let attachment = optional_string(cx, rt, selection, "authenticatorAttachment")?;
    let require = dict_get(cx, rt, selection, "requireResidentKey")?;
    let require = rt.to_boolean(require);
    let resident = optional_string(cx, rt, selection, "residentKey")?;
    let verification = optional_string(cx, rt, selection, "userVerification")?;

    let (challenge, here) = required(cx, rt, o, "challenge", DICT, at)?;
    let challenge = buffer(cx, rt, challenge, &here)?;
    let exclude = descriptors(cx, rt, o, "excludeCredentials", DICT, at)?;
    let extensions = extensions(cx, rt, o, DICT, at)?;
    hints(cx, rt, o, DICT, at)?;

    let (params, here) = required(cx, rt, o, "pubKeyCredParams", DICT, at)?;
    let params = sequence(cx, rt, params, &here)?;
    let empty = params.is_empty();
    let mut algorithms = Vec::new();
    for p in params {
        const PARAMS: &str = "PublicKeyCredentialParameters";
        let p = dictionary(cx, rt, p, &here, PARAMS)?;
        let (alg, _) = required(cx, rt, p, "alg", PARAMS, &here)?;
        let alg = to_i32(cx, rt, alg)?;
        let (kind, _) = required(cx, rt, p, "type", PARAMS, &here)?;
        if to_str(cx, rt, kind)? == "public-key" && !algorithms.contains(&alg) {
            algorithms.push(alg);
        }
    }
    let algorithms = match (empty, algorithms.is_empty()) {
        // Sin ninguno, los dos por defecto; solo de tipos desconocidos, no hay con que seguir.
        (true, _) => Some(vec![crate::cose::ES256, crate::cose::RS256]),
        (false, true) => None,
        (false, false) => Some(algorithms),
    };
    if let Some(a) = &algorithms
        && !(a.contains(&crate::cose::ES256) && a.contains(&crate::cose::RS256))
    {
        cx.console(
            ConsoleLevel::Warn,
            "publicKey.pubKeyCredParams is missing at least one of the default algorithm identifiers: ES256 and RS256. This can result in registration \
             failures on incompatible authenticators. See https://chromium.googlesource.com/chromium/src/+/main/content/browser/webauth/pub_key_cred_params.md \
             for details",
        );
    }

    let (rp, here) = required(cx, rt, o, "rp", DICT, at)?;
    let rp = dictionary(cx, rt, rp, &here, "PublicKeyCredentialRpEntity")?;
    let (rp_name, _) = required(cx, rt, rp, "name", "PublicKeyCredentialRpEntity", &here)?;
    let rp_name = to_str(cx, rt, rp_name)?;
    let rp_id = optional_string(cx, rt, rp, "id")?;
    let timeout = optional_u32(cx, rt, o, "timeout")?;

    let (user, here) = required(cx, rt, o, "user", DICT, at)?;
    const USER: &str = "PublicKeyCredentialUserEntity";
    let user = dictionary(cx, rt, user, &here, USER)?;
    let (user_name, _) = required(cx, rt, user, "name", USER, &here)?;
    let user_name = to_str(cx, rt, user_name)?;
    let (display, _) = required(cx, rt, user, "displayName", USER, &here)?;
    let user_display_name = to_str(cx, rt, display)?;
    let (id, at_id) = required(cx, rt, user, "id", USER, &here)?;
    let user_id = buffer(cx, rt, id, &at_id)?;

    let attestation = known(
        cx,
        attestation.as_deref(),
        "publicKey.attestation",
        &[("none", Conveyance::None), ("indirect", Conveyance::Indirect), ("direct", Conveyance::Direct), ("enterprise", Conveyance::Direct)],
    );
    let attachment = known(
        cx,
        attachment.as_deref(),
        "publicKey.authenticatorSelection.authenticatorAttachment",
        &[("platform", Attachment::Platform), ("cross-platform", Attachment::CrossPlatform)],
    );
    let resident = known(cx, resident.as_deref(), "publicKey.authenticatorSelection.residentKey", REQUIREMENTS);
    let verification = known(cx, verification.as_deref(), "publicKey.authenticatorSelection.userVerification", REQUIREMENTS);
    Ok(Creation {
        attestation: attestation.unwrap_or(Conveyance::None),
        attachment: attachment.unwrap_or(Attachment::Any),
        resident_key: resident.unwrap_or(if require { Requirement::Required } else { Requirement::Discouraged }),
        user_verification: verification.unwrap_or(Requirement::Preferred),
        challenge,
        exclude,
        extensions,
        algorithms,
        rp_id,
        rp_name,
        timeout,
        user_id,
        user_name,
        user_display_name,
    })
}

/// `PublicKeyCredentialRequestOptions`.
pub(crate) fn assertion(cx: &Cx, rt: &mut Runtime, o: Value, at: &str) -> Res<Assertion> {
    const DICT: &str = "PublicKeyCredentialRequestOptions";
    let allow = descriptors(cx, rt, o, "allowCredentials", DICT, at)?;
    let (challenge, here) = required(cx, rt, o, "challenge", DICT, at)?;
    let challenge = buffer(cx, rt, challenge, &here)?;
    let extensions = extensions(cx, rt, o, DICT, at)?;
    hints(cx, rt, o, DICT, at)?;
    let rp_id = optional_string(cx, rt, o, "rpId")?;
    let timeout = optional_u32(cx, rt, o, "timeout")?;
    let verification = optional_string(cx, rt, o, "userVerification")?;
    let verification = known(cx, verification.as_deref(), "publicKey.userVerification", REQUIREMENTS);
    Ok(Assertion { allow, challenge, extensions, rp_id, timeout, user_verification: verification.unwrap_or(Requirement::Preferred) })
}
