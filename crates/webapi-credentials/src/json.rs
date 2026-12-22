//! La forma JSON de las credenciales: `toJSON()`, `parseCreationOptionsFromJSON()`,
//! `parseRequestOptionsFromJSON()` y los objetos sueltos que se devuelven a la pagina.

use crate::convert::{dictionary, reading};
use crate::{Response, Results, attachment_value, stored, transport_names, with_credential, with_response};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{array, dict_get, list_from, sv, to_i32, to_str, to_u32};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::exc::dom_err;

/// Elementos que se admiten al recorrer una secuencia.
const MAX_SEQUENCE: usize = 4096;

fn set(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, v: Value) -> Res<()> {
    rt.define_property(o, name, v, true).map_err(|e| cx.jerr(e))
}

fn set_str(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, v: &str) -> Res<()> {
    let v = sv(rt, v)?;
    set(cx, rt, o, name, v)
}

/// `getClientCapabilities()`: dice la verdad de este navegador; lo que no se sabe no aparece.
pub(crate) fn capabilities(cx: &Cx, rt: &mut Runtime, platform: bool) -> HostResult {
    let o = rt.object();
    // En orden alfabetico, como en el estandar.
    let list: [(&str, Option<bool>); 21] = [
        ("conditionalCreate", Some(false)),
        ("conditionalGet", Some(false)),
        ("extension:appid", Some(false)),
        ("extension:appidExclude", Some(false)),
        ("extension:credBlob", Some(false)),
        ("extension:credProps", Some(true)),
        ("extension:credentialProtectionPolicy", Some(false)),
        ("extension:enforceCredentialProtectionPolicy", Some(false)),
        ("extension:getCredBlob", Some(false)),
        ("extension:hmacCreateSecret", Some(false)),
        ("extension:largeBlob", Some(false)),
        ("extension:minPinLength", Some(false)),
        ("extension:payment", Some(false)),
        ("extension:prf", Some(false)),
        ("immediateGet", Some(false)),
        ("passkeyPlatformAuthenticator", platform.then_some(true)),
        ("relatedOrigins", Some(false)),
        ("signalAllAcceptedCredentials", Some(false)),
        ("signalCurrentUserDetails", Some(false)),
        ("signalUnknownCredential", Some(false)),
        ("userVerifyingPlatformAuthenticator", Some(platform)),
    ];
    for (name, value) in list {
        if let Some(v) = value {
            set(cx, rt, o, name, Value::boolean(v))?;
        }
    }
    Ok(o)
}

/// `getClientExtensionResults()`: un objeto nuevo cada vez, con lo que Chrome devuelve de un
/// autenticador que solo sabe `credProps`. `text`: los bufferes van en base64url (`toJSON()`).
pub(crate) fn extension_results(cx: &Cx, rt: &mut Runtime, r: Results, text: bool) -> HostResult {
    let o = rt.object();
    let asked = r.asked;
    if asked.appid && !r.creating {
        set(cx, rt, o, "appid", Value::FALSE)?;
    }
    if asked.cred_blob && r.creating {
        set(cx, rt, o, "credBlob", Value::FALSE)?;
    }
    if asked.cred_props && r.creating {
        let props = rt.object();
        set(cx, rt, o, "credProps", props)?;
        if let Some(rk) = r.resident_key {
            set(cx, rt, props, "rk", Value::boolean(rk))?;
        }
    }
    if asked.get_cred_blob && !r.creating {
        let empty = match text {
            true => sv(rt, "")?,
            false => rt.array_buffer(&[]).map_err(|e| cx.jerr(e))?,
        };
        set(cx, rt, o, "getCredBlob", empty)?;
    }
    if asked.hmac_create_secret && r.creating {
        set(cx, rt, o, "hmacCreateSecret", Value::FALSE)?;
    }
    if let Some(write) = asked.large_blob {
        let blob = rt.object();
        set(cx, rt, o, "largeBlob", blob)?;
        if r.creating {
            set(cx, rt, blob, "supported", Value::FALSE)?;
        } else if write {
            set(cx, rt, blob, "written", Value::FALSE)?;
        }
    }
    if asked.prf {
        let prf = rt.object();
        set(cx, rt, o, "prf", prf)?;
        if r.creating {
            set(cx, rt, prf, "enabled", Value::FALSE)?;
        }
    }
    Ok(o)
}

pub(crate) fn transports(rt: &mut Runtime, bits: u32) -> HostResult {
    let mut names = Vec::new();
    for n in transport_names(bits) {
        names.push(sv(rt, n)?);
    }
    array(rt, &names)
}

/// Un buffer guardado en `o`, como base64url.
fn encoded(cx: &Cx, rt: &mut Runtime, o: Value, key: &str) -> Res<Value> {
    let buffer = stored(cx, rt, o, key)?;
    let text = rt.buffer_bytes(buffer).map(|b| rsm_codec::base64::encode_url(b, false)).unwrap_or_default();
    sv(rt, &text)
}

fn copy(cx: &Cx, rt: &mut Runtime, from: Value, to: Value, keys: &[&str]) -> Res<()> {
    for key in keys {
        let v = encoded(cx, rt, from, key)?;
        set(cx, rt, to, key, v)?;
    }
    Ok(())
}

/// `PublicKeyCredential.toJSON()`.
pub(crate) fn credential(cx: &Cx, rt: &mut Runtime, this: Value) -> HostResult {
    let (id, attachment, results) = with_credential(cx, rt, this, |c| (c.id.clone(), c.attachment, c.results))?;
    let response = stored(cx, rt, this, "response")?;
    let kind = with_response(cx, rt, response, |r| match r {
        Response::Attestation { transports, key } => Some(Some((*transports, key.clone()))),
        Response::Assertion => Some(None),
    })?;
    let out = rt.object();
    set_str(cx, rt, out, "id", &id)?;
    let raw = encoded(cx, rt, this, "rawId")?;
    set(cx, rt, out, "rawId", raw)?;
    let json = rt.object();
    set(cx, rt, out, "response", json)?;
    match kind {
        Some((bits, key)) => {
            copy(cx, rt, response, json, &["clientDataJSON", "authenticatorData"])?;
            let names = transports(rt, bits)?;
            set(cx, rt, json, "transports", names)?;
            if key.as_ref().is_some_and(|k| k.spki.is_some()) {
                copy(cx, rt, response, json, &["publicKey"])?;
            }
            set(cx, rt, json, "publicKeyAlgorithm", Value::number(f64::from(key.map_or(0, |k| k.alg))))?;
            copy(cx, rt, response, json, &["attestationObject"])?;
        }
        None => {
            copy(cx, rt, response, json, &["clientDataJSON", "authenticatorData", "signature"])?;
            if !stored(cx, rt, response, "userHandle")?.is_null() {
                copy(cx, rt, response, json, &["userHandle"])?;
            }
        }
    }
    if attachment.is_some() {
        let a = attachment_value(rt, attachment)?;
        if !a.is_null() {
            set(cx, rt, out, "authenticatorAttachment", a)?;
        }
    }
    let results = extension_results(cx, rt, results, true)?;
    set(cx, rt, out, "clientExtensionResults", results)?;
    set_str(cx, rt, out, "type", "public-key")?;
    Ok(out)
}

// ---- de JSON a opciones ----

/// Lectura de un diccionario JSON hacia el objeto que se devuelve.
struct Parse<'a> {
    cx: &'a Cx,
    /// Prefijo de los errores del diccionario en curso.
    at: String,
    dict: &'static str,
    from: Value,
    to: Value,
}

impl Parse<'_> {
    fn get(&self, rt: &mut Runtime, name: &str) -> Res<Value> {
        dict_get(self.cx, rt, self.from, name)
    }

    fn required(&self, rt: &mut Runtime, name: &str) -> Res<Value> {
        let v = self.get(rt, name)?;
        if v.is_undefined() {
            let here = reading(&self.at, name, self.dict);
            return Err(self.cx.type_error(rt, &format!("{here}Required member is undefined.")));
        }
        Ok(v)
    }

    fn put(&self, rt: &mut Runtime, name: &str, v: Value) -> Res<()> {
        set(self.cx, rt, self.to, name, v)
    }

    /// Cadena opcional, con su valor por defecto si lo tiene.
    fn string(&self, rt: &mut Runtime, name: &str, default: Option<&str>) -> Res<()> {
        let v = self.get(rt, name)?;
        let text = if v.is_undefined() { default.map(str::to_string) } else { Some(to_str(self.cx, rt, v)?) };
        if let Some(t) = text {
            set_str(self.cx, rt, self.to, name, &t)?;
        }
        Ok(())
    }

    fn required_string(&self, rt: &mut Runtime, name: &str) -> Res<String> {
        let v = self.required(rt, name)?;
        to_str(self.cx, rt, v)
    }

    fn number(&self, rt: &mut Runtime, name: &str) -> Res<()> {
        let v = self.get(rt, name)?;
        if !v.is_undefined() {
            let n = to_u32(self.cx, rt, v)?;
            self.put(rt, name, Value::number(f64::from(n)))?;
        }
        Ok(())
    }

    fn items(&self, rt: &mut Runtime, name: &str, v: Value) -> Res<Vec<Value>> {
        if !v.is_object() {
            let here = reading(&self.at, name, self.dict);
            return Err(self.cx.type_error(rt, &format!("{here}The provided value cannot be converted to a sequence.")));
        }
        list_from(self.cx, rt, v, MAX_SEQUENCE)
    }

    /// El diccionario anidado en `name`, que se convierte en otro objeto.
    fn child(&self, rt: &mut Runtime, name: &str, dict: &'static str, v: Value) -> Res<Parse<'_>> {
        let at = reading(&self.at, name, self.dict);
        let from = dictionary(self.cx, rt, v, &at, dict)?;
        Ok(Parse { cx: self.cx, at, dict, from, to: rt.object() })
    }

    /// Lista de cadenas; `default_empty`: aparece vacia si falta.
    fn strings(&self, rt: &mut Runtime, name: &str, default_empty: bool) -> Res<()> {
        let v = self.get(rt, name)?;
        let mut out = Vec::new();
        if !v.is_undefined() {
            for item in self.items(rt, name, v)? {
                let s = to_str(self.cx, rt, item)?;
                out.push(sv(rt, &s)?);
            }
        } else if !default_empty {
            return Ok(());
        }
        let list = array(rt, &out)?;
        self.put(rt, name, list)
    }

    /// Decodifica `text` (base64url sin relleno) como `ArrayBuffer`.
    fn decode(&self, rt: &mut Runtime, text: &str, where_: &str) -> Res<Value> {
        let decoded = (!text.contains('=')).then(|| rsm_codec::base64::decode_url(text.as_bytes())).flatten();
        match decoded {
            Some(b) => Ok(rt.array_buffer_from_vec(b).map_err(|e| self.cx.jerr(e))?),
            None => Err(dom_err(self.cx, rt, "EncodingError", where_)),
        }
    }

    /// `excludeCredentials` o `allowCredentials`: primero se leen todas las entradas.
    fn descriptors(&self, rt: &mut Runtime, name: &str) -> Res<Vec<(Value, String)>> {
        let v = self.get(rt, name)?;
        let mut out = Vec::new();
        if v.is_undefined() {
            return Ok(out);
        }
        for item in self.items(rt, name, v)? {
            let d = self.child(rt, name, "PublicKeyCredentialDescriptorJSON", item)?;
            let id = d.required_string(rt, "id")?;
            d.put(rt, "id", Value::UNDEFINED)?;
            d.strings(rt, "transports", false)?;
            let kind = d.required_string(rt, "type")?;
            set_str(self.cx, rt, d.to, "type", &kind)?;
            out.push((d.to, id));
        }
        Ok(out)
    }

    /// Decodifica los identificadores leidos y pone la lista.
    fn put_descriptors(&self, rt: &mut Runtime, name: &str, list: Vec<(Value, String)>, before: &str) -> Res<()> {
        let mut out = Vec::new();
        for (entry, id) in list {
            let message = format!("{before}'{name}' contains PublicKeyCredentialDescriptorJSON with invalid base64url data in 'id'");
            let id = self.decode(rt, &id, &message)?;
            set(self.cx, rt, entry, "id", id)?;
            out.push(entry);
        }
        let list = array(rt, &out)?;
        self.put(rt, name, list)
    }

    fn extensions(&self, rt: &mut Runtime) -> Res<()> {
        let v = self.get(rt, "extensions")?;
        if v.is_undefined() {
            return Ok(());
        }
        let e = self.child(rt, "extensions", "AuthenticationExtensionsClientInputsJSON", v)?;
        e.string(rt, "appid", None)?;
        e.string(rt, "appidExclude", None)?;
        let cred_props = e.get(rt, "credProps")?;
        if !cred_props.is_undefined() {
            let on = rt.to_boolean(cred_props);
            e.put(rt, "credProps", Value::boolean(on))?;
        }
        self.put(rt, "extensions", e.to)
    }
}

fn start<'a>(cx: &'a Cx, rt: &mut Runtime, call: &CallInfo, method: &str, dict: &'static str) -> Res<Parse<'a>> {
    let at = format!("Failed to execute '{method}' on 'PublicKeyCredential': ");
    if call.args.is_empty() {
        return Err(cx.type_error(rt, &format!("{at}1 argument required, but only 0 present.")));
    }
    let from = dictionary(cx, rt, call.arg(0), &at, dict)?;
    Ok(Parse { cx, at, dict, from, to: rt.object() })
}

pub(crate) fn parse_creation(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = start(cx, rt, call, "parseCreationOptionsFromJSON", "PublicKeyCredentialCreationOptionsJSON")?;
    p.string(rt, "attestation", Some("none"))?;
    let selection = p.get(rt, "authenticatorSelection")?;
    if !selection.is_undefined() {
        let s = p.child(rt, "authenticatorSelection", "AuthenticatorSelectionCriteria", selection)?;
        s.string(rt, "authenticatorAttachment", None)?;
        let require = s.get(rt, "requireResidentKey")?;
        let require = rt.to_boolean(require);
        s.put(rt, "requireResidentKey", Value::boolean(require))?;
        s.string(rt, "residentKey", None)?;
        s.string(rt, "userVerification", Some("preferred"))?;
        p.put(rt, "authenticatorSelection", s.to)?;
    }
    // Lo que se decodifica al final reserva aqui su sitio: las claves quedan en orden.
    let challenge = p.required_string(rt, "challenge")?;
    p.put(rt, "challenge", Value::UNDEFINED)?;
    let exclude = p.descriptors(rt, "excludeCredentials")?;
    p.put(rt, "excludeCredentials", Value::UNDEFINED)?;
    p.extensions(rt)?;
    p.strings(rt, "hints", true)?;

    let params = p.required(rt, "pubKeyCredParams")?;
    let mut out = Vec::new();
    for item in p.items(rt, "pubKeyCredParams", params)? {
        let k = p.child(rt, "pubKeyCredParams", "PublicKeyCredentialParameters", item)?;
        let alg = k.required(rt, "alg")?;
        let alg = to_i32(cx, rt, alg)?;
        k.put(rt, "alg", Value::number(f64::from(alg)))?;
        let kind = k.required_string(rt, "type")?;
        set_str(cx, rt, k.to, "type", &kind)?;
        out.push(k.to);
    }
    let params = array(rt, &out)?;
    p.put(rt, "pubKeyCredParams", params)?;

    let rp = p.required(rt, "rp")?;
    let rp = p.child(rt, "rp", "PublicKeyCredentialRpEntity", rp)?;
    rp.string(rt, "id", None)?;
    let rp_name = rp.required_string(rt, "name")?;
    set_str(cx, rt, rp.to, "name", &rp_name)?;
    p.put(rt, "rp", rp.to)?;
    p.number(rt, "timeout")?;

    let user = p.required(rt, "user")?;
    let user = p.child(rt, "user", "PublicKeyCredentialUserEntityJSON", user)?;
    let display = user.required_string(rt, "displayName")?;
    set_str(cx, rt, user.to, "displayName", &display)?;
    let user_id = user.required_string(rt, "id")?;
    user.put(rt, "id", Value::UNDEFINED)?;
    let name = user.required_string(rt, "name")?;
    set_str(cx, rt, user.to, "name", &name)?;

    // Lo codificado, despues de leerlo todo y en el orden de Chrome.
    let before = p.at.clone();
    let id = p.decode(rt, &user_id, &format!("{before}'user.id' contains invalid base64url data"))?;
    set(cx, rt, user.to, "id", id)?;
    p.put(rt, "user", user.to)?;
    let challenge = p.decode(rt, &challenge, &format!("{before}'challenge' contains invalid base64url data"))?;
    p.put(rt, "challenge", challenge)?;
    p.put_descriptors(rt, "excludeCredentials", exclude, &before)?;
    Ok(p.to)
}

pub(crate) fn parse_request(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = start(cx, rt, call, "parseRequestOptionsFromJSON", "PublicKeyCredentialRequestOptionsJSON")?;
    let allow = p.descriptors(rt, "allowCredentials")?;
    p.put(rt, "allowCredentials", Value::UNDEFINED)?;
    let challenge = p.required_string(rt, "challenge")?;
    p.put(rt, "challenge", Value::UNDEFINED)?;
    p.extensions(rt)?;
    p.strings(rt, "hints", true)?;
    p.string(rt, "rpId", None)?;
    p.number(rt, "timeout")?;
    p.string(rt, "userVerification", Some("preferred"))?;
    let before = p.at.clone();
    let challenge = p.decode(rt, &challenge, &format!("{before}'challenge' contains invalid base64url data"))?;
    p.put(rt, "challenge", challenge)?;
    p.put_descriptors(rt, "allowCredentials", allow, &before)?;
    Ok(p.to)
}
