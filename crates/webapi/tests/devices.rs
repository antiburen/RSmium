//! `navigator.geolocation` desde los scripts, con el navegador de mentira: lo que sale de la ventana
//! y lo que se le contesta a mano. Quien puede pedirla se prueba en `rsm-host` y el recorrido
//! entero en `crates/browser/tests/geolocation.rs`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::devices::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;

const HTML: &str = "<!DOCTYPE html><html><head></head><body></body></html>";

fn open(url: &str, devices: bool) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.devices.set(devices);
    window_with_shared(HTML, WindowOptions { url: url.into(), ..Default::default() }, shared)
}

fn page() -> (Window, Rc<Shared>) {
    let (mut w, sh) = open("https://example.test/dir/page.html", true);
    js(&mut w, PRELUDE);
    (w, sh)
}

/// `ok(n)` y `no(n)` apuntan en `log` lo que recibe la peticion `n`.
const PRELUDE: &str = "
self.log = [];
self.g = navigator.geolocation;
self.ok = n => p => { self.last = p; log.push(n + ':' + p.coords.latitude + ',' + p.coords.longitude); };
self.no = n => e => { self.lastError = e; log.push(n + '!' + e.code + ' ' + e.message); };
self.thrown = f => { try { f(); return 'nada'; } catch (e) { return e.name + ': ' + e.message; } };
";

fn take(sh: &Shared) -> Vec<DeviceOp> {
    std::mem::take(&mut *sh.device_ops.borrow_mut())
}

fn deliver(w: &mut Window, events: &[DeviceEvent]) {
    for &ev in events {
        w.device_event(ev);
    }
    w.run_tasks(100);
}

fn log(w: &mut Window) -> String {
    js(w, "{ const out = log.join('|'); log.length = 0; out }")
}

fn fix() -> Fix {
    Fix {
        latitude: 40.5,
        longitude: -3.25,
        accuracy: 25.0,
        altitude: Some(600.0),
        altitude_accuracy: None,
        heading: None,
        speed: Some(1.5),
        timestamp_ms: 1_700_000_000_000,
    }
}

#[test]
fn only_an_embedder_with_devices_offers_it() {
    let names = "[typeof Geolocation, typeof GeolocationPosition, typeof GeolocationCoordinates, typeof GeolocationPositionError,
        'geolocation' in navigator].join()";
    let (mut w, _) = open("https://example.test/", false);
    assert_eq!(js(&mut w, names), "undefined,undefined,undefined,undefined,false");
    // Las interfaces tambien existen en un contexto inseguro, como en Chrome: falla la peticion.
    for url in ["https://example.test/", "http://example.test/"] {
        let (mut w, sh) = open(url, true);
        assert_eq!(js(&mut w, names), "function,function,function,function,true", "{url}");
        assert!(take(&sh).is_empty());
    }
}

/// Los descriptores y los mensajes que da Chrome.
#[test]
fn the_interfaces_have_the_shape_of_chrome() {
    let (mut w, sh) = page();
    check(
        &mut w,
        r#"
        const d = (o, k) => { const x = Object.getOwnPropertyDescriptor(o, k); return x === undefined ? 'no' : (x.enumerable ? 'e' : '-') + (x.configurable ? 'c' : '-') + ('value' in x ? (x.writable ? 'w' : '-') : 'a'); };
        for (const n of ['Geolocation', 'GeolocationPosition', 'GeolocationCoordinates', 'GeolocationPositionError']) {
          eq(d(globalThis, n), '-cw', n);
          eq(self[n].length, 0, n);
          eq(self[n].name, n);
          throws(() => new self[n](), 'TypeError', n);
          eq(Object.prototype.toString.call(self[n].prototype), '[object ' + n + ']');
        }
        eq(String(g), '[object Geolocation]');
        eq(navigator.geolocation, g);
        eq(g instanceof Geolocation, true);
        eq(d(Navigator.prototype, 'geolocation'), 'eca');
        eq(Object.getOwnPropertyDescriptor(Navigator.prototype, 'geolocation').get.name, 'get geolocation');
        throws(() => Object.getOwnPropertyDescriptor(Navigator.prototype, 'geolocation').get.call({}), 'TypeError');
        const members = p => Object.getOwnPropertyNames(p).filter(k => k !== 'constructor').sort().join();
        eq(members(Geolocation.prototype), 'clearWatch,getCurrentPosition,watchPosition');
        eq(members(GeolocationPosition.prototype), 'coords,timestamp,toJSON');
        eq(members(GeolocationCoordinates.prototype), 'accuracy,altitude,altitudeAccuracy,heading,latitude,longitude,speed,toJSON');
        eq(members(GeolocationPositionError.prototype), 'PERMISSION_DENIED,POSITION_UNAVAILABLE,TIMEOUT,code,message');
        for (const k of ['clearWatch', 'getCurrentPosition', 'watchPosition']) {
          eq(d(Geolocation.prototype, k), 'ecw', k);
          eq(g[k].length, 1, k);
          eq(String(g[k]).includes('[native code]'), true, k);
        }
        eq(d(GeolocationCoordinates.prototype, 'latitude'), 'eca');
        eq(Object.getOwnPropertyDescriptor(GeolocationCoordinates.prototype, 'latitude').get.name, 'get latitude');
        eq(d(GeolocationPositionError, 'TIMEOUT'), 'e--');
        eq(d(GeolocationPositionError.prototype, 'TIMEOUT'), 'e--');
        eq([GeolocationPositionError.PERMISSION_DENIED, GeolocationPositionError.POSITION_UNAVAILABLE, GeolocationPositionError.TIMEOUT].join(), '1,2,3');
        throws(() => GeolocationCoordinates.prototype.latitude, 'TypeError');
        throws(() => g.getCurrentPosition.call({}, () => {}), 'TypeError');
        const p = "Failed to execute 'getCurrentPosition' on 'Geolocation': ";
        eq(thrown(() => g.getCurrentPosition()), 'TypeError: ' + p + '1 argument required, but only 0 present.');
        eq(thrown(() => g.getCurrentPosition(1)), 'TypeError: ' + p + "parameter 1 is not of type 'Function'.");
        eq(thrown(() => g.getCurrentPosition(() => {}, 1)), 'TypeError: ' + p + "parameter 2 is not of type 'Function'.");
        eq(thrown(() => g.getCurrentPosition(() => {}, null, 5)), 'TypeError: ' + p + "The provided value is not of type 'PositionOptions'.");
        eq(thrown(() => g.watchPosition(1)), "TypeError: Failed to execute 'watchPosition' on 'Geolocation': parameter 1 is not of type 'Function'.");
        eq(thrown(() => g.clearWatch()), "TypeError: Failed to execute 'clearWatch' on 'Geolocation': 1 argument required, but only 0 present.");
        eq(g.clearWatch(5), undefined);
        "#,
    );
    // Nada de lo anterior pidio nada.
    assert!(take(&sh).is_empty());
}

#[test]
fn a_request_is_a_number_and_its_options() {
    let (mut w, sh) = page();
    let script = "[g.getCurrentPosition(ok(1)), g.watchPosition(ok(2)),
        g.watchPosition(ok(3), null, { enableHighAccuracy: 1, maximumAge: -5, timeout: 'x' }),
        g.watchPosition(ok(4), undefined, { maximumAge: Infinity }),
        g.watchPosition(ok(5), undefined, { maximumAge: 2.5 })].join()";
    assert_eq!(js(&mut w, script), ",2,3,4,5");
    let locate = |id, high_accuracy, watch, maximum_age_ms| DeviceOp::Locate { id, high_accuracy, watch, maximum_age_ms };
    assert_eq!(
        take(&sh),
        [locate(1, false, false, 0), locate(2, false, true, 0), locate(3, true, true, 0), locate(4, false, true, u32::MAX), locate(5, false, true, 2)]
    );
    js(&mut w, "g.clearWatch(1); g.clearWatch(3); g.clearWatch(3); g.clearWatch(99)");
    // Solo las que vigilan se paran asi.
    assert_eq!(take(&sh), [DeviceOp::StopLocating { id: 3 }]);
}

#[test]
fn positions_reach_their_request() {
    let (mut w, _) = page();
    js(&mut w, "g.getCurrentPosition(ok(1), no(1)); g.watchPosition(ok(2), no(2))");
    deliver(&mut w, &[DeviceEvent::Position { id: 1, fix: fix() }, DeviceEvent::Position { id: 2, fix: fix() }]);
    assert_eq!(log(&mut w), "1:40.5,-3.25|2:40.5,-3.25");
    // La de una vez ya acabo; la que vigila sigue.
    deliver(&mut w, &[DeviceEvent::Position { id: 1, fix: fix() }, DeviceEvent::Position { id: 2, fix: fix() }]);
    assert_eq!(log(&mut w), "2:40.5,-3.25");
    check(
        &mut w,
        r#"
        eq(last instanceof GeolocationPosition, true);
        eq(last.coords instanceof GeolocationCoordinates, true);
        eq(last.coords, last.coords);
        eq(last.timestamp, 1700000000000);
        eq(JSON.stringify(last), '{"timestamp":1700000000000,"coords":{"latitude":40.5,"longitude":-3.25,"altitude":600,"accuracy":25,"altitudeAccuracy":null,"heading":null,"speed":1.5}}');
        GeolocationCoordinates.prototype.toJSON = () => 'cambiado';
        eq(last.toJSON().coords.latitude, 40.5);
        "#,
    );
    js(&mut w, "g.clearWatch(2)");
    deliver(&mut w, &[DeviceEvent::Position { id: 2, fix: fix() }]);
    assert_eq!(log(&mut w), "");
}

#[test]
fn every_failure_has_its_code_and_message() {
    let (mut w, sh) = page();
    js(&mut w, "g.getCurrentPosition(ok(1), no(1)); g.getCurrentPosition(ok(2), no(2)); g.getCurrentPosition(ok(3), no(3))");
    js(&mut w, "g.watchPosition(ok(4), no(4)); g.watchPosition(ok(5), no(5)); g.getCurrentPosition(ok(6))");
    let failed = |id, error| DeviceEvent::LocationFailed { id, error };
    use LocationError::*;
    deliver(&mut w, &[failed(1, Denied), failed(2, Insecure), failed(3, Policy), failed(4, Unavailable), failed(5, Denied), failed(6, Denied)]);
    assert_eq!(
        log(&mut w),
        "1!1 User denied Geolocation|2!1 Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).|\
         3!1 Geolocation has been disabled in this document by permissions policy.|4!2 Position update is unavailable|\
         5!1 User denied Geolocation"
    );
    assert_eq!(
        js(&mut w, "[String(lastError), lastError instanceof GeolocationPositionError, lastError.TIMEOUT].join()"),
        "[object GeolocationPositionError],true,3"
    );
    // Sin permiso se acaba la que vigila; sin posicion, sigue.
    deliver(&mut w, &[DeviceEvent::Position { id: 4, fix: fix() }, DeviceEvent::Position { id: 5, fix: fix() }]);
    assert_eq!(log(&mut w), "4:40.5,-3.25");
    take(&sh);
}

#[test]
fn the_timeout_runs_from_the_permission() {
    let (mut w, sh) = page();
    js(&mut w, "g.getCurrentPosition(ok(1), no(1), { timeout: 100 }); g.watchPosition(ok(2), no(2), { timeout: 100 })");
    js(&mut w, "g.getCurrentPosition(ok(3), no(3), { timeout: 1000 }); g.getCurrentPosition(ok(4), no(4))");
    take(&sh);
    let advance = |w: &mut Window, ms: f64| {
        sh.now.set(sh.now.get() + ms);
        w.run_tasks(1000);
    };
    // Mientras se pregunta por el permiso no corre.
    advance(&mut w, 10_000.0);
    assert_eq!(log(&mut w), "");
    deliver(&mut w, &[1, 2, 3, 4].map(|id| DeviceEvent::Locating { id }));
    // La pagina no puede quitarse ni adelantar lo que no es suyo, pero si leer el reloj.
    deliver(&mut w, &[DeviceEvent::Position { id: 3, fix: fix() }]);
    advance(&mut w, 200.0);
    assert_eq!(log(&mut w), "3:40.5,-3.25|1!3 Timeout expired|2!3 Timeout expired");
    // La de una vez se abandona; la que vigila sigue.
    assert_eq!(take(&sh), [DeviceOp::StopLocating { id: 1 }]);
    advance(&mut w, 100_000.0);
    deliver(&mut w, &[1, 2, 3, 4].map(|id| DeviceEvent::Position { id, fix: fix() }));
    assert_eq!(log(&mut w), "2:40.5,-3.25|4:40.5,-3.25");
}

/// Sin plazo y sin admitir una posicion guardada, falla en cuanto se concede.
#[test]
fn a_zero_timeout_without_a_cached_position_fails_at_once() {
    let (mut w, sh) = page();
    js(&mut w, "g.getCurrentPosition(ok(1), no(1), { timeout: 0 }); g.watchPosition(ok(2), no(2), { timeout: 0 })");
    js(&mut w, "g.getCurrentPosition(ok(3), no(3), { timeout: 0, maximumAge: 1000 })");
    take(&sh);
    let events: Vec<_> = [1, 2, 3].into_iter().flat_map(|id| [DeviceEvent::Locating { id }, DeviceEvent::Position { id, fix: fix() }]).collect();
    deliver(&mut w, &events);
    assert_eq!(log(&mut w), "1!3 Timeout expired|2!3 Timeout expired|2:40.5,-3.25|3:40.5,-3.25");
    assert_eq!(take(&sh), [DeviceOp::StopLocating { id: 1 }]);
}

/// Como en Chrome, desde un marco quitado no se pide nada y `watchPosition` devuelve 0.
#[test]
fn a_removed_frame_asks_for_nothing() {
    let (mut w, sh) = page();
    let script = "const f = document.createElement('iframe'); document.body.appendChild(f);
        const other = f.contentWindow.navigator.geolocation; f.remove();
        [other.watchPosition(ok(1), no(1)), other.getCurrentPosition(ok(2), no(2))].join()";
    assert_eq!(js(&mut w, script), "0,");
    w.run_tasks(100);
    assert_eq!(log(&mut w), "");
    assert_eq!(take(&sh), []);
}

#[test]
fn a_callback_that_throws_does_not_stop_the_others() {
    let (mut w, sh) = page();
    js(&mut w, "g.getCurrentPosition(() => { throw new Error('mio'); }); g.getCurrentPosition(ok(2))");
    deliver(&mut w, &[DeviceEvent::Position { id: 1, fix: fix() }, DeviceEvent::Position { id: 2, fix: fix() }]);
    assert_eq!(log(&mut w), "2:40.5,-3.25");
    assert!(errors(&sh).iter().any(|e| e.contains("mio")), "{:?}", errors(&sh));
}

/// Mas peticiones de las que admite el navegador no salen: fallan, y con una tarea de por medio.
#[test]
fn requests_are_limited() {
    let (mut w, sh) = page();
    assert_eq!(js(&mut w, "for (let i = 1; i <= 65; i++) g.watchPosition(ok(i), no(i)); log.length"), "0");
    assert_eq!(take(&sh).len(), 64);
    w.run_tasks(100);
    assert_eq!(log(&mut w), "65!2 Position update is unavailable");
}

/// El guion se carga cuando la pagina ya ha cambiado todo lo de fabrica, y no usa nada suyo.
#[test]
fn the_script_uses_nothing_of_the_page() {
    let (mut w, _) = open("https://example.com/", true);
    js(&mut w, &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap());
    let script = "var out = ''; spy(['Geolocation', 'GeolocationCoordinates', 'GeolocationPosition', 'GeolocationPositionError']);
        const geo = navigator.geolocation;
        geo.getCurrentPosition(p => { out += p.coords.latitude + ' '; }, e => { out += e.message; }, { timeout: 5000, maximumAge: 1 });
        const id = geo.watchPosition(p => { out += p.coords.longitude + ' '; }, e => { out += e.code + ' '; }); ''";
    js(&mut w, script);
    let events = [DeviceEvent::Locating { id: 1 }, DeviceEvent::Position { id: 1, fix: fix() }, DeviceEvent::Position { id: 2, fix: fix() }];
    deliver(&mut w, &events);
    deliver(&mut w, &[DeviceEvent::LocationFailed { id: 2, error: LocationError::Denied }]);
    js(&mut w, "geo.clearWatch(id); ''");
    assert_eq!(js(&mut w, "on = false; out"), "40.5 -3.25 1 ");
    assert_eq!(js(&mut w, "String(seen)"), "");
}
