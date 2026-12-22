//! Claves de acceso con el navegador entero y el renderer real en su sandbox, y el autenticador
//! de mentira del modo de prueba (nunca el de Windows): alta y firma, cancelar, abortar, salir
//! de la pagina a medias, marcos de otro origen, `rp.id` y gestos. Servidores solo en 127.0.0.1;
//! las paginas se piden como `localhost`.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn media_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::media::child_entry();
    }
}

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn read_head(s: &mut TcpStream) -> Option<()> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) if buf.len() < 65536 => buf.push(b[0]),
            _ => return None,
        }
    }
    Some(())
}

/// Sirve `page` en cualquier ruta.
fn server(page: String) -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let page = page.clone();
            std::thread::spawn(move || {
                while read_head(&mut s).is_some() {
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n", page.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Ejecuta el navegador con `script`; devuelve los titulos anotados y el registro del guion.
fn run(tag: &str, script: &str) -> (Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-claves-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    (titles, log)
}

/// Comun a las paginas: el primer byte del reto dice que hace el autenticador de mentira
/// (`rsm_host::host::passkeys::fake`): 0xca cancela, 0xcb no contesta hasta que se cancela.
const COMMON: &str = r#"<!doctype html><title>cargando</title><script>
const c = n => new Uint8Array([n, 1, 2, 3]);
const make = (n, extra) => ({ publicKey: Object.assign({ challenge: c(n), rp: { name: 'Sitio' },
  user: { id: new Uint8Array([7]), name: 'u', displayName: 'U' }, pubKeyCredParams: [] }, extra) });
const data = cred => JSON.parse(new TextDecoder().decode(cred.response.clientDataJSON));
const create = (n, extra, more) => navigator.credentials.create(Object.assign(make(n, extra), more));
const get = (n, extra) => navigator.credentials.get({ publicKey: Object.assign({ challenge: c(n) }, extra) });
const tried = p => p.then(() => 'ok', e => e.name);
</script>"#;

const TOP: &str = r#"<script>
async function flow() {
  const cred = await create(1, { extensions: { credProps: true } });
  const d = data(cred);
  const r = cred.response;
  const made = [d.type, d.origin === location.origin, d.crossOrigin, cred.type, cred.authenticatorAttachment,
    r.getPublicKeyAlgorithm(), r.getPublicKey().byteLength, r.getTransports().join(), JSON.stringify(cred.getClientExtensionResults())];
  const signed = await get(2, { allowCredentials: [{ type: 'public-key', id: cred.rawId }] });
  made.push(data(signed).type, signed.id === cred.id, new TextDecoder().decode(signed.response.userHandle));
  made.push(await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable());
  const got = [];
  got.push(await tried(create(1, { excludeCredentials: [{ type: 'public-key', id: new TextEncoder().encode('ya!!') }] })));
  got.push(await tried(create(0xca)));
  got.push(await tried(create(1, { rp: { name: 'S', id: 'example.com' } })));
  got.push(await tried(get(1, { rpId: 'com' })));
  const stop = new AbortController();
  const waiting = tried(create(0xcb, {}, { signal: stop.signal }));
  got.push(await tried(get(1)));
  stop.abort();
  got.push(await waiting);
  got.push(await tried(get(1)));
  document.title = 'alta ' + made.join(' ') + ' | ' + got.join(' ');
}
if (location.pathname === '/') flow().catch(e => document.title = 'fallo ' + e.name + ' ' + e.message);
if (location.pathname === '/colgada') { tried(create(0xcb)); document.title = 'colgada'; }
if (location.pathname === '/despues') tried(get(1)).then(r => document.title = 'despues ' + r);
if (location.pathname === '/numerica') tried(create(1)).then(r => document.title = 'numerica ' + isSecureContext + ' ' + r);
</script>"#;

#[test]
fn a_site_registers_and_signs_and_every_way_of_stopping_works() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(format!("{COMMON}{TOP}"));
    let script = [
        format!("navegar http://localhost:{port}/\nesperar_titulo alta 120\ntitulo titulos.txt\n"),
        // Salir con el dialogo abierto lo cancela: la pagina siguiente puede pedir.
        format!("navegar http://localhost:{port}/colgada\nesperar_titulo colgada 120\n"),
        format!("navegar http://localhost:{port}/despues\nesperar_titulo despues 120\ntitulo titulos.txt\n"),
        format!("navegar http://127.0.0.1:{port}/numerica\nesperar_titulo numerica 120\ntitulo titulos.txt\nsalir\n"),
    ]
    .concat();
    let (titles, log) = run("alta", &script);
    assert_eq!(
        titles,
        [
            r#"alta webauthn.create true false public-key platform -7 91 internal {"credProps":{"rk":false}} webauthn.get true u1 true | InvalidStateError NotAllowedError SecurityError SecurityError OperationError AbortError ok"#,
            "despues ok",
            "numerica true SecurityError",
        ],
        "{log}"
    );
}

/// Un marco de otro origen (otro puerto de `localhost`).
const CHILD: &str = r#"<style>button{position:fixed;left:0;top:0;width:100%;height:100%}</style><button id=b>alta</button><script>
async function flow() {
  const got = [];
  got.push(await tried(create(1)));
  got.push(await get(1).then(cred => 'ok ' + data(cred).crossOrigin + ' ' + (data(cred).topOrigin !== location.origin), e => e.name));
  parent.postMessage(location.hash + ' ' + got.join(' '), '*');
}
b.onclick = () => create(1).then(c => 'ok ' + data(c).crossOrigin, e => e.name).then(r => parent.postMessage('clic ' + r, '*'));
if (location.hash !== '#boton') flow();
</script>"#;

#[test]
fn a_cross_origin_frame_needs_the_policy_and_a_gesture_to_register() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let child = server(format!("{COMMON}{CHILD}"));
    let top = format!(
        r#"<!doctype html><title>cargando</title><style>iframe{{position:fixed;left:0;top:0;width:100%;height:100%;border:0}}</style><script>
const got = [];
function frame(hash, allow) {{
  const f = document.createElement('iframe');
  f.src = 'http://localhost:{child}/' + hash;
  if (allow) f.allow = allow;
  document.documentElement.appendChild(f);
  return f;
}}
let current;
const steps = [['#sin', ''], ['#get', 'publickey-credentials-get'], ['#todo', 'publickey-credentials-get; publickey-credentials-create'],
  ['#boton', 'publickey-credentials-create']];
function next() {{
  if (current) current.remove();
  const s = steps.shift();
  if (s) current = frame(...s);
  if (s && s[0] === '#boton') current.onload = () => document.title = 'boton';
}}
onmessage = e => {{
  got.push(e.data);
  if (e.data.startsWith('clic')) document.title = 'marcos ' + got.join(' | ');
  else next();
}};
onload = next;
</script>"#
    );
    let port = server(top);
    let script = format!(
        "navegar http://localhost:{port}/\nesperar_titulo boton 120\nesperar 300\nclic 450 300\nesperar_titulo marcos 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("marcos", &script);
    assert_eq!(
        titles,
        ["marcos #sin NotAllowedError NotAllowedError | #get NotAllowedError ok true true | #todo NotAllowedError ok true true | clic ok true"],
        "{log}"
    );
}

/// El usuario cambia de pestana con el dialogo abierto: como en Chrome, el alta que acaba
/// entonces se pierde y la firma se entrega. La peticion 0xcc del autenticador de mentira espera
/// hasta que la otra pestana pregunta por el autenticador integrado: asi «responde el usuario».
const SWITCH: &str = r#"<script>
async function flow() {
  if (location.pathname === '/libera') {
    do { await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable(); }
    while (await tried(get(1)) !== 'ok');
    document.title = 'liberada';
    return;
  }
  const signing = location.pathname === '/firma';
  const waiting = tried(signing ? get(0xcc) : create(0xcc));
  // Contestada: el navegador ya tiene la primera peticion.
  await tried(get(1));
  document.title = 'esperando';
  const r = await waiting;
  document.title = (signing ? 'firma ' : 'alta ') + r;
}
flow().catch(e => document.title = 'fallo ' + e.name + ' ' + e.message);
</script>"#;

#[test]
fn switching_tabs_with_the_dialog_open_loses_a_registration_but_not_a_signature() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(format!("{COMMON}{SWITCH}"));
    let step = |path: &str, title: &str| {
        format!(
            "navegar http://localhost:{port}/{path}\nesperar_titulo esperando 120\n\
             tecla ctrl+t\nnavegar http://localhost:{port}/libera\nesperar_titulo liberada 120\n\
             tecla ctrl+w\nesperar_titulo {title} 120\ntitulo titulos.txt\n"
        )
    };
    let (titles, log) = run("cambio", &[step("alta", "alta"), step("firma", "firma"), "salir\n".into()].concat());
    assert_eq!(titles, ["alta NotAllowedError", "firma ok"], "{log}");
}

/// Marcos sin origen (`data:` y aislado) y uno en blanco ya retirado, como en Chrome.
const FRAMES: &str = r#"<!doctype html><title>cargando</title><script>
const PROBE = `<script>
(async () => {
  const c = navigator.credentials;
  const got = c ? await c.get({ publicKey: { challenge: new Uint8Array(1) } }).then(() => 'ok', e => e.name) : '-';
  parent.postMessage(isSecureContext + ' ' + String(c) + ' ' + got, '*');
})();
<\/script>`;
function ask(setup) {
  return new Promise(done => {
    const f = document.createElement('iframe');
    onmessage = e => { f.remove(); done(e.data); };
    setup(f);
    document.documentElement.appendChild(f);
  });
}
async function flow() {
  const got = [];
  got.push(await ask(f => f.src = 'data:text/html,' + encodeURIComponent(PROBE)));
  got.push(await ask(f => { f.sandbox = 'allow-scripts'; f.srcdoc = PROBE; }));
  const f = document.createElement('iframe');
  document.documentElement.appendChild(f);
  const frame = f.contentWindow;
  const credentials = frame.navigator.credentials;
  f.remove();
  for (const call of [() => credentials.get(), () => credentials.create(), () => credentials.preventSilentAccess()]) {
    got.push(await call().then(() => 'ok', e => e.name + ' ' + (e instanceof frame.DOMException)));
  }
  document.title = 'sueltos ' + got.join(' | ');
}
onload = () => flow().catch(e => document.title = 'fallo ' + e.name + ' ' + e.message);
</script>"#;

#[test]
fn frames_without_an_origin_are_refused_and_a_removed_one_is_no_longer_active() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(FRAMES.to_string());
    let (titles, log) = run("sueltos", &format!("navegar http://localhost:{port}/\nesperar_titulo sueltos 120\ntitulo titulos.txt\nsalir\n"));
    assert_eq!(
        titles,
        ["sueltos true [object CredentialsContainer] NotAllowedError | true [object CredentialsContainer] NotAllowedError | \
             InvalidStateError true | InvalidStateError true | InvalidStateError true"],
        "{log}"
    );
}
