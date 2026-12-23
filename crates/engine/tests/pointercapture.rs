//! Captura del puntero y eventos de puntero con el raton del usuario. El orden es el de Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;

const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8><style>body{margin:0;user-select:none}div{position:absolute;left:0;width:100px;height:100px}</style>
<div id="a" style="top:0"></div><div id="b" style="top:200px"></div>
<script>
var log = [], mode = '';
const names = ['pointerover','pointerenter','pointerdown','pointermove','pointerup','pointerout','pointerleave','gotpointercapture','lostpointercapture',
  'mouseover','mouseenter','mousedown','mousemove','mouseup','mouseout','mouseleave','click','auxclick'];
for (const el of [a, b, document.body]) for (const n of names) el.addEventListener(n, e => { if (e.target === el) log.push(n + ':' + (el.id || 'body')); });
document.addEventListener('lostpointercapture', e => { if (e.target === document) log.push('lost:document'); });
a.addEventListener('pointerdown', e => { if (mode) { a.setPointerCapture(e.pointerId); log.push('set ' + a.hasPointerCapture(1) + ' ' + b.hasPointerCapture(1)); } });
a.addEventListener('gotpointercapture', () => { if (mode === 'remove') a.remove(); });
</script>"#;

fn page() -> Test {
    let mut t = Test::scripted();
    t.load(PAGE);
    t
}

/// El motor avisa de un movimiento donde se pulsa antes de pulsar.
const AT: &str = "pointermove:a mousemove:a ";

/// Pulsa en `a`, pasa por `path` con el boton pulsado y suelta en el ultimo punto.
fn drag(t: &mut Test, mode: &str, path: &[(i32, i32)]) -> String {
    t.move_to(500, 500);
    t.move_to(50, 50);
    t.js(&format!("log = []; mode = '{mode}'"));
    let mods = Modifiers::default();
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 50, y: 50, clicks: 1, mods });
    for &(x, y) in path {
        t.input(InputEvent::MouseMove { x, y, left: true, mods });
    }
    let (x, y) = path.last().copied().unwrap_or((50, 50));
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x, y, mods });
    t.js("log.join(' ')")
}

#[test]
fn sin_captura_los_eventos_siguen_al_raton() {
    let mut t = page();
    let got = drag(&mut t, "", &[(50, 250)]);
    let want = "pointerdown:a mousedown:a pointerout:a pointerleave:a pointerover:b pointerenter:b mouseout:a mouseleave:a mouseover:b mouseenter:b \
                pointermove:b mousemove:b pointerup:b mouseup:b";
    assert!(got.starts_with(&format!("{AT}{want}")), "{got}");
}

#[test]
fn con_captura_todo_va_al_elemento_hasta_soltar() {
    let mut t = page();
    // Soltada, los eventos vuelven a lo que hay debajo.
    assert_eq!(
        drag(&mut t, "cap", &[(50, 250)]),
        format!(
            "{AT}pointerdown:a set true false mousedown:a gotpointercapture:a pointermove:a mousemove:a pointerup:a mouseup:a lostpointercapture:a click:a \
             pointerout:a pointerleave:a pointerover:b pointerenter:b mouseout:a mouseleave:a mouseover:b mouseenter:b pointermove:b mousemove:b"
        )
    );
}

#[test]
fn la_captura_fuera_de_todo_y_sin_moverse() {
    let mut t = page();
    let got = drag(&mut t, "cap", &[(700, 700), (50, 50)]);
    let want = "pointerdown:a set true false mousedown:a gotpointercapture:a pointermove:a mousemove:a pointermove:a mousemove:a pointerup:a mouseup:a lostpointercapture:a click:a";
    assert!(got.starts_with(&format!("{AT}{want}")), "{got}");
    let got = drag(&mut t, "cap", &[]);
    let want = "pointerdown:a set true false mousedown:a gotpointercapture:a pointerup:a mouseup:a lostpointercapture:a click:a";
    assert!(got.starts_with(&format!("{AT}{want}")), "{got}");
}

#[test]
fn los_avisos_de_captura_como_en_chrome() {
    let mut t = page();
    t.js("var seen = []; for (const n of ['gotpointercapture','lostpointercapture']) document.addEventListener(n, e => seen.push([e.type, e.bubbles, e.cancelable, e.composed, e.button, e.buttons, e.pressure, e.pointerType].join(':')))");
    drag(&mut t, "cap", &[(50, 60)]);
    assert_eq!(t.js("seen.join(' ')"), "gotpointercapture:true:false:true:-1:1:0:mouse lostpointercapture:true:false:true:0:0:0:mouse");
}

#[test]
fn quitar_del_documento_al_que_captura_avisa_al_documento() {
    let mut t = page();
    let got = drag(&mut t, "remove", &[(50, 250), (50, 260)]);
    assert!(got.starts_with(&format!("{AT}pointerdown:a set true false mousedown:a gotpointercapture:a lost:document ")), "{got}");
    assert!(got.contains("pointerup:b mouseup:b"), "{got}");
}

#[test]
fn los_datos_del_puntero_como_en_chrome() {
    let mut t = page();
    t.js("var seen = []; for (const n of ['pointermove','mousemove','pointerdown','mousedown','wheel']) document.addEventListener(n, e => seen.push([e.type, e.button, e.buttons, e.which, e.toElement && e.toElement.id, e.sourceCapabilities && e.sourceCapabilities.firesTouchEvents, e.wheelDelta].join(':')), {passive: true})");
    t.move_to(50, 50);
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 50, y: 50, clicks: 1, mods: Modifiers::default() });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 50, y: 50, mods: Modifiers::default() });
    t.input(InputEvent::Wheel { x: 50, y: 50, dx: 0.0, dy: -1.0, precise: false, mods: Modifiers::default() });
    let got = t.js("seen.join(' ')");
    // Tipo, button, buttons, which, toElement, sourceCapabilities y wheelDelta.
    for want in [
        "pointermove:-1:0:0::: mousemove:0:0:0:a:false:",
        "pointerdown:0:1:1::: mousedown:0:1:1:a:false:",
        "pointermove:-1:1:0::: mousemove:0:1:1:a:false:",
        "wheel:0:0:0:a::-120",
    ] {
        assert!(got.contains(want), "{want}: {got}");
    }
}
