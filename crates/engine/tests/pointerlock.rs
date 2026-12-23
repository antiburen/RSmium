//! Pointer Lock con el motor entero: la prueba hace de navegador (concede, deniega y suelta).
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::{InputEvent, Modifiers, MouseButton};

/// `PointerLockResult` del protocolo.
const RELEASED: u8 = 0;
const LOCKED: u8 = 1;

/// Contesta como el navegador a lo que pidio la pagina, con `result` a las peticiones.
fn browser(t: &mut Test, result: u8) -> Vec<(u32, bool, bool)> {
    let asked = std::mem::take(&mut t.host.pointer_lock);
    for &(id, on, _) in &asked {
        t.page.pointer_lock_reply(&mut t.host, id, if on { result } else { RELEASED });
    }
    t.tick(100);
    asked
}

const PAGE: &str = "<!DOCTYPE html><style>
body { margin: 0; height: 2000px }
#a { position: absolute; left: 0; top: 0; width: 100px; height: 100px }
#b { position: absolute; left: 200px; top: 0; width: 100px; height: 100px }
</style>
<div id=a></div><div id=b></div><div id=host></div>
<script>
const log = [];
const name = e => e.target.id || e.target.nodeName;
for (const type of ['pointerdown', 'mousedown', 'mouseup', 'click', 'auxclick', 'contextmenu', 'mouseover'])
  addEventListener(type, e => log.push(type + ' ' + name(e) + ' ' + e.button + ' ' + e.clientX + ',' + e.clientY));
addEventListener('mousemove', e => log.push('move ' + name(e) + ' ' + e.movementX + ',' + e.movementY + ' ' + e.clientX + ',' + e.clientY));
addEventListener('wheel', e => log.push('wheel ' + name(e)));
document.addEventListener('pointerlockchange', () => log.push('change ' + (document.pointerLockElement && document.pointerLockElement.id)));
document.addEventListener('pointerlockerror', () => log.push('error'));
const take = () => log.splice(0).join(';');
const ask = (el, o) => el.requestPointerLock(o).then(() => log.push('ok'), e => log.push(e.name));
</script>";

fn scripted() -> Test {
    let mut t = Test::scripted();
    t.load(PAGE);
    t
}

#[test]
fn movement_is_reported_with_and_without_the_lock() {
    let mut t = scripted();
    t.move_to(10, 10).move_to(30, 15);
    assert_eq!(t.js("take().split(';').filter(x => x.startsWith('move')).join(';')"), "move a 0,0 10,10;move a 20,5 30,15");
    t.js("ask(a); 0");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, true, false)]), "{asked:?}");
    assert_eq!(t.js("take() + '|' + (document.pointerLockElement === a)"), "change a;ok|true");
    // Ni el raton normal ni lo que hay debajo cuentan: el movimiento llega relativo y los
    // eventos van al elemento bloqueado, en el sitio donde se bloqueo.
    t.move_to(250, 50);
    assert_eq!(t.js("take()"), "");
    t.input(InputEvent::MouseMotion { dx: -4, dy: 9, left: false, mods: Modifiers::default() });
    assert_eq!(t.js("take()"), "move a -4,9 30,15");
    t.click(250, 50);
    assert_eq!(t.js("take()"), "pointerdown a 0 30,15;mousedown a 0 30,15;mouseup a 0 30,15;click a 0 30,15");
    t.click_with(250, 50, MouseButton::Right, Modifiers::default());
    assert_eq!(t.js("take()"), "pointerdown a 2 30,15;mousedown a 2 30,15;mouseup a 2 30,15;contextmenu a 2 30,15;auxclick a 2 30,15");
    t.input(InputEvent::Wheel { x: 250, y: 50, dx: 0.0, dy: -1.0, precise: false, mods: Modifiers::default() });
    t.tick(1000);
    assert_eq!(t.js("take().split(';').filter(x => x.startsWith('wheel') || x.startsWith('mouseover')).join(';')"), "wheel a");
    // Otro elemento del documento: sin volver a preguntar.
    t.js("ask(b); 0");
    t.tick(100);
    assert!(t.host.pointer_lock.is_empty());
    assert_eq!(t.js("take() + '|' + document.pointerLockElement.id"), "change b;ok|b");
    // `exitPointerLock` lo suelta cuando contesta el navegador.
    assert_eq!(t.js("document.exitPointerLock(); document.pointerLockElement.id"), "b");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, false, false)]), "{asked:?}");
    assert_eq!(t.js("take() + '|' + document.pointerLockElement"), "change null|null");
    // Libre, el raton vuelve a mirar lo que hay debajo.
    t.js("scrollTo(0, 0); 0");
    t.tick(100);
    t.js("take(); 0");
    t.move_to(250, 50);
    let moved = t.js("take().split(';').filter(x => x.startsWith('move')).join(';')");
    assert!(moved.starts_with("move b "), "{moved}");
}

#[test]
fn refusals_have_their_names_and_the_browser_can_take_it_back() {
    let mut t = scripted();
    for (result, name) in [(2, "NotAllowedError"), (3, "WrongDocumentError"), (4, "SecurityError"), (5, "InUseAttributeError")] {
        t.js("ask(a); 0");
        browser(&mut t, result);
        assert_eq!(t.js("take() + '|' + document.pointerLockElement"), format!("error;{name}|null"));
    }
    // Sin estar en el documento no llega al navegador.
    t.js("ask(document.createElement('div')); 0");
    t.tick(100);
    assert!(t.host.pointer_lock.is_empty());
    assert_eq!(t.js("take()"), "error;WrongDocumentError");
    // Opciones: un diccionario; `unadjustedMovement` llega al navegador.
    t.js("ask(a, 3); 0");
    assert_eq!(t.js("take()"), "TypeError");
    t.js("ask(a, { unadjustedMovement: true }); ask(b); 0");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, true, true)]), "{asked:?}");
    assert_eq!(t.js("take()"), "change b;ok;ok");
    // Ya bloqueado, cambiar de modo se vuelve a preguntar; con el mismo modo, no.
    t.js("ask(b, { unadjustedMovement: true }); 0");
    t.tick(100);
    assert!(t.host.pointer_lock.is_empty());
    t.js("ask(b); 0");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, true, false)]), "{asked:?}");
    assert_eq!(t.js("take()"), "change b;ok;change b;ok");
    // Soltar y volver a pedirlo sin esperar la respuesta: se queda bloqueado.
    t.js("document.exitPointerLock(); ask(a); 0");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, false, _), (_, true, _)]), "{asked:?}");
    assert_eq!(t.js("take().split(';').at(-1) + '|' + document.pointerLockElement.id"), "ok|a");
    // El navegador lo quita sin que se lo pidan.
    t.page.pointer_lock_reply(&mut t.host, 0, RELEASED);
    t.tick(100);
    assert_eq!(t.js("take() + '|' + document.pointerLockElement"), "change null|null");
    // Y mientras se pide.
    t.js("ask(a); 0");
    t.page.pointer_lock_reply(&mut t.host, 0, RELEASED);
    t.tick(100);
    t.host.pointer_lock.clear();
    assert_eq!(t.js("take()"), "error;SecurityError");
}

#[test]
fn removing_the_locked_element_releases_it_and_shadow_roots_retarget() {
    let mut t = scripted();
    t.js("const root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<p id=inner>x</p>'; ask(root.getElementById('inner')); 0");
    browser(&mut t, LOCKED);
    assert_eq!(t.js("[document.pointerLockElement.id, root.pointerLockElement.id].join()"), "host,inner");
    t.js("take(); host.remove(); 0");
    let asked = browser(&mut t, LOCKED);
    assert!(matches!(asked[..], [(_, false, _)]), "{asked:?}");
    assert_eq!(t.js("take() + '|' + document.pointerLockElement"), "change null|null");
    assert_eq!(t.js("['onpointerlockchange' in document, 'onpointerlockerror' in document, 'webkitRequestPointerLock' in a].join()"), "true,true,false");
}

#[test]
fn locking_drops_the_pointer_capture_and_refuses_a_new_one() {
    let mut t = scripted();
    t.js("a.addEventListener('pointerdown', () => a.setPointerCapture(1)); a.addEventListener('lostpointercapture', () => log.push('lost')); 0");
    t.move_to(10, 10);
    let mods = Modifiers::default();
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods });
    t.input(InputEvent::MouseMove { x: 12, y: 10, left: true, mods });
    assert_eq!(t.js("take(); a.hasPointerCapture(1)"), "true");
    t.js("ask(a); 0");
    browser(&mut t, LOCKED);
    assert_eq!(t.js("a.hasPointerCapture(1)"), "false");
    t.input(InputEvent::MouseMotion { dx: 1, dy: 1, left: true, mods });
    assert_eq!(t.js("take().split(';').filter(x => x === 'lost').length"), "1");
    assert_eq!(t.js("try { a.setPointerCapture(1); 'no' } catch (e) { e.name }"), "InvalidStateError");
    assert_eq!(t.js("a.hasPointerCapture(1)"), "false");
}
