//! Claves de acceso desde los scripts, con el navegador de mentira: lo que sale de la ventana y
//! lo que se le contesta a mano. Las comprobaciones del navegador se prueban en `rsm-host` y el
//! recorrido entero en `crates/browser/tests/passkeys.rs`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::credentials::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;

const HTML: &str = "<!DOCTYPE html><html><head></head><body></body></html>";

fn open(url: &str, passkeys: bool) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.passkeys.set(passkeys);
    window_with_shared(HTML, WindowOptions { url: url.into(), ..Default::default() }, shared)
}

fn page() -> (Window, Rc<Shared>) {
    let (mut w, sh) = open("https://example.test/dir/page.html", true);
    js(&mut w, PRELUDE);
    (w, sh)
}

/// `run` guarda en `log` como acaba cada promesa.
const PRELUDE: &str = "
self.log = [];
self.run = (p, f) => p.then(v => log.push(f ? f(v) : 'ok:' + v), e => log.push(e.name + ': ' + e.message));
self.bytes = b => Array.from(new Uint8Array(b)).join(',');
self.make = over => Object.assign({ challenge: new Uint8Array([1, 2, 3]), rp: { name: 'Sitio' },
  user: { id: new Uint8Array([9]), name: 'a@b', displayName: 'A B' }, pubKeyCredParams: [{ type: 'public-key', alg: -7 }] }, over);
";

fn take(sh: &Shared) -> Vec<CredentialsOp> {
    std::mem::take(&mut *sh.credentials.borrow_mut())
}

fn deliver(w: &mut Window, ev: CredentialsEvent) {
    w.credentials_event(ev);
    w.run_tasks(100);
}

fn log(w: &mut Window) -> String {
    js(w, "{ const out = log.join('|'); log.length = 0; out }")
}

/// Datos de autenticador con una clave ES256 (o sin credencial).
fn authenticator_data(with_key: bool) -> Vec<u8> {
    let mut d = vec![0x11; 32];
    d.push(if with_key { 0x45 } else { 0x05 });
    d.extend_from_slice(&[0, 0, 0, 1]);
    if with_key {
        d.extend_from_slice(&[0x22; 16]);
        d.extend_from_slice(&[0, 2, 7, 8]);
        d.extend_from_slice(&[0xA5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        d.extend_from_slice(&[0xAA; 32]);
        d.extend_from_slice(&[0x22, 0x58, 0x20]);
        d.extend_from_slice(&[0xBB; 32]);
    }
    d
}

#[test]
fn only_secure_windows_of_an_embedder_that_offers_them() {
    let absent = "[typeof PublicKeyCredential, typeof CredentialsContainer, typeof AuthenticatorResponse, 'credentials' in navigator].join()";
    for (url, offered) in [("https://example.test/", false), ("http://example.test/", true)] {
        let (mut w, _) = open(url, offered);
        assert_eq!(js(&mut w, absent), "undefined,undefined,undefined,false", "{url}");
    }
    let (mut w, _) = page();
    assert_eq!(js(&mut w, absent), "function,function,function,true");
    let shape = "[navigator.credentials === navigator.credentials, String(navigator.credentials),
        Object.getPrototypeOf(PublicKeyCredential.prototype) === Credential.prototype,
        Object.getPrototypeOf(AuthenticatorAttestationResponse.prototype) === AuthenticatorResponse.prototype,
        Object.getPrototypeOf(AuthenticatorAssertionResponse.prototype) === AuthenticatorResponse.prototype,
        String(navigator.credentials.get).includes('[native code]'), navigator.credentials.create.length,
        navigator.credentials.store.length, PublicKeyCredential.parseCreationOptionsFromJSON.length].join()";
    assert_eq!(js(&mut w, shape), "true,[object CredentialsContainer],true,true,true,true,0,1,1");
    for class in ["PublicKeyCredential", "Credential", "CredentialsContainer", "AuthenticatorAttestationResponse"] {
        assert_eq!(js(&mut w, &format!("try {{ new {class}(); 'no' }} catch (e) {{ e.name }}")), "TypeError", "{class}");
    }
    js(
        &mut w,
        "for (const n of ['create', 'get', 'store', 'preventSilentAccess']) run(CredentialsContainer.prototype[n].call({}, {}));
         try { Object.getOwnPropertyDescriptor(Credential.prototype, 'id').get.call({}); } catch (e) { log.push(e.name); }",
    );
    w.run_tasks(10);
    let out = log(&mut w);
    assert_eq!(out.matches("TypeError").count(), 5, "{out}");
}

#[test]
fn create_sends_the_options_and_builds_the_credential() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "run(navigator.credentials.create({ publicKey: make({ rp: { id: 'example.test', name: 'Sitio' },
           pubKeyCredParams: [{ type: 'public-key', alg: -7 }, { type: 'otro', alg: -8 }, { type: 'public-key', alg: -257 }],
           authenticatorSelection: { residentKey: 'required', authenticatorAttachment: 'platform', userVerification: 'raro' },
           attestation: 'direct', timeout: 1000, extensions: { credProps: true },
           excludeCredentials: [{ type: 'public-key', id: new Uint8Array([5]), transports: ['usb', 'internal', 'x'] },
                                { type: 'otro', id: new Uint8Array([6]) }, { type: 'public-key', id: new Uint8Array([4]) }] }) }),
           c => { self.cred = c; return 'listo'; });",
    );
    let ops = take(&sh);
    let [CredentialsOp::Create { id, request }] = ops.as_slice() else { panic!("{ops:?}") };
    assert_eq!(
        **request,
        CreateRequest {
            rp_id: Some("example.test".into()),
            rp_name: "Sitio".into(),
            user_id: vec![9],
            user_name: "a@b".into(),
            user_display_name: "A B".into(),
            challenge: vec![1, 2, 3],
            algorithms: vec![-7, -257],
            timeout_ms: Some(1000),
            attachment: Attachment::Platform,
            resident_key: Requirement::Required,
            user_verification: Requirement::Preferred,
            attestation: Conveyance::Direct,
            exclude: vec![Descriptor { id: vec![5], transports: 0x11 }, Descriptor { id: vec![4], transports: TRANSPORTS }],
        }
    );
    let response = Attestation {
        client_data_json: b"{}".to_vec(),
        credential_id: vec![0xfb, 0xff],
        authenticator_data: authenticator_data(true),
        attestation_object: vec![0xA3, 1, 2],
        transports: 0x30,
        attachment: Some(Attachment::Platform),
        resident_key: Some(true),
    };
    deliver(&mut w, CredentialsEvent::Created { id: *id, response: Box::new(response) });
    assert_eq!(log(&mut w), "listo");
    let read = "[cred instanceof PublicKeyCredential, cred instanceof Credential, cred.type, cred.id, bytes(cred.rawId), cred.rawId === cred.rawId,
        cred.authenticatorAttachment, cred.response instanceof AuthenticatorAttestationResponse, cred.response === cred.response].join(' ')";
    assert_eq!(js(&mut w, read), "true true public-key -_8 251,255 true platform true true");
    let read = "const r = cred.response; [new TextDecoder().decode(r.clientDataJSON), bytes(r.attestationObject), r.getAuthenticatorData().byteLength,
        r.getPublicKeyAlgorithm(), r.getPublicKey().byteLength, r.getTransports().join()].join(' ')";
    assert_eq!(js(&mut w, read), "{} 163,1,2 134 -7 91 hybrid,internal");
    assert_eq!(js(&mut w, "JSON.stringify(cred.getClientExtensionResults())"), r#"{"credProps":{"rk":true}}"#);
    let json = js(
        &mut w,
        "const j = cred.toJSON(); [Object.keys(j).join(), Object.keys(j.response).join(), j.id, j.rawId, j.response.clientDataJSON, j.response.transports.join()].join(' ')",
    );
    assert_eq!(
        json,
        "id,rawId,response,authenticatorAttachment,clientExtensionResults,type \
         clientDataJSON,authenticatorData,transports,publicKey,publicKeyAlgorithm,attestationObject -_8 -_8 e30 hybrid,internal"
    );
}

#[test]
fn get_builds_the_assertion_and_defaults_are_chrome_s() {
    let (mut w, sh) = page();
    js(&mut w, "run(navigator.credentials.get({ publicKey: { challenge: new ArrayBuffer(4) } }), c => { self.cred = c; return 'listo'; });");
    let ops = take(&sh);
    let [CredentialsOp::Get { id, request }] = ops.as_slice() else { panic!("{ops:?}") };
    let expected = GetRequest { rp_id: None, challenge: vec![0; 4], timeout_ms: None, user_verification: Requirement::Preferred, allow: vec![] };
    assert_eq!(**request, expected);
    let response = Assertion {
        client_data_json: b"{}".to_vec(),
        credential_id: b"abc".to_vec(),
        authenticator_data: authenticator_data(false),
        signature: vec![3; 4],
        user_handle: Some(b"u1".to_vec()),
        attachment: None,
    };
    deliver(&mut w, CredentialsEvent::Asserted { id: *id, response: Box::new(response.clone()) });
    assert_eq!(log(&mut w), "listo");
    let read = "const r = cred.response; [r instanceof AuthenticatorAssertionResponse, cred.id, cred.authenticatorAttachment, bytes(r.signature),
        r.authenticatorData.byteLength, bytes(r.userHandle), r.signature === r.signature].join(' ')";
    assert_eq!(js(&mut w, read), "true YWJj  3,3,3,3 37 117,49 true");
    let json = js(&mut w, "const j = cred.toJSON(); [Object.keys(j).join(), Object.keys(j.response).join(), j.response.userHandle].join(' ')");
    assert_eq!(json, "id,rawId,response,clientExtensionResults,type clientDataJSON,authenticatorData,signature,userHandle dTE");
    assert_eq!(js(&mut w, "try { cred.response.attestationObject } catch (e) { e.name }"), "undefined");

    js(
        &mut w,
        "run(navigator.credentials.get({ publicKey: { challenge: new ArrayBuffer(4) } }), c => [c.response.userHandle, c.toJSON().response.userHandle].join());",
    );
    let ops = take(&sh);
    let [CredentialsOp::Get { id, .. }] = ops.as_slice() else { panic!("{ops:?}") };
    deliver(&mut w, CredentialsEvent::Asserted { id: *id, response: Box::new(Assertion { user_handle: None, ..response }) });
    assert_eq!(log(&mut w), ",");
}

/// Lo que se rechaza sin llegar al navegador, con la excepcion de Chrome.
#[test]
fn bad_options_reject_without_asking() {
    let (mut w, sh) = page();
    let cases = [
        ("create()", "NotSupportedError: Only exactly one of"),
        ("get()", "NotSupportedError: No credential type was specified"),
        ("get({ publicKey: {} })", "TypeError: Failed to execute 'get' on 'CredentialsContainer': Failed to read the 'publicKey' property"),
        ("get({ publicKey: { challenge: 'x' } })", "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."),
        ("get({ mediation: 'ya' })", "is not a valid enum value of type CredentialMediationRequirement."),
        ("get({ signal: {} })", "Failed to convert value to 'AbortSignal'."),
        ("get({ mediation: 'conditional', publicKey: { challenge: new ArrayBuffer(1) } })", "NotSupportedError: Conditional mediation"),
        ("get({ publicKey: { challenge: new ArrayBuffer(70000) } })", "RangeError: The `challenge` attribute exceeds"),
        ("get({ publicKey: { challenge: new ArrayBuffer(1), extensions: { credProps: true } } })", "NotSupportedError: The 'credProps' extension"),
        (
            "get({ publicKey: { challenge: new ArrayBuffer(1), allowCredentials: Array(65).fill({ type: 'public-key', id: new ArrayBuffer(1) }) } })",
            "RangeError: The `allowCredentials` attribute exceeds the maximum allowed size (64).",
        ),
        (
            "create({ publicKey: make({ user: { id: new ArrayBuffer(65), name: '', displayName: '' } }) })",
            "TypeError: Failed to execute 'create' on 'CredentialsContainer': User handle exceeds 64 bytes.",
        ),
        ("create({ publicKey: make({ pubKeyCredParams: [{ type: 'otro', alg: -7 }] }) })", "NotSupportedError: Required parameters missing"),
        ("create({ publicKey: make({ rp: {} }) })", "TypeError: "),
        ("create({ publicKey: make({ rp: { name: '', id: 'x'.repeat(300) } }) })", "SecurityError: The relying party ID"),
        ("create({ publicKey: make({ extensions: { appid: 'https://example.test' } }) })", "NotSupportedError: The 'appid' extension"),
        ("create({ password: { id: 'a', password: 'b' } })", "NotSupportedError: PasswordCredential"),
        ("get({ password: true })", "ok:null"),
        ("preventSilentAccess()", "ok:undefined"),
        ("store({})", "TypeError: Failed to execute 'store'"),
    ];
    for (call, expected) in cases {
        js(&mut w, &format!("run(navigator.credentials.{call});"));
        w.run_tasks(10);
        let got = log(&mut w);
        assert!(got.contains(expected), "{call}: {got}");
    }
    assert_eq!(take(&sh), vec![]);
}

#[test]
fn abort_rejects_at_once_and_browser_errors_become_exceptions() {
    let (mut w, sh) = page();
    let get = "navigator.credentials.get({ publicKey: { challenge: new ArrayBuffer(1) }, signal: c.signal })";
    js(&mut w, &format!("self.c = new AbortController(); c.abort(); run({get});"));
    w.run_tasks(10);
    assert!(log(&mut w).starts_with("AbortError: "));
    assert_eq!(take(&sh), vec![]);

    js(&mut w, &format!("c = new AbortController(); run({get}); c.abort(new TypeError('basta'));"));
    w.run_tasks(10);
    assert_eq!(log(&mut w), "TypeError: basta");
    let ops = take(&sh);
    let [CredentialsOp::Get { id, .. }, CredentialsOp::Abort { id: aborted }] = ops.as_slice() else { panic!("{ops:?}") };
    assert_eq!(id, aborted);
    // Una respuesta que llega tarde no hace nada.
    deliver(&mut w, CredentialsEvent::Failed { id: *id, error: CredentialsError::NotAllowed });
    assert_eq!(log(&mut w), "");

    use CredentialsError as E;
    for (error, expected) in [
        (E::NotAllowed, "NotAllowedError: The operation either timed out or was not allowed."),
        (E::Pending, "OperationError: A request is already pending."),
        (E::Excluded, "InvalidStateError: The user attempted to register"),
        (E::InvalidDomain, "SecurityError: This is an invalid domain."),
        (E::BadRelyingPartyId, "SecurityError: The relying party ID"),
        (E::InsecureProtocol, "SecurityError: Public-key credentials are only available"),
        (E::OpaqueOrigin, "NotAllowedError: The current origin is an opaque origin"),
        (E::NotFocused, "NotAllowedError: The operation is not allowed at this time because the page does not have focus."),
        (E::PolicyBlocked, "NotAllowedError: The 'publickey-credentials-create' feature is not enabled"),
        (E::ActivationRequired, "NotAllowedError: A user activation is required"),
        (E::Unknown, "NotReadableError: An unknown error"),
    ] {
        js(&mut w, "run(navigator.credentials.create({ publicKey: make() }));");
        let ops = take(&sh);
        let [CredentialsOp::Create { id, .. }] = ops.as_slice() else { panic!("{ops:?}") };
        deliver(&mut w, CredentialsEvent::Failed { id: *id, error });
        let got = log(&mut w);
        assert!(got.starts_with(expected), "{error:?}: {got}");
    }
}

#[test]
fn static_queries_and_json() {
    let (mut w, sh) = page();
    js(&mut w, "run(PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable()); run(PublicKeyCredential.isConditionalMediationAvailable());");
    let ops = take(&sh);
    let [CredentialsOp::Available { id }] = ops.as_slice() else { panic!("{ops:?}") };
    deliver(&mut w, CredentialsEvent::Available { id: *id, available: true });
    assert_eq!(log(&mut w), "ok:false|ok:true");

    js(
        &mut w,
        "run(PublicKeyCredential.getClientCapabilities(), c => { const k = Object.keys(c); return [k.join() === [...k].sort().join(), c['extension:credProps'], c.conditionalGet, c.userVerifyingPlatformAuthenticator, 'passkeyPlatformAuthenticator' in c, 'hybridTransport' in c].join(); });",
    );
    let ops = take(&sh);
    let [CredentialsOp::Available { id }] = ops.as_slice() else { panic!("{ops:?}") };
    deliver(&mut w, CredentialsEvent::Available { id: *id, available: false });
    assert_eq!(log(&mut w), "true,true,false,false,false,false");

    let parsed = js(
        &mut w,
        "const o = PublicKeyCredential.parseCreationOptionsFromJSON({ rp: { id: 'example.test', name: 'S' }, user: { id: 'CQ', name: 'n', displayName: 'N' },
           challenge: '-_8', pubKeyCredParams: [{ type: 'public-key', alg: -7 }], excludeCredentials: [{ type: 'public-key', id: 'AQID' }],
           extensions: { credProps: true } });
         [Object.keys(o).join(), bytes(o.challenge), bytes(o.user.id), bytes(o.excludeCredentials[0].id), o.attestation, o.hints.length, o.extensions.credProps].join(' ')",
    );
    assert_eq!(parsed, "attestation,challenge,excludeCredentials,extensions,hints,pubKeyCredParams,rp,user 251,255 9 1,2,3 none 0 true");
    let parsed = js(
        &mut w,
        "const r = PublicKeyCredential.parseRequestOptionsFromJSON({ challenge: 'AQ', rpId: 'example.test', timeout: 5 });
         [Object.keys(r).join(), bytes(r.challenge), r.allowCredentials.length, r.userVerification].join(' ')",
    );
    assert_eq!(parsed, "allowCredentials,challenge,hints,rpId,timeout,userVerification 1 0 preferred");
    for (call, expected) in [
        (
            "parseRequestOptionsFromJSON({ challenge: 'AQ==' })",
            "EncodingError: Failed to execute 'parseRequestOptionsFromJSON' on 'PublicKeyCredential': 'challenge' contains invalid base64url data",
        ),
        (
            "parseRequestOptionsFromJSON({ challenge: 'AQ', allowCredentials: [{ type: 'public-key', id: '+' }] })",
            "'allowCredentials' contains PublicKeyCredentialDescriptorJSON with invalid base64url data in 'id'",
        ),
        ("parseRequestOptionsFromJSON({})", "TypeError: "),
        ("parseCreationOptionsFromJSON()", "TypeError: "),
    ] {
        let got = js(&mut w, &format!("try {{ PublicKeyCredential.{call}; 'no' }} catch (e) {{ e.name + ': ' + e.message }}"));
        assert!(got.contains(expected), "{call}: {got}");
    }
}

#[test]
fn extensions_are_checked_and_answered_as_by_an_authenticator_without_them() {
    let (mut w, sh) = page();
    let cases = [
        (
            "create",
            "{ largeBlob: { read: true } }",
            "NotSupportedError: The 'largeBlob' extension's 'read' parameter is only valid when requesting an assertion",
        ),
        (
            "create",
            "{ largeBlob: { write: new Uint8Array(1) } }",
            "NotSupportedError: The 'largeBlob' extension's 'write' parameter is only valid when requesting an assertion",
        ),
        ("create", "{ largeBlob: { support: 'required' } }", "NotAllowedError"),
        (
            "create",
            "{ prf: { evalByCredential: { AQ: { first: new Uint8Array(1) } } } }",
            "NotSupportedError: The 'evalByCredential' field cannot be set when creating a credential.",
        ),
        (
            "get",
            "{ largeBlob: { support: 'preferred' } }",
            "NotSupportedError: The 'largeBlob' extension's 'support' parameter is only valid when creating a credential",
        ),
        ("get", "{ largeBlob: { read: true, write: new Uint8Array(1) } }", "NotSupportedError: Only one of"),
        (
            "get",
            "{ largeBlob: { write: new Uint8Array(1) } }",
            "NotSupportedError: The 'largeBlob' extension's 'write' parameter can only be used with a single credential",
        ),
        ("get", "{ largeBlob: { write: new Uint8Array(2049) } }", "exceeds the maximum allowed size (2kb)"),
        (
            "get",
            "{ prf: { evalByCredential: { AQ: { first: new Uint8Array(1) } } } }",
            "NotSupportedError: 'prf' extension has 'evalByCredential' with an empty allow list",
        ),
        ("get", "{ payment: {} }", "NotAllowedError: The 'payment' extension is only valid when creating a credential"),
    ];
    for (op, extensions, error) in cases {
        let options = match op {
            "create" => format!("make({{ extensions: {extensions} }})"),
            _ => format!("{{ challenge: new Uint8Array([1]), extensions: {extensions} }}"),
        };
        js(&mut w, &format!("run(navigator.credentials.{op}({{ publicKey: {options} }}));"));
        w.run_tasks(10);
        let out = log(&mut w);
        assert!(out.contains(error), "{op} {extensions}: {out}");
    }
    // Las claves de `evalByCredential` tienen que ser de la lista.
    for (key, error) in [("Ag", "doesn't match any"), ("=", "invalid base64url"), ("", "empty credential ID")] {
        js(
            &mut w,
            &format!(
                "run(navigator.credentials.get({{ publicKey: {{ challenge: new Uint8Array([1]), allowCredentials: [{{ type: 'public-key', id: new Uint8Array([1]) }}],
                   extensions: {{ prf: {{ evalByCredential: {{ '{key}': {{ first: new Uint8Array(1) }} }} }} }} }} }}));"
            ),
        );
        w.run_tasks(10);
        let out = log(&mut w);
        assert!(out.starts_with("SyntaxError") && out.contains(error), "{key}: {out}");
    }
    assert!(take(&sh).is_empty());

    js(
        &mut w,
        "const ext = { largeBlob: { support: 'preferred' }, prf: {}, credBlob: new Uint8Array(1), hmacCreateSecret: true, appid: undefined };
         run(navigator.credentials.create({ publicKey: make({ extensions: ext }) }), c => { self.cred = c; return 'listo'; });",
    );
    let ops = take(&sh);
    let [CredentialsOp::Create { id, .. }] = ops.as_slice() else { panic!("{ops:?}") };
    let response = Attestation {
        client_data_json: b"{}".to_vec(),
        credential_id: vec![1],
        authenticator_data: authenticator_data(true),
        attestation_object: vec![0xA0],
        transports: 0,
        attachment: None,
        resident_key: None,
    };
    deliver(&mut w, CredentialsEvent::Created { id: *id, response: Box::new(response) });
    assert_eq!(log(&mut w), "listo");
    let results = r#"{"credBlob":false,"hmacCreateSecret":false,"largeBlob":{"supported":false},"prf":{"enabled":false}}"#;
    assert_eq!(js(&mut w, "JSON.stringify(cred.getClientExtensionResults())"), results);
    assert_eq!(js(&mut w, "JSON.stringify(cred.toJSON().clientExtensionResults)"), results);

    js(
        &mut w,
        "const asked = { appid: 'https://example.test/', getCredBlob: true, largeBlob: { write: new Uint8Array(1) }, prf: {} };
         run(navigator.credentials.get({ publicKey: { challenge: new Uint8Array([1]), extensions: asked,
           allowCredentials: [{ type: 'public-key', id: new Uint8Array([1]) }] } }), c => { self.cred = c; return 'listo'; });",
    );
    let ops = take(&sh);
    let [CredentialsOp::Get { id, .. }] = ops.as_slice() else { panic!("{ops:?}") };
    let response = Assertion {
        client_data_json: b"{}".to_vec(),
        credential_id: vec![1],
        authenticator_data: authenticator_data(false),
        signature: vec![3],
        user_handle: None,
        attachment: None,
    };
    deliver(&mut w, CredentialsEvent::Asserted { id: *id, response: Box::new(response) });
    assert_eq!(log(&mut w), "listo");
    assert_eq!(
        js(
            &mut w,
            "const r = cred.getClientExtensionResults(); [Object.keys(r).join(), r.appid, r.getCredBlob.byteLength, r.largeBlob.written, JSON.stringify(r.prf)].join(' ')"
        ),
        "appid,getCredBlob,largeBlob,prf false 0 false {}"
    );
    assert_eq!(js(&mut w, "JSON.stringify(cred.toJSON().clientExtensionResults.getCredBlob)"), r#""""#);
}

#[test]
fn the_immediate_ui_mode_finds_nothing_and_asks_nobody() {
    let (mut w, sh) = page();
    let request = "publicKey: { challenge: new Uint8Array([1]) }";
    js(
        &mut w,
        &format!(
            "run(navigator.credentials.get({{ uiMode: 'immediate', {request} }}));
             run(navigator.credentials.get({{ uiMode: 'immediate', mediation: 'conditional', {request} }}));
             run(navigator.credentials.get({{ uiMode: 'immediate', publicKey: {{ challenge: new Uint8Array([1]), allowCredentials: [{{ type: 'public-key', id: new Uint8Array([1]) }}] }} }}));
             run(navigator.credentials.get({{ uiMode: 'ya', {request} }}));
             run(navigator.credentials.get({{ mediation: 'immediate', {request} }}));"
        ),
    );
    w.run_tasks(10);
    let out = log(&mut w);
    let lines: Vec<&str> = out.split('|').collect();
    assert_eq!(lines.len(), 5, "{out}");
    for expected in [
        "NotAllowedError: The operation either timed out",
        "NotSupportedError: Immediate uiMode is not compatible with conditional mediation",
        "NotAllowedError: An allowCredentials is not allowed with immediate mediation.",
        "is not a valid enum value of type CredentialUiModeRequirement",
        "is not a valid enum value of type CredentialMediationRequirement",
    ] {
        assert_eq!(lines.iter().filter(|l| l.contains(expected)).count(), 1, "{expected}: {out}");
    }
    assert!(take(&sh).is_empty());
}

#[test]
fn a_shared_buffer_is_not_a_buffer_source() {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.passkeys.set(true);
    let options = WindowOptions { url: "https://example.test/".into(), cross_origin_isolated: true, ..Default::default() };
    let (mut w, sh) = window_with_shared(HTML, options, shared);
    js(&mut w, PRELUDE);
    js(
        &mut w,
        "const s = new SharedArrayBuffer(4);
         for (const challenge of [s, new Uint8Array(s)]) run(navigator.credentials.get({ publicKey: { challenge } }));",
    );
    w.run_tasks(10);
    let out = log(&mut w);
    assert_eq!(out.matches("TypeError").count(), 2, "{out}");
    assert!(take(&sh).is_empty());
}

#[test]
fn a_removed_blank_frame_is_no_longer_active() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "const f = document.createElement('iframe'); document.body.appendChild(f);
         const c = f.contentWindow.navigator.credentials; f.remove();
         const options = { publicKey: { challenge: new Uint8Array([1]) } };
         run(c.get(options)); run(c.create({ publicKey: make() })); run(c.preventSilentAccess()); run(c.store({}));",
    );
    w.run_tasks(10);
    let out = log(&mut w);
    assert_eq!(out.matches("InvalidStateError").count(), 4, "{out}");
    assert!(out.contains("Context is detached"), "{out}");
    assert!(take(&sh).is_empty());
}
