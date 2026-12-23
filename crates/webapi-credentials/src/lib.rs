//! Claves de acceso para scripts, como en Chrome: `navigator.credentials` (`create`, `get`,
//! `store`, `preventSilentAccess`), `PublicKeyCredential` y sus respuestas. Solo en ventanas
//! seguras y si el integrador ofrece claves de acceso (`Host::passkeys`).
//!
//! La pagina solo dice el reto y las opciones (`Host::credentials_send`); el navegador pone el
//! origen y el `clientDataJSON`, decide quien puede pedirlas y habla con el autenticador. La
//! respuesta llega con [`receive`].
//!
//! No soportado: contrasenas y credenciales federadas, la mediacion condicional y la inmediata,
//! los metodos `signal*` y las extensiones salvo `credProps` (las demas se comprueban como en
//! Chrome y se contestan como con un autenticador que no las admite). En el documento en blanco
//! de un marco las peticiones se rechazan.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod convert;
pub mod cose;
mod json;

use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::eventloop::{Algo, add_algo, is_signal, queue_task, signal_aborted};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::credentials::{
    Assertion, Attachment, Attestation, CreateRequest, CredentialsError, CredentialsEvent, CredentialsOp, Descriptor, GetRequest,
};
use std::rc::Rc;

/// Peticiones sin contestar a la vez.
const MAX_PENDING: usize = 64;
/// Lo que admite el navegador (ver `rsm-protocol`, que no se enlaza desde aqui).
const MAX_BUFFER: usize = 64 << 10;
const MAX_USER_ID: usize = 64;
const MAX_DESCRIPTORS: usize = 64;
const MAX_CREDENTIAL_ID: usize = 4096;
const MAX_NAME: usize = 1024;
const MAX_RP_ID: usize = 253;
const MAX_ALGORITHMS: usize = 64;
/// Lo que se puede escribir con `largeBlob` (como Chrome).
const MAX_LARGE_BLOB: usize = 2048;

#[derive(Default)]
struct State {
    last: u32,
    pending: Vec<Pending>,
}

struct Pending {
    id: u32,
    promise: Rooted,
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    Create(Asked),
    Get(Asked),
    /// `isUserVerifyingPlatformAuthenticatorAvailable()`.
    Available,
    /// `getClientCapabilities()`.
    Capabilities,
}

/// Extensiones pedidas, que deciden lo que devuelve `getClientExtensionResults()`.
#[derive(Clone, Copy, Default)]
struct Asked {
    appid: bool,
    cred_blob: bool,
    cred_props: bool,
    get_cred_blob: bool,
    hmac_create_secret: bool,
    /// `largeBlob`, y si queria escribir.
    large_blob: Option<bool>,
    prf: bool,
}

impl Asked {
    fn of(e: &convert::Extensions) -> Asked {
        Asked {
            appid: e.appid,
            cred_blob: e.cred_blob,
            cred_props: e.cred_props,
            get_cred_blob: e.get_cred_blob,
            hmac_create_secret: e.hmac_create_secret,
            large_blob: e.large_blob.as_ref().map(|b| b.write.is_some()),
            prf: e.prf.is_some(),
        }
    }
}

/// Lo pedido y, de un alta, lo que dijo el autenticador sobre `credProps`.
#[derive(Clone, Copy)]
struct Results {
    asked: Asked,
    creating: bool,
    resident_key: Option<bool>,
}

/// Datos de un `PublicKeyCredential`; sus bufferes y su respuesta estan en el propio objeto.
struct Credential {
    id: String,
    attachment: Option<Attachment>,
    results: Results,
}

/// Datos de una respuesta.
enum Response {
    Attestation { transports: u32, key: Option<cose::PublicKey> },
    Assertion,
}

fn state<R>(cx: &Cx, f: impl FnOnce(&mut State) -> R) -> R {
    let mut slot = cx.credentials.borrow_mut();
    let any = slot.get_or_insert_with(|| Box::new(State::default()));
    match any.downcast_mut::<State>() {
        Some(s) => f(s),
        None => f(&mut State::default()),
    }
}

fn take(cx: &Cx, id: u32) -> Option<Pending> {
    state(cx, |s| {
        let at = s.pending.iter().position(|p| p.id == id)?;
        Some(s.pending.remove(at))
    })
}

fn not_allowed(cx: &Cx, rt: &mut Runtime) -> Value {
    failure(cx, rt, CredentialsError::NotAllowed)
}

/// La excepcion de Chrome de cada rechazo.
fn failure(cx: &Cx, rt: &mut Runtime, e: CredentialsError) -> Value {
    use CredentialsError as E;
    let (name, message) = match e {
        E::NotAllowed => {
            ("NotAllowedError", "The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.")
        }
        E::Pending => ("OperationError", "A request is already pending."),
        E::Excluded => (
            "InvalidStateError",
            "The user attempted to register an authenticator that contains one of the credentials already registered with the relying party.",
        ),
        E::InvalidDomain => ("SecurityError", "This is an invalid domain."),
        E::BadRelyingPartyId => ("SecurityError", "The relying party ID is not a registrable domain suffix of, nor equal to the current domain."),
        E::InsecureProtocol => (
            "SecurityError",
            "Public-key credentials are only available to HTTPS origins with valid certificates, HTTP origins that fall under 'localhost', or pages served \
             from an extension. See https://chromium.googlesource.com/chromium/src/+/main/content/browser/webauth/origins.md for details",
        ),
        E::OpaqueOrigin => ("NotAllowedError", "The current origin is an opaque origin and hence not allowed to access 'PublicKeyCredential' objects."),
        E::NotFocused => ("NotAllowedError", "The operation is not allowed at this time because the page does not have focus."),
        E::PolicyBlocked => (
            "NotAllowedError",
            "The 'publickey-credentials' feature is not enabled in this document. Permissions Policy may be used to delegate Web Authentication capabilities to cross-origin child frames.",
        ),
        E::ActivationRequired => ("NotAllowedError", "A user activation is required to create a credential in a cross-origin iframe."),
        E::Unknown => ("NotReadableError", "An unknown error occurred while talking to the credential manager."),
    };
    dom_err(cx, rt, name, message)
}

/// El rechazo por politica de permisos nombra la funcion que falta.
fn policy_failure(cx: &Cx, rt: &mut Runtime, create: bool) -> Value {
    let feature = if create { "publickey-credentials-create" } else { "publickey-credentials-get" };
    let message = format!(
        "The '{feature}' feature is not enabled in this document. Permissions Policy may be used to delegate Web Authentication capabilities to cross-origin \
         child frames."
    );
    dom_err(cx, rt, "NotAllowedError", &message)
}

/// Las funciones que devuelven promesa no lanzan: rechazan.
fn settle(cx: &Cx, rt: &mut Runtime, r: Res<Value>) -> HostResult {
    let p = rt.create_promise();
    match r {
        Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

/// Promesa que contestara el navegador.
fn ask(cx: &Cx, rt: &mut Runtime, what: What, op: impl FnOnce(u32) -> CredentialsOp) -> Res<(u32, Value)> {
    if state(cx, |s| s.pending.len()) >= MAX_PENDING {
        return Err(failure(cx, rt, CredentialsError::Pending));
    }
    let promise = rt.create_promise();
    let rooted = rt.root(promise);
    let id = state(cx, |s| {
        s.last = s.last.wrapping_add(1);
        s.pending.push(Pending { id: s.last, promise: rooted, what });
        s.last
    });
    cx.host().credentials_send(op(id));
    Ok((id, promise))
}

fn blank(cx: &Cx) -> bool {
    rsm_webapi_core::blank::is_blank_frame(cx)
}

fn is_class(cx: &Cx, rt: &Runtime, v: Value, class: &str) -> bool {
    cx.own_data(rt, v).is_some_and(|(c, _)| c == cx.c().get(class))
}

fn illegal(cx: &Cx, rt: &mut Runtime) -> Value {
    cx.type_error(rt, "Illegal invocation")
}

/// Nombres mas largos que lo que admite el navegador se recortan, como hace el autenticador.
fn name(mut s: String) -> String {
    s.retain(|c| c != '\0');
    let mut end = s.len().min(MAX_NAME);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s
}

fn range_error(cx: &Cx, rt: &mut Runtime, message: &str) -> Value {
    dom_err(cx, rt, "RangeError", message)
}

/// Comprueba los tamanos de una lista de credenciales y la pasa a la forma del integrador.
fn listed(cx: &Cx, rt: &mut Runtime, list: Vec<convert::Descriptor>, field: &str) -> Res<Vec<Descriptor>> {
    if list.len() > MAX_DESCRIPTORS {
        return Err(range_error(cx, rt, &format!("The `{field}` attribute exceeds the maximum allowed size (64).")));
    }
    if list.iter().any(|d| d.id.len() > MAX_CREDENTIAL_ID) {
        return Err(range_error(cx, rt, &format!("The `{field}.id` attribute exceeds the maximum allowed size.")));
    }
    Ok(list.into_iter().map(|d| Descriptor { id: d.id, transports: d.transports }).collect())
}

fn challenge_size(cx: &Cx, rt: &mut Runtime, challenge: &[u8]) -> Res<()> {
    if challenge.len() > MAX_BUFFER {
        return Err(range_error(cx, rt, "The `challenge` attribute exceeds the maximum allowed size."));
    }
    Ok(())
}

fn relying_party(cx: &Cx, rt: &mut Runtime, id: &Option<String>) -> Res<()> {
    if id.as_ref().is_some_and(|s| s.len() > MAX_RP_ID || s.chars().any(char::is_control)) {
        return Err(failure(cx, rt, CredentialsError::BadRelyingPartyId));
    }
    Ok(())
}

/// Los miembros de `CredentialRequestOptions` y `CredentialCreationOptions` que se miran.
struct Options {
    federated: bool,
    /// `uiMode: 'immediate'` (solo en `get()`).
    immediate: bool,
    mediation: Option<String>,
    password: bool,
    public_key: Option<Value>,
    signal: Option<Value>,
}

/// La primera parte de la conversion, en el orden de Chrome: el diccionario de fuera. Lo de
/// `publicKey` lo convierte quien llama, con `key` leyendo su contenido.
fn options(cx: &Cx, rt: &mut Runtime, v: Value, at: &str, dict: &str) -> Res<Options> {
    let v = convert::dictionary(cx, rt, v, at, dict)?;
    let federated = dict_get(cx, rt, v, "federated")?;
    let federated = !federated.is_undefined();
    let mediation = dict_get(cx, rt, v, "mediation")?;
    let mediation = if mediation.is_undefined() {
        None
    } else {
        let m = to_str(cx, rt, mediation)?;
        if !matches!(m.as_str(), "silent" | "optional" | "conditional" | "required") {
            let here = convert::reading(at, "mediation", dict);
            return Err(cx.type_error(rt, &format!("{here}The provided value '{m}' is not a valid enum value of type CredentialMediationRequirement.")));
        }
        Some(m)
    };
    let password = dict_get(cx, rt, v, "password")?;
    let password = if password.is_undefined() { false } else { rt.to_boolean(password) };
    let public_key = dict_get(cx, rt, v, "publicKey")?;
    let public_key = (!public_key.is_undefined()).then_some(public_key);
    let signal = dict_get(cx, rt, v, "signal")?;
    let signal = if signal.is_undefined() {
        None
    } else {
        if !is_signal(cx, rt, signal) {
            let here = convert::reading(at, "signal", dict);
            return Err(cx.type_error(rt, &format!("{here}Failed to convert value to 'AbortSignal'.")));
        }
        Some(signal)
    };
    let mut immediate = false;
    if dict == "CredentialRequestOptions" {
        let mode = dict_get(cx, rt, v, "uiMode")?;
        if !mode.is_undefined() {
            let m = to_str(cx, rt, mode)?;
            if !matches!(m.as_str(), "active" | "immediate" | "passive") {
                let here = convert::reading(at, "uiMode", dict);
                return Err(cx.type_error(rt, &format!("{here}The provided value '{m}' is not a valid enum value of type CredentialUiModeRequirement.")));
            }
            immediate = m == "immediate";
        }
    }
    Ok(Options { federated, immediate, mediation, password, public_key, signal })
}

/// Un documento retirado no puede pedir nada.
fn active(cx: &Cx, rt: &mut Runtime, at: &str) -> Res<()> {
    if rsm_webapi_core::blank::is_retired(cx) {
        return Err(dom_err(cx, rt, "InvalidStateError", &format!("{at}Context is detached")));
    }
    Ok(())
}

fn not_supported(cx: &Cx, rt: &mut Runtime, message: &str) -> Value {
    dom_err(cx, rt, "NotSupportedError", message)
}

/// Las extensiones de una firma, como las comprueba Chrome.
fn get_extensions(cx: &Cx, rt: &mut Runtime, e: &convert::Extensions, allow: &[Descriptor]) -> Res<()> {
    if e.cred_props {
        return Err(not_supported(cx, rt, "The 'credProps' extension is only valid when creating a credential"));
    }
    if let Some(blob) = &e.large_blob {
        let message = if blob.support.is_some() {
            Some("The 'largeBlob' extension's 'support' parameter is only valid when creating a credential")
        } else if blob.write.is_some_and(|n| n > MAX_LARGE_BLOB) {
            Some("The 'largeBlob' extension's 'write' parameter exceeds the maximum allowed size (2kb)")
        } else if blob.read == Some(true) && blob.write.is_some() {
            Some("Only one of the 'largeBlob' extension's 'read' and 'write' parameters is allowed at a time")
        } else if blob.write.is_some() && allow.len() != 1 {
            Some("The 'largeBlob' extension's 'write' parameter can only be used with a single credential present on 'allowCredentials'")
        } else {
            None
        };
        if let Some(m) = message {
            return Err(not_supported(cx, rt, m));
        }
    }
    if let Some(keys) = e.prf.as_ref().and_then(|p| p.by_credential.as_ref()) {
        if allow.is_empty() {
            return Err(not_supported(cx, rt, "'prf' extension has 'evalByCredential' with an empty allow list"));
        }
        for key in keys {
            let id = (!key.contains('=')).then(|| rsm_codec::base64::decode_url(key.as_bytes())).flatten();
            let message = match id {
                None => "'prf' extension contains invalid base64url data in 'evalByCredential'",
                Some(id) if id.is_empty() => "'prf' extension contains an empty credential ID in 'evalByCredential'",
                Some(id) if !allow.iter().any(|d| d.id == id) => "'prf' extension contains 'evalByCredential' key that doesn't match any in allowedCredentials",
                Some(_) => continue,
            };
            return Err(dom_err(cx, rt, "SyntaxError", message));
        }
    }
    if e.payment {
        return Err(dom_err(cx, rt, "NotAllowedError", "The 'payment' extension is only valid when creating a credential"));
    }
    Ok(())
}

/// Las de un alta.
fn create_extensions(cx: &Cx, rt: &mut Runtime, e: &convert::Extensions) -> Res<()> {
    if e.appid {
        return Err(not_supported(
            cx,
            rt,
            "The 'appid' extension is only valid when requesting an assertion for a pre-existing credential that was registered using the legacy FIDO U2F API.",
        ));
    }
    let blob = e.large_blob.as_ref();
    if blob.is_some_and(|b| b.read.is_some()) {
        return Err(not_supported(cx, rt, "The 'largeBlob' extension's 'read' parameter is only valid when requesting an assertion"));
    }
    if blob.is_some_and(|b| b.write.is_some()) {
        return Err(not_supported(cx, rt, "The 'largeBlob' extension's 'write' parameter is only valid when requesting an assertion"));
    }
    if e.prf.as_ref().is_some_and(|p| p.by_credential.is_some()) {
        return Err(not_supported(cx, rt, "The 'evalByCredential' field cannot be set when creating a credential."));
    }
    Ok(())
}

/// Rechaza con la razon de la senal si ya esta abortada.
fn not_aborted(cx: &Cx, rt: &mut Runtime, signal: Option<Value>) -> Res<()> {
    match signal {
        Some(s) if signal_aborted(cx, rt, s) => Err(cx.slot_get(rt, s, "reason")?),
        _ => Ok(()),
    }
}

/// Al abortar despues de pedir: se avisa al navegador y la promesa se rechaza ya.
fn watch(cx: &Cx, rt: &mut Runtime, signal: Option<Value>, id: u32) {
    let Some(signal) = signal else { return };
    let rooted = rt.root(signal);
    add_algo(
        cx,
        rt,
        signal,
        Algo::Callback(Box::new(move |cx, rt| {
            let reason = cx.slot_get(rt, rooted.get(rt), "reason")?;
            if let Some(p) = take(cx, id) {
                cx.host().credentials_send(CredentialsOp::Abort { id });
                let promise = p.promise.get(rt);
                rt.reject_promise_with(promise, reason).map_err(|e| cx.jerr(e))?;
            }
            Ok(())
        })),
    );
}

const GET: &str = "Failed to execute 'get' on 'CredentialsContainer': ";
const CREATE: &str = "Failed to execute 'create' on 'CredentialsContainer': ";

fn get_call(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    if !is_class(cx, rt, call.this, "CredentialsContainer") {
        return Err(illegal(cx, rt));
    }
    let o = options(cx, rt, call.arg(0), GET, "CredentialRequestOptions")?;
    let public_key = match o.public_key {
        Some(v) => {
            let at = convert::reading(GET, "publicKey", "CredentialRequestOptions");
            let v = convert::dictionary(cx, rt, v, &at, "PublicKeyCredentialRequestOptions")?;
            Some(convert::assertion(cx, rt, v, &at)?)
        }
        None => None,
    };
    active(cx, rt, GET)?;
    not_aborted(cx, rt, o.signal)?;
    let conditional = o.mediation.as_deref() == Some("conditional");
    if conditional && o.immediate {
        return Err(not_supported(cx, rt, "Immediate uiMode is not compatible with conditional mediation"));
    }
    let Some(k) = public_key else {
        if !o.password && !o.federated {
            return Err(dom_err(cx, rt, "NotSupportedError", "No credential type was specified in the request."));
        }
        if conditional {
            return Err(dom_err(cx, rt, "NotSupportedError", "Conditional mediation is not supported for this credential type"));
        }
        // No se guardan contrasenas ni credenciales federadas: no hay ninguna que dar.
        let p = rt.create_promise();
        rt.fulfill_promise(p, Value::NULL).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    };
    if conditional {
        return Err(dom_err(cx, rt, "NotSupportedError", "Conditional mediation is not supported."));
    }
    challenge_size(cx, rt, &k.challenge)?;
    let allow = listed(cx, rt, k.allow, "allowCredentials")?;
    if o.immediate && !allow.is_empty() {
        return Err(dom_err(cx, rt, "NotAllowedError", "An allowCredentials is not allowed with immediate mediation."));
    }
    get_extensions(cx, rt, &k.extensions, &allow)?;
    relying_party(cx, rt, &k.rp_id)?;
    // La mediacion inmediata solo ofrece lo que ya esta en el equipo sin preguntar, y aqui no se
    // puede saber: se contesta como sin ninguna clave, para que el sitio siga con su formulario.
    if blank(cx) || o.immediate {
        return Err(not_allowed(cx, rt));
    }
    let what = What::Get(Asked::of(&k.extensions));
    let request = Box::new(GetRequest { rp_id: k.rp_id, challenge: k.challenge, timeout_ms: k.timeout, user_verification: k.user_verification, allow });
    let (id, promise) = ask(cx, rt, what, |id| CredentialsOp::Get { id, request })?;
    watch(cx, rt, o.signal, id);
    Ok(promise)
}

fn create_call(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    if !is_class(cx, rt, call.this, "CredentialsContainer") {
        return Err(illegal(cx, rt));
    }
    let o = options(cx, rt, call.arg(0), CREATE, "CredentialCreationOptions")?;
    let public_key = match o.public_key {
        Some(v) => {
            let at = convert::reading(CREATE, "publicKey", "CredentialCreationOptions");
            let v = convert::dictionary(cx, rt, v, &at, "PublicKeyCredentialCreationOptions")?;
            Some(convert::creation(cx, rt, v, &at)?)
        }
        None => None,
    };
    active(cx, rt, CREATE)?;
    not_aborted(cx, rt, o.signal)?;
    if usize::from(o.password) + usize::from(o.federated) + usize::from(public_key.is_some()) != 1 {
        return Err(dom_err(
            cx,
            rt,
            "NotSupportedError",
            "Only exactly one of 'password', 'federated', and 'publicKey' credential types are currently supported.",
        ));
    }
    let Some(k) = public_key else {
        return Err(dom_err(cx, rt, "NotSupportedError", "PasswordCredential and FederatedCredential are not supported."));
    };
    challenge_size(cx, rt, &k.challenge)?;
    if k.user_id.len() > MAX_BUFFER {
        return Err(range_error(cx, rt, "The `user.id` attribute exceeds the maximum allowed size."));
    }
    let exclude = listed(cx, rt, k.exclude, "excludeCredentials")?;
    create_extensions(cx, rt, &k.extensions)?;
    if k.user_id.len() > MAX_USER_ID {
        return Err(cx.type_error(rt, &format!("{CREATE}User handle exceeds 64 bytes.")));
    }
    let Some(mut algorithms) = k.algorithms else {
        return Err(dom_err(cx, rt, "NotSupportedError", "Required parameters missing in `options.publicKey`."));
    };
    algorithms.truncate(MAX_ALGORITHMS);
    relying_party(cx, rt, &k.rp_id)?;
    // Un autenticador con `largeBlob` obligatorio: aqui no hay ninguno.
    let needs_blob = k.extensions.large_blob.as_ref().is_some_and(|b| b.support.as_deref() == Some("required"));
    if blank(cx) || needs_blob {
        return Err(not_allowed(cx, rt));
    }
    let what = What::Create(Asked::of(&k.extensions));
    let request = Box::new(CreateRequest {
        rp_id: k.rp_id,
        rp_name: name(k.rp_name),
        user_id: k.user_id,
        user_name: name(k.user_name),
        user_display_name: name(k.user_display_name),
        challenge: k.challenge,
        algorithms,
        timeout_ms: k.timeout,
        attachment: k.attachment,
        resident_key: k.resident_key,
        user_verification: k.user_verification,
        attestation: k.attestation,
        exclude,
    });
    let (id, promise) = ask(cx, rt, what, |id| CredentialsOp::Create { id, request })?;
    watch(cx, rt, o.signal, id);
    Ok(promise)
}

fn prevent_silent_access(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    if !is_class(cx, rt, call.this, "CredentialsContainer") {
        return Err(illegal(cx, rt));
    }
    active(cx, rt, "")?;
    let p = rt.create_promise();
    rt.fulfill_promise(p, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
    Ok(p)
}

/// Solo se podrian guardar contrasenas y credenciales federadas, que no existen aqui.
fn store(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    if !is_class(cx, rt, call.this, "CredentialsContainer") {
        return Err(illegal(cx, rt));
    }
    need(cx, rt, call, 1, "store' on 'CredentialsContainer")?;
    active(cx, rt, "Failed to execute 'store' on 'CredentialsContainer': ")?;
    let v = call.arg(0);
    let credential = cx.obj_data(rt, v).is_some_and(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<Credential>).is_some());
    if !credential {
        return Err(cx.type_error(rt, "Failed to execute 'store' on 'CredentialsContainer': parameter 1 is not of type 'Credential'."));
    }
    Err(dom_err(cx, rt, "NotSupportedError", "Store operation not permitted for this credential type."))
}

// ---- las credenciales ----

fn with_credential<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&Credential) -> R) -> Res<R> {
    let out = cx.obj_data(rt, v).and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<Credential>).map(f));
    match out {
        Some(r) => Ok(r),
        None => Err(illegal(cx, rt)),
    }
}

fn with_response<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&Response) -> Option<R>) -> Res<R> {
    let out = cx.obj_data(rt, v).and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<Response>).and_then(f));
    match out {
        Some(r) => Ok(r),
        None => Err(illegal(cx, rt)),
    }
}

/// Atributo guardado en el objeto al crearlo: siempre el mismo valor.
fn stored(cx: &Cx, rt: &mut Runtime, o: Value, key: &str) -> HostResult {
    cx.slot_get(rt, o, key)
}

fn any_response(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<()> {
    with_response(cx, rt, v, |_| Some(()))
}

fn attestation(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<(u32, Option<cose::PublicKey>)> {
    with_response(cx, rt, v, |r| match r {
        Response::Attestation { transports, key } => Some((*transports, key.clone())),
        Response::Assertion => None,
    })
}

fn assertion(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<()> {
    with_response(cx, rt, v, |r| matches!(r, Response::Assertion).then_some(()))
}

/// Los transportes por nombre, en orden alfabetico.
fn transport_names(transports: u32) -> impl Iterator<Item = &'static str> {
    [(0x4, "ble"), (0x20, "hybrid"), (0x10, "internal"), (0x2, "nfc"), (0x40, "smart-card"), (0x1, "usb")]
        .into_iter()
        .filter(move |t| transports & t.0 != 0)
        .map(|t| t.1)
}

fn buffer(cx: &Cx, rt: &mut Runtime, o: Value, key: &str, bytes: &[u8]) -> Res<()> {
    let b = rt.array_buffer(bytes).map_err(|e| cx.jerr(e))?;
    cx.slot_set(rt, o, key, b)
}

fn new_credential(cx: &Cx, rt: &mut Runtime, data: Credential, raw_id: &[u8], response: Value) -> Res<Value> {
    let class = cx.c().get("PublicKeyCredential");
    let o = cx.new_obj(rt, class, ObjData::area_new(data))?;
    let held = rt.root(o);
    buffer(cx, rt, o, "rawId", raw_id)?;
    cx.slot_set(rt, o, "response", response)?;
    drop(held);
    Ok(o)
}

fn credential_id(raw: &[u8]) -> String {
    rsm_codec::base64::encode_url(raw, false)
}

fn created(cx: &Cx, rt: &mut Runtime, a: &Attestation, asked: Asked) -> Res<Value> {
    let data = Response::Attestation { transports: a.transports, key: cose::public_key(&a.authenticator_data) };
    let class = cx.c().get("AuthenticatorAttestationResponse");
    let response = cx.new_obj(rt, class, ObjData::area_new(data))?;
    let held = rt.root(response);
    buffer(cx, rt, response, "clientDataJSON", &a.client_data_json)?;
    buffer(cx, rt, response, "attestationObject", &a.attestation_object)?;
    buffer(cx, rt, response, "authenticatorData", &a.authenticator_data)?;
    let key = match cose::public_key(&a.authenticator_data).and_then(|k| k.spki) {
        Some(spki) => rt.array_buffer_from_vec(spki).map_err(|e| cx.jerr(e))?,
        None => Value::NULL,
    };
    cx.slot_set(rt, response, "publicKey", key)?;
    let results = Results { asked, creating: true, resident_key: a.resident_key };
    let data = Credential { id: credential_id(&a.credential_id), attachment: a.attachment, results };
    let out = new_credential(cx, rt, data, &a.credential_id, response);
    drop(held);
    out
}

fn asserted(cx: &Cx, rt: &mut Runtime, a: &Assertion, asked: Asked) -> Res<Value> {
    let class = cx.c().get("AuthenticatorAssertionResponse");
    let response = cx.new_obj(rt, class, ObjData::area_new(Response::Assertion))?;
    let held = rt.root(response);
    buffer(cx, rt, response, "clientDataJSON", &a.client_data_json)?;
    buffer(cx, rt, response, "authenticatorData", &a.authenticator_data)?;
    buffer(cx, rt, response, "signature", &a.signature)?;
    match &a.user_handle {
        Some(h) => buffer(cx, rt, response, "userHandle", h)?,
        None => cx.slot_set(rt, response, "userHandle", Value::NULL)?,
    }
    let results = Results { asked, creating: false, resident_key: None };
    let data = Credential { id: credential_id(&a.credential_id), attachment: a.attachment, results };
    let out = new_credential(cx, rt, data, &a.credential_id, response);
    drop(held);
    out
}

fn attachment_value(rt: &mut Runtime, a: Option<Attachment>) -> HostResult {
    match a {
        Some(Attachment::Platform) => sv(rt, "platform"),
        Some(Attachment::CrossPlatform) => sv(rt, "cross-platform"),
        _ => Ok(Value::NULL),
    }
}

// ---- la respuesta del navegador ----

/// Hay un alta o una firma sin contestar: el documento no entra en la cache de ida y vuelta, que
/// la dejaria esperando para siempre.
pub fn busy(cx: &Cx) -> bool {
    state(cx, |s| s.pending.iter().any(|p| matches!(p.what, What::Create(_) | What::Get(_))))
}

/// El navegador contesta una peticion: se atiende en una tarea.
pub fn receive(cx: &Cx, ev: CredentialsEvent) {
    queue_task(cx, Box::new(move |cx, rt| deliver(cx, rt, ev)));
}

fn deliver(cx: &Cx, rt: &mut Runtime, ev: CredentialsEvent) -> Res<()> {
    let id = match &ev {
        CredentialsEvent::Created { id, .. }
        | CredentialsEvent::Asserted { id, .. }
        | CredentialsEvent::Failed { id, .. }
        | CredentialsEvent::Available { id, .. } => *id,
    };
    // Abortada, o de un documento anterior.
    let Some(p) = take(cx, id) else { return Ok(()) };
    let outcome: Res<Value> = match (ev, p.what) {
        (CredentialsEvent::Created { response, .. }, What::Create(asked)) => Ok(created(cx, rt, &response, asked)?),
        (CredentialsEvent::Asserted { response, .. }, What::Get(asked)) => Ok(asserted(cx, rt, &response, asked)?),
        (CredentialsEvent::Available { available, .. }, What::Available) => Ok(Value::boolean(available)),
        (CredentialsEvent::Available { available, .. }, What::Capabilities) => Ok(json::capabilities(cx, rt, available)?),
        (CredentialsEvent::Failed { error: CredentialsError::PolicyBlocked, .. }, what) => Err(policy_failure(cx, rt, matches!(what, What::Create(_)))),
        (CredentialsEvent::Failed { error, .. }, _) => Err(failure(cx, rt, error)),
        _ => Err(failure(cx, rt, CredentialsError::Unknown)),
    };
    let promise = p.promise.get(rt);
    match outcome {
        Ok(v) => rt.fulfill_promise(promise, v).map_err(|e| cx.jerr(e)),
        Err(e) => rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e)),
    }
}

// ---- las consultas ----

/// `isUserVerifyingPlatformAuthenticatorAvailable()` y `getClientCapabilities()`.
fn query(cx: &Cx, rt: &mut Runtime, what: What) -> HostResult {
    if blank(cx) {
        let r = match what {
            What::Capabilities => json::capabilities(cx, rt, false),
            _ => Ok(Value::boolean(false)),
        };
        return settle(cx, rt, r);
    }
    match ask(cx, rt, what, |id| CredentialsOp::Available { id }) {
        Ok((_, promise)) => Ok(promise),
        Err(e) => settle(cx, rt, Err(e)),
    }
}

/// Registra las interfaces, si el documento es un contexto seguro y el integrador las ofrece.
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    if !rsm_webapi_core::page::secure_context(cx) || !cx.host().passkeys() {
        return Ok(());
    }
    Cls::new(cx, "CredentialsContainer")
        .method("create", 0, |cx, rt, call| {
            let r = create_call(cx, rt, call);
            as_promise(cx, rt, r)
        })
        .method("get", 0, |cx, rt, call| {
            let r = get_call(cx, rt, call);
            as_promise(cx, rt, r)
        })
        .method("preventSilentAccess", 0, |cx, rt, call| {
            let r = prevent_silent_access(cx, rt, call);
            as_promise(cx, rt, r)
        })
        .method("store", 1, |cx, rt, call| {
            let r = store(cx, rt, call);
            as_promise(cx, rt, r)
        })
        .obj(rt, reg);
    let credential = Cls::new(cx, "Credential")
        .getter("id", |cx, rt, call| {
            let id = with_credential(cx, rt, call.this, |c| c.id.clone())?;
            sv(rt, &id)
        })
        .getter("type", |cx, rt, call| {
            with_credential(cx, rt, call.this, |_| ())?;
            sv(rt, "public-key")
        })
        .obj(rt, reg);
    Cls::new(cx, "PublicKeyCredential")
        .parent(credential)
        .getter("rawId", |cx, rt, call| {
            with_credential(cx, rt, call.this, |_| ())?;
            stored(cx, rt, call.this, "rawId")
        })
        .getter("response", |cx, rt, call| {
            with_credential(cx, rt, call.this, |_| ())?;
            stored(cx, rt, call.this, "response")
        })
        .getter("authenticatorAttachment", |cx, rt, call| {
            let a = with_credential(cx, rt, call.this, |c| c.attachment)?;
            attachment_value(rt, a)
        })
        .method("getClientExtensionResults", 0, |cx, rt, call| {
            let p = with_credential(cx, rt, call.this, |c| c.results)?;
            json::extension_results(cx, rt, p, false)
        })
        .method("toJSON", 0, |cx, rt, call| json::credential(cx, rt, call.this))
        .static_method("isUserVerifyingPlatformAuthenticatorAvailable", 0, |cx, rt, _| query(cx, rt, What::Available))
        .static_method("getClientCapabilities", 0, |cx, rt, _| query(cx, rt, What::Capabilities))
        .static_method("isConditionalMediationAvailable", 0, |cx, rt, _| settle(cx, rt, Ok(Value::boolean(false))))
        .static_method("parseCreationOptionsFromJSON", 1, json::parse_creation)
        .static_method("parseRequestOptionsFromJSON", 1, json::parse_request)
        .obj(rt, reg);
    let response = Cls::new(cx, "AuthenticatorResponse")
        .getter("clientDataJSON", |cx, rt, call| {
            any_response(cx, rt, call.this)?;
            stored(cx, rt, call.this, "clientDataJSON")
        })
        .obj(rt, reg);
    Cls::new(cx, "AuthenticatorAttestationResponse")
        .parent(response)
        .getter("attestationObject", |cx, rt, call| {
            attestation(cx, rt, call.this)?;
            stored(cx, rt, call.this, "attestationObject")
        })
        .method("getAuthenticatorData", 0, |cx, rt, call| {
            attestation(cx, rt, call.this)?;
            stored(cx, rt, call.this, "authenticatorData")
        })
        .method("getPublicKey", 0, |cx, rt, call| {
            attestation(cx, rt, call.this)?;
            stored(cx, rt, call.this, "publicKey")
        })
        .method("getPublicKeyAlgorithm", 0, |cx, rt, call| {
            let (_, key) = attestation(cx, rt, call.this)?;
            num(f64::from(key.map_or(0, |k| k.alg)))
        })
        .method("getTransports", 0, |cx, rt, call| {
            let (transports, _) = attestation(cx, rt, call.this)?;
            json::transports(rt, transports)
        })
        .obj(rt, reg);
    Cls::new(cx, "AuthenticatorAssertionResponse")
        .parent(response)
        .getter("authenticatorData", |cx, rt, call| {
            assertion(cx, rt, call.this)?;
            stored(cx, rt, call.this, "authenticatorData")
        })
        .getter("signature", |cx, rt, call| {
            assertion(cx, rt, call.this)?;
            stored(cx, rt, call.this, "signature")
        })
        .getter("userHandle", |cx, rt, call| {
            assertion(cx, rt, call.this)?;
            stored(cx, rt, call.this, "userHandle")
        })
        .obj(rt, reg);
    Ok(())
}

/// Como [`settle`], para lo que ya devuelve una promesa.
fn as_promise(cx: &Cx, rt: &mut Runtime, r: Res<Value>) -> HostResult {
    match r {
        Ok(p) => Ok(p),
        Err(e) => settle(cx, rt, Err(e)),
    }
}
