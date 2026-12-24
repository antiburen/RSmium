//! Manejadores `on*`, miembros antiguos de los eventos de usuario, `DragEvent`, las interfaces
//! tactiles y los tipos antiguos de evento. Lo esperado es lo que da Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::TrustedEvent;

#[test]
fn los_manejadores_cuelgan_de_donde_en_chrome() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
for (const n of ['onclick', 'onload', 'onpointerdown', 'onmousewheel', 'onwebkitanimationend', 'onwebkittransitionend']) {
  for (const i of [HTMLElement, SVGElement, MathMLElement, Document]) eq(i.prototype.hasOwnProperty(n), true, i.name + n);
  eq(Element.prototype.hasOwnProperty(n), false, n); eq(n in window, true, n);
}
eq('onfocusin' in document.body, false); eq('onfocusout' in window, false); eq('ontouchstart' in window, false);
const d = document.createElement('div'); d.setAttribute('onwebkitanimationend', 'window.hit = event.type'); eq(typeof d.onwebkitanimationend, 'function');
d.dispatchEvent(new Event('webkitAnimationEnd')); eq(window.hit, 'webkitAnimationEnd');
window.hit = ''; d.dispatchEvent(new Event('webkitanimationend')); eq(window.hit, '');
// Solo los eventos del navegador se ofrecen con su tipo antiguo.
d.dispatchEvent(new Event('animationend')); eq(window.hit, '');
"#,
    );
}

#[test]
fn los_eventos_del_navegador_se_ofrecen_con_su_tipo_antiguo_a_quien_solo_escucha_ese() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"var d = document.createElement('div'); document.body.append(d); var log = [];
d.onwebkitanimationend = e => log.push('d ' + e.type);
document.addEventListener('animationend', e => log.push('doc ' + e.type));
document.body.addEventListener('webkitAnimationEnd', e => log.push('body ' + e.type));"#,
    );
    js(&mut w, "d.id = 'd'");
    let d = w.document().element_by_id("d").unwrap();
    let end = TrustedEvent::Animation { kind: "animationend".into(), name: "a".into(), elapsed: 1.0, pseudo: String::new(), animation: 0 };
    w.dispatch_event(Some(d), end);
    assert_eq!(js(&mut w, "log.join()"), "d webkitAnimationEnd,body webkitAnimationEnd,doc animationend");
}

#[test]
fn which_capas_y_rueda_como_en_chrome() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
eq(new MouseEvent('mousemove').which, 1); eq(new MouseEvent('x', { button: 2 }).which, 3); eq(new MouseEvent('x', { button: -1 }).which, 0);
eq(new MouseEvent('x', { which: 7 }).which, 1); eq(new UIEvent('x', { which: 4 }).which, 0);
eq(new KeyboardEvent('keypress', { charCode: 97, keyCode: 65 }).which, 65); eq(new KeyboardEvent('keydown', { keyCode: 65 }).which, 65);
const w1 = new WheelEvent('wheel', { deltaY: 100, deltaX: -3 }); eq(w1.wheelDelta, 100); eq(w1.wheelDeltaX, -3); eq(w1.wheelDeltaY, 100);
const w2 = new WheelEvent('wheel', { deltaY: -10.7, deltaX: 2.5 }); eq(w2.wheelDelta, -10); eq(w2.wheelDeltaX, 2);
eq(new WheelEvent('wheel', { deltaY: 10, wheelDeltaY: 55 }).wheelDelta, 55);
const w3 = new WheelEvent('wheel', { wheelDeltaX: 7.9, wheelDeltaY: -7.9 }); eq([w3.deltaX, w3.deltaY, w3.wheelDeltaX, w3.wheelDelta].join(), '-7,7,7,-7');
eq(new WheelEvent('wheel', { deltaY: 1e10 }).wheelDelta, 2147483647);
eq(new PointerEvent('x').altitudeAngle, Math.PI / 2); eq(new MouseEvent('x').fromElement, null);
const a = document.createElement('a'), b = document.createElement('b'); document.body.append(a, b);
const over = new MouseEvent('mouseover', { relatedTarget: a }); b.dispatchEvent(over); eq(over.toElement, b); eq(over.fromElement, a);
const out = new MouseEvent('mouseout', { relatedTarget: a }); b.dispatchEvent(out); eq(out.toElement, a); eq(out.fromElement, b);
const p = new PointerEvent('pointerover', { relatedTarget: a }); b.dispatchEvent(p); eq(p.toElement, null);
const q = new MouseEvent('mousemove', { clientX: 9, clientY: 8 }); eq(q.layerX, 9); eq(q.layerY, 8);
"#,
    );
}

#[test]
fn drag_event_tactil_y_capacidades_de_entrada() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
const d = new DragEvent('drop'); eq(d.dataTransfer, null); eq(d instanceof MouseEvent, true);
const dt = new DataTransfer(); eq(new DragEvent('dragstart', { dataTransfer: dt }).dataTransfer, dt);
throws(() => new DragEvent('a', { dataTransfer: 1 }), 'TypeError');
eq(document.createEvent('DragEvent') instanceof DragEvent, true);
eq(new ClipboardEvent('copy', { clipboardData: dt }).clipboardData, dt); eq(new ClipboardEvent('copy').clipboardData, null);

throws(() => document.createEvent('TouchEvent'), 'NotSupportedError'); eq('createTouch' in document, false);
const t = new Touch({ identifier: 1, target: document.body, clientX: 3 });
eq(t.identifier, 1); eq(t.target, document.body); eq(t.clientX, 3); eq(t.pageY, 0); eq(t.force, 0);
const e = new TouchEvent('touchstart', { touches: [t], changedTouches: [t], shiftKey: true, bubbles: true });
eq(e instanceof UIEvent, true); eq(e.bubbles, true); eq(e.shiftKey, true); eq(e.ctrlKey, false);
eq(e.touches.length, 1); eq(e.touches[0], t); eq(e.touches.item(0), t); eq(e.touches.item(3), null); eq(e.targetTouches.length, 0); eq(e.changedTouches.length, 1);
eq(Object.prototype.toString.call(e.touches), '[object TouchList]'); eq(new TouchEvent('a').touches.length, 0);
throws(() => new Touch({ identifier: 1 }), 'TypeError'); throws(() => new TouchEvent('a', { touches: [1] }), 'TypeError');
throws(() => Object.getOwnPropertyDescriptor(Touch.prototype, 'clientX').get.call(e), 'TypeError');

const c = new InputDeviceCapabilities({ firesTouchEvents: true }); eq(c.firesTouchEvents, true);
eq(new UIEvent('x', { sourceCapabilities: c }).sourceCapabilities, c); eq(new UIEvent('x').sourceCapabilities, null);
throws(() => new UIEvent('x', { sourceCapabilities: {} }), 'TypeError');
"#,
    );
}

#[test]
fn la_captura_pide_un_puntero_conocido_y_un_elemento_en_el_documento() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
const a = document.createElement('div'); document.body.append(a);
a.setPointerCapture(1); eq(a.hasPointerCapture(1), false);
throws(() => a.setPointerCapture(77), 'NotFoundError'); throws(() => a.releasePointerCapture(77), 'NotFoundError');
throws(() => document.createElement('div').setPointerCapture(1), 'InvalidStateError');
a.releasePointerCapture(1); eq(a.hasPointerCapture(77), false); throws(() => a.setPointerCapture(), 'TypeError');
"#,
    );
}

// Lo esperado es la salida de Chrome 159.
#[test]
fn pointer_tilt_and_angles_fill_each_other_like_chrome() {
    let (mut w, _) = window_with("<!DOCTYPE html>", rsm_webapi::WindowOptions::default());
    let script = r##"(() => [{tiltX:30,tiltY:20},{tiltX:-30,tiltY:-20},{tiltX:90,tiltY:90},{azimuthAngle:1,altitudeAngle:0.5},{azimuthAngle:4,altitudeAngle:0},{azimuthAngle:7,altitudeAngle:1},{tiltY:45},{altitudeAngle:0.7853981633974483},{tiltX:45,azimuthAngle:1},{},{tiltX:0},{tiltX:200,tiltY:-10}].map(i => { const e = new PointerEvent('x', i); return JSON.stringify(i) + ' ' + [e.tiltX, e.tiltY, e.altitudeAngle, e.azimuthAngle].map(v => Object.is(v, -0) ? '-0' : String(+v.toFixed(12))).join(' '); }).join('\n'))()"##;
    assert_eq!(
        js(&mut w, script),
        r##"{"tiltX":30,"tiltY":20} 30 20 0.971911429634 0.562483730473
{"tiltX":-30,"tiltY":-20} -30 -20 0.971911429634 3.704076384063
{"tiltX":90,"tiltY":90} 90 90 0 0
{"azimuthAngle":1,"altitudeAngle":0.5} 45 57 0.5 1
{"azimuthAngle":4,"altitudeAngle":0} -90 -90 0 4
{"azimuthAngle":7,"altitudeAngle":1} 26 23 1 7
{"tiltY":45} 0 45 0.785398163397 1.570796326795
{"altitudeAngle":0.7853981633974483} 45 0 0.785398163397 0
{"tiltX":45,"azimuthAngle":1} 45 0 1.570796326795 1
{} 0 0 1.570796326795 0
{"tiltX":0} 0 0 1.570796326795 0
{"tiltX":200,"tiltY":-10} 200 -10 1.186474797446 5.832051343534"##
    );
}

/// `window.event`; lo esperado es lo que da Chrome 159 con este mismo guion.
const EVENTO_EN_CURSO: &str = r#"function probe() {
  const out = [];
  const N = e => e === undefined ? 'undef' : e === null ? 'null' : typeof e === 'object' && e && 'type' in e ? e.type : String(e);
  const d = Object.getOwnPropertyDescriptor(window, 'event');
  out.push('desc ' + [typeof d.get, typeof d.set, d.enumerable, d.configurable, d.get && d.get.name, d.set && d.set.name, 'event' in window, 'event' in Window.prototype].join(' '));
  out.push('fuera ' + N(window.event));
  const a = document.createElement('div'); document.body.appendChild(a);
  a.addEventListener('uno', e => { out.push('uno ' + N(window.event) + (window.event === e)); a.dispatchEvent(new Event('dos')); out.push('vuelta ' + N(window.event)); });
  a.addEventListener('dos', e => out.push('dos ' + N(window.event)));
  a.dispatchEvent(new Event('uno'));
  out.push('despues ' + N(window.event));
  a.onclick = function () { out.push('onclick ' + N(window.event) + ' ' + N(event)); };
  a.click();
  a.setAttribute('onfoo', 'x');
  a.setAttribute('onclick', 'window.L = event.type + " " + (window.event === event)'); a.click(); out.push('atributo ' + window.L);
  const t = new EventTarget(); t.addEventListener('tres', () => out.push('EventTarget ' + N(window.event))); t.dispatchEvent(new Event('tres'));
  a.addEventListener('obj', { handleEvent() { out.push('handleEvent ' + N(window.event)); } }); a.dispatchEvent(new Event('obj'));
  a.addEventListener('lanza', () => { throw new Error('x'); });
  window.onerror = () => { out.push('onerror ' + N(window.event)); return true; };
  a.addEventListener('lanza', () => out.push('tras lanzar ' + N(window.event)));
  a.dispatchEvent(new Event('lanza'));
  window.onerror = null;
  // Sombra: dentro no cambia.
  const h = document.createElement('div'); document.body.appendChild(h);
  const r = h.attachShadow({ mode: 'open' }); const b = document.createElement('b'); r.appendChild(b);
  b.addEventListener('s', () => out.push('en sombra ' + N(window.event)));
  r.addEventListener('s', () => out.push('en raiz ' + N(window.event)));
  h.addEventListener('s', () => out.push('en anfitrion ' + N(window.event)));
  b.dispatchEvent(new Event('s', { bubbles: true, composed: true }));
  a.addEventListener('fuera', () => b.dispatchEvent(new Event('s', { bubbles: true, composed: true }))); a.dispatchEvent(new Event('fuera'));
  // Otra ventana: la del oyente.
  const f = document.createElement('iframe'); document.body.appendChild(f);
  const w = f.contentWindow;
  w.out = out; w.N = N; w.parentWin = window;
  const g = w.eval('(function () { out.push("marco: el suyo " + N(window.event) + " el de arriba " + N(parentWin.event)); })');
  a.addEventListener('m', g); a.dispatchEvent(new Event('m'));
  const g2 = () => out.push('arriba sobre nodo del marco: ' + N(window.event) + ' marco ' + N(w.event));
  w.document.body.addEventListener('n', g2); w.document.body.dispatchEvent(new w.Event('n'));
  // Reemplazable.
  a.addEventListener('rep', () => out.push('tras asignar ' + N(window.event)));
  window.event = 'mio';
  a.dispatchEvent(new Event('rep'));
  out.push('asignado ' + N(window.event) + ' ' + JSON.stringify(Object.getOwnPropertyDescriptor(window, 'event')));
  return out.join('\n');
}
"#;

#[test]
fn window_event_como_chrome() {
    let (mut w, _) = window();
    let got = js(&mut w, &format!("{EVENTO_EN_CURSO}\nprobe()"));
    let want = r#"desc function function true true get event set event true false
fuera undef
uno unotrue
dos dos
vuelta uno
despues undef
onclick click click
atributo click true
EventTarget tres
handleEvent obj
onerror error
tras lanzar lanza
en sombra undef
en raiz undef
en anfitrion s
en sombra fuera
en raiz fuera
en anfitrion s
marco: el suyo m el de arriba undef
arriba sobre nodo del marco: n marco undef
tras asignar mio
asignado mio {"value":"mio","writable":true,"enumerable":true,"configurable":true}"#;
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    assert_eq!(got, want);
}

#[test]
fn en_los_manejadores_de_svg_el_parametro_es_evt_y_event_el_de_la_ventana() {
    let (mut w, sh) = window_with(
        "<!DOCTYPE html><svg><g id=a onclick=\"r = [evt.type, event.type, evt === event, typeof event]\"/>\
        <g id=b onclick=\"var event = 'propio'; s = [event, evt.type]\"/></svg>",
        Default::default(),
    );
    check(
        &mut w,
        r#"
        document.getElementById('a').dispatchEvent(new Event('click'));
        eq(r.join(), 'click,click,true,object');
        document.getElementById('b').dispatchEvent(new Event('click'));
        eq(s.join(), 'propio,click');
        // `event` no es un parametro: solo lo es `evt`.
        eq(document.getElementById('a').onclick.toString().split('{')[0].includes('(evt)'), true);
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}
