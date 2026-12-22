//! `navigator.permissions`: lo esperado es lo que da Chrome (sin cabeza, perfil nuevo) en una
//! ventana de origen seguro, en un marco de otro origen sin `allow` y en un origen inseguro.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

/// Consulta cada nombre y deja en `window.res` `nombre=estado|name` o `nombre=Error: mensaje`.
const PROBE: &str = r#"
window.res = null;
(async () => {
  const out = [];
  const ask = async (k, d) => {
    try { const s = await navigator.permissions.query(d); out.push(k + '=' + s.state + '|' + s.name); }
    catch (e) { out.push(k + '=' + e.name + ': ' + e.message); }
  };
  for (const n of NAMES) await ask(n, {name: n});
  await ask('push-uv', {name: 'push', userVisibleOnly: true});
  await ask('fs', {name: 'fullscreen', allowWithoutGesture: true});
  res = out.join('\n');
})();
"#;

fn probe(w: &mut rsm_webapi::Window, names: &[&str]) -> String {
    let list = names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(",");
    js(w, &format!("var NAMES = [{list}];{PROBE}"));
    w.run_tasks(10);
    js(w, "res")
}

const NAMES: &[&str] = &[
    "geolocation",
    "notifications",
    "midi",
    "camera",
    "microphone",
    "background-fetch",
    "background-sync",
    "persistent-storage",
    "accelerometer",
    "clipboard-read",
    "clipboard-write",
    "screen-wake-lock",
    "periodic-background-sync",
    "storage-access",
    "payment-handler",
    "pointer-lock",
];

#[test]
fn estados_como_chrome_en_la_ventana() {
    let (mut w, _) = window();
    let got = probe(&mut w, NAMES);
    let want = "geolocation=prompt|geolocation
notifications=prompt|notifications
midi=prompt|midi
camera=prompt|video_capture
microphone=prompt|audio_capture
background-fetch=granted|background_fetch
background-sync=granted|background_sync
persistent-storage=prompt|durable_storage
accelerometer=granted|sensors
clipboard-read=prompt|clipboard_read
clipboard-write=granted|clipboard_write
screen-wake-lock=granted|screen_wake_lock
periodic-background-sync=denied|periodic_background_sync
storage-access=granted|storage-access
payment-handler=granted|payment_handler
pointer-lock=granted|pointer-lock
push-uv=prompt|notifications
fs=denied|fullscreen";
    assert_eq!(got, want);
}

#[test]
fn estados_como_chrome_en_un_marco_y_fuera_de_contexto_seguro() {
    let opts = WindowOptions { url: "https://otro.test/fr.html".into(), frame_depth: 1, ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html>", opts);
    let got = probe(&mut w, &["geolocation", "notifications", "camera", "background-fetch", "background-sync", "clipboard-write", "persistent-storage"]);
    let want = "geolocation=denied|geolocation
notifications=denied|notifications
camera=denied|video_capture
background-fetch=prompt|background_fetch
background-sync=granted|background_sync
clipboard-write=denied|clipboard_write
persistent-storage=prompt|durable_storage
push-uv=denied|notifications
fs=denied|fullscreen";
    assert_eq!(got, want);

    let opts = WindowOptions { url: "http://inseguro.test/fr.html".into(), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html>", opts);
    let got = probe(&mut w, &["geolocation", "background-sync", "storage-access"]);
    let want = "geolocation=denied|geolocation
background-sync=denied|background_sync
storage-access=prompt|storage-access
push-uv=denied|notifications
fs=denied|fullscreen";
    assert_eq!(got, want);
}

#[test]
fn errores_como_chrome() {
    let (mut w, _) = window();
    let pre = "TypeError: Failed to execute 'query' on 'Permissions': ";
    let bad = |v: &str| {
        format!(
            "{pre}Failed to read the 'name' property from 'PermissionDescriptor': The provided value '{v}' is not a valid enum value of type PermissionName."
        )
    };
    let got = probe(&mut w, &["bogus", "Geolocation", "", "nfc", "speaker-selection"]);
    let want = [
        format!("bogus={}", bad("bogus")),
        format!("Geolocation={}", bad("Geolocation")),
        format!("={}", bad("")),
        format!("nfc={pre}Web NFC is not enabled."),
        format!("speaker-selection={pre}The Speaker Selection API is not enabled."),
        "push-uv=prompt|notifications".into(),
        "fs=denied|fullscreen".into(),
    ]
    .join("\n");
    assert_eq!(got, want);
    js(
        &mut w,
        r#"window.errs = [];
        const p = navigator.permissions, rec = (f) => { try { const r = f(); errs.push(String(r instanceof Promise)); r.catch(e => errs.push(e.name + ': ' + e.message)); } catch (e) { errs.push('sync ' + e.name); } };
        rec(() => p.query());
        rec(() => p.query(null));
        rec(() => p.query('geolocation'));
        rec(() => p.query({}));
        rec(() => p.query({name: 'push'}));
        rec(() => p.query({name: 'fullscreen'}));
        rec(() => Permissions.prototype.query.call({}, {name: 'geolocation'}));
        rec(() => p.query({name: {toString() { throw new RangeError('x'); }}}));"#,
    );
    w.run_tasks(10);
    let want = [
        "true",
        "true",
        "true",
        "true",
        "true",
        "true",
        "true",
        "true",
        "TypeError: Failed to execute 'query' on 'Permissions': 1 argument required, but only 0 present.",
        "TypeError: Failed to execute 'query' on 'Permissions': parameter 1 is not of type 'object'.",
        "TypeError: Failed to execute 'query' on 'Permissions': parameter 1 is not of type 'object'.",
        "TypeError: Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined.",
        "NotSupportedError: Failed to execute 'query' on 'Permissions': Push Permission without userVisibleOnly:true isn't supported yet.",
        "TypeError: Failed to execute 'query' on 'Permissions': Fullscreen Permission only supports allowWithoutGesture:true.",
        "TypeError: Failed to execute 'query' on 'Permissions': Illegal invocation",
        "RangeError: x",
    ]
    .join("|");
    assert_eq!(js(&mut w, "errs.join('|')"), want);
}

#[test]
fn forma_de_las_interfaces() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(navigator.permissions, navigator.permissions);
        eq(Object.prototype.toString.call(navigator.permissions), '[object Permissions]');
        eq(typeof Object.getOwnPropertyDescriptor(Navigator.prototype, 'permissions').get, 'function');
        eq(Object.getOwnPropertyNames(Permissions.prototype).sort().join(), 'constructor,query');
        eq(Permissions.prototype.query.length, 1);
        eq(Object.getOwnPropertyNames(PermissionStatus.prototype).sort().join(), 'constructor,name,onchange,state');
        eq(Object.getPrototypeOf(PermissionStatus.prototype), EventTarget.prototype);
        throws(() => new Permissions(), 'TypeError');
        throws(() => new PermissionStatus(), 'TypeError');
        throws(() => Object.getOwnPropertyDescriptor(PermissionStatus.prototype, 'state').get.call({}), 'TypeError');
        window.st = null; window.st2 = null;
        navigator.permissions.query({name: 'geolocation'}).then(s => { st = s; });
        navigator.permissions.query({name: 'geolocation'}).then(s => { st2 = s; });
        "#,
    );
    w.run_tasks(10);
    check(
        &mut w,
        r#"
        eq(Object.prototype.toString.call(st), '[object PermissionStatus]');
        eq(st === st2, false);
        eq(st.onchange, null);
        eq(Object.keys(st).length, 0);
        eq(JSON.stringify(st), '{}');
        let n = 0;
        st.onchange = () => n++;
        eq(typeof st.onchange, 'function');
        st.dispatchEvent(new Event('change'));
        eq(n, 1);
        "#,
    );
}

/// En un marco, storage-access sale de lo que dice el navegador (lo mismo que
/// `document.hasStorageAccess()`); en la ventana superior siempre es «granted».
#[test]
fn storage_access_en_un_marco_lo_decide_el_navegador() {
    for (granted, want) in [(false, "prompt"), (true, "granted")] {
        let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(1), storage_access: std::cell::Cell::new(Some(granted)), ..Default::default() });
        let opts = WindowOptions { url: "https://otro.test/fr.html".into(), frame_depth: 1, ..Default::default() };
        let (mut w, _) = window_with_shared("<!DOCTYPE html>", opts, shared);
        assert_eq!(probe(&mut w, &["storage-access"]).lines().next(), Some(format!("storage-access={want}|storage-access").as_str()), "{granted}");
    }
}

/// Ventana superior de origen opaco (CSP `sandbox allow-scripts`): como en Chrome, ni
/// notificaciones ni Storage Access (y `document.hasStorageAccess()` tambien da `false`).
#[test]
fn origen_opaco_como_chrome() {
    let opts = WindowOptions { url: "https://example.test/sbx".into(), origin: Some("null".into()), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html>", opts);
    assert_eq!(js(&mut w, "origin"), "null");
    let got = probe(&mut w, &["geolocation", "notifications", "storage-access", "background-sync"]);
    let want = "geolocation=prompt|geolocation
notifications=denied|notifications
storage-access=prompt|storage-access
background-sync=granted|background_sync
push-uv=denied|notifications
fs=denied|fullscreen";
    assert_eq!(got, want);
}
