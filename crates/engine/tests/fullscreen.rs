//! Fullscreen API con el motor entero: la prueba hace de navegador (concede y quita).
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Ventana «a pantalla completa» de la prueba.
const SCREEN: (u32, u32) = (1280, 800);

/// Contesta como el navegador a lo que pidio la pagina: la respuesta y despues el tamano nuevo.
fn browser(t: &mut Test) -> Vec<(u32, bool)> {
    let asked = std::mem::take(&mut t.host.fullscreen);
    for &(id, on) in &asked {
        if id != 0 {
            let (w, h) = if on { SCREEN } else { (W, H) };
            t.page.fullscreen_reply(&mut t.host, id, on);
            t.page.resize(&mut t.host, w, h, 1.0);
        }
    }
    t.tick(100);
    t.tick(100);
    asked
}

fn at(t: &mut Test, w: u32, h: u32, x: u32, y: u32) -> (u8, u8, u8) {
    let px = raster(&t.paint(), w, h);
    pixel(&px, w, x, y)
}

const PAGE: &str = "<!DOCTYPE html><style>
body { margin: 0; background: #fff }
#wrap { position: relative; z-index: 0; transform: translate(10px, 10px); overflow: hidden; width: 40px; height: 40px }
#box { width: 30px; height: 30px; margin: 5px; background: #0f0 }
#high { position: fixed; z-index: 2147483647; left: 0; top: 0; width: 100px; height: 100px; background: #f00 }
#go { position: fixed; left: 0; top: 300px; width: 200px; height: 100px }
dialog { padding: 0; border: 0; width: 100px; height: 100px; background: #00f }
</style>
<dialog id=d></dialog>
<div id=wrap><div id=box></div></div><div id=high></div><button id=go>go</button>
<script>
const log = [];
let error = '';
go.onclick = () => box.requestFullscreen().then(() => log.push('resolved ' + innerWidth), e => error = e.name);
addEventListener('resize', () => log.push('resize ' + innerWidth));
document.addEventListener('fullscreenchange', e => log.push('change ' + e.target.id + ' ' + (document.fullscreenElement && document.fullscreenElement.id)));
document.addEventListener('fullscreenerror', e => log.push('error ' + e.target.id));
</script>";

#[test]
fn an_element_fills_the_screen_above_everything() {
    let mut t = Test::scripted();
    t.load(PAGE);
    assert_eq!(t.js("document.fullscreenEnabled + ' ' + document.fullscreenElement"), "true null");
    // Sin gesto, y con una opcion que no existe: se rechaza sin llegar al navegador.
    t.js("box.requestFullscreen().catch(e => error = e.name); 0");
    t.tick(100);
    assert_eq!(t.js("error + ' ' + log.join()"), "TypeError error box");
    t.js("log.length = 0; box.requestFullscreen({navigationUI: 'nada'}).catch(e => error = 'opcion ' + e.name); 0");
    assert_eq!(t.js("error"), "opcion TypeError");
    assert!(t.host.fullscreen.is_empty());

    t.js("log.length = 0; 0");
    t.click_on("go");
    // La respuesta aun no ha llegado: nada ha cambiado.
    assert_eq!(t.js("document.fullscreenElement + ' ' + box.matches(':fullscreen')"), "null false");
    assert_eq!(browser(&mut t).len(), 1);
    assert_eq!(t.js("log.join()"), "resize 1280,resolved 1280,change box box");
    assert_eq!(t.js("[box.matches(':fullscreen'), box.matches(':-webkit-full-screen'), box.matches(':modal'), document.fullscreen, document.webkitFullscreenElement === box].join()"), "true,true,true,true,true");
    assert_eq!(t.js("const cs = getComputedStyle(box); [cs.position, cs.marginTop, cs.boxSizing, cs.objectFit].join()"), "fixed,0px,border-box,contain");
    // Llena la ventana: fuera del contenedor que lo recortaba y lo transformaba, y por encima
    // del mayor `z-index`.
    assert_eq!(t.rect("box"), [0.0, 0.0, 1280.0, 800.0]);
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 50, 50), (0, 255, 0));
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 1270, 790), (0, 255, 0));
    // Lo que no pinta deja ver el telon, negro.
    t.js("box.style.background = 'transparent'; 0");
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 50, 50), (0, 0, 0));
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 1270, 790), (0, 0, 0));
    t.js("box.style.background = ''; 0");

    // Un dialogo modal abierto despues queda encima, aunque vaya antes en el documento.
    t.js("d.showModal(); 0");
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 640, 400), (0, 0, 255));
    assert_eq!(at(&mut t, SCREEN.0, SCREEN.1, 50, 50), (0, 229, 0), "el telon del dialogo oscurece");
    t.js("d.close(); log.length = 0; 0");

    // Salir: la pagina cambia cuando contesta el navegador.
    t.js("document.exitFullscreen().then(() => log.push('left ' + innerWidth)); 0");
    assert_eq!(t.js("document.fullscreenElement === box"), "true");
    browser(&mut t);
    assert_eq!(t.js("log.join()"), "resize 800,left 800,change box null");
    assert_eq!(t.js("box.matches(':fullscreen') + ' ' + getComputedStyle(box).position"), "false static");
    assert_eq!(at(&mut t, W, H, 50, 50), (255, 0, 0));
    assert_eq!(t.js("error = ''; document.exitFullscreen().catch(e => error = e.name); 0"), "0");
    assert_eq!(t.js("error"), "TypeError");
}

#[test]
fn the_browser_and_removal_can_take_it_away() {
    let mut t = Test::scripted();
    t.load(PAGE);
    t.click_on("go");
    browser(&mut t);
    assert_eq!(t.js("document.fullscreenElement.id"), "box");
    // El navegador la quita sin preguntar (Esc, otra pestana...).
    t.js("log.length = 0; 0");
    t.page.fullscreen_reply(&mut t.host, 0, false);
    t.page.resize(&mut t.host, W, H, 1.0);
    t.tick(100);
    assert_eq!(t.js("log.join() + ' ' + document.fullscreen"), "resize 800,change box null false");
    assert!(t.host.fullscreen.is_empty(), "{:?}", t.host.fullscreen);

    // Quitar el elemento del documento lo saca, y avisa al navegador.
    t.click_on("go");
    browser(&mut t);
    t.js("log.length = 0; wrap.remove(); 0");
    assert_eq!(t.js("String(document.fullscreenElement)"), "null");
    assert_eq!(browser(&mut t), [(0, false)]);
    assert!(t.js("log.join()").contains("change undefined null") || t.js("log.join()").contains("change  null"), "{}", t.js("log.join()"));
}

#[test]
fn nested_elements_leave_one_at_a_time() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div id=a><div id=b></div><button id=go style='width:200px;height:100px'>go</button></div>
         <script>let next = 'a'; document.addEventListener('click', () => document.getElementById(next).requestFullscreen());</script>",
    );
    t.click_on("go");
    browser(&mut t);
    // Con `a` llenando la ventana, el boton sigue en su sitio dentro de el.
    t.js("next = 'b'; 0");
    t.click_on("go");
    browser(&mut t);
    assert_eq!(t.js("document.fullscreenElement.id + ' ' + a.matches(':fullscreen') + ' ' + b.matches(':fullscreen')"), "b true true");
    // La primera salida no llega al navegador: sigue habiendo pantalla completa.
    t.js("document.exitFullscreen(); 0");
    t.tick(100);
    assert!(t.host.fullscreen.is_empty(), "{:?}", t.host.fullscreen);
    assert_eq!(t.js("document.fullscreenElement.id"), "a");
    t.js("document.exitFullscreen(); 0");
    assert_eq!(browser(&mut t).len(), 1);
    assert_eq!(t.js("String(document.fullscreenElement)"), "null");
}

#[test]
fn the_video_button_uses_the_same_full_screen() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><video id=v controls src='data:video/mp4;base64,AAAA' style='display:block;width:400px;height:300px;background:#00f'></video>
         <script>let seen = ''; v.onfullscreenchange = () => seen += (document.fullscreenElement === v) + ' ' + v.webkitDisplayingFullscreen + ';';</script>",
    );
    t.paint();
    // El ultimo boton de la barra, abajo a la derecha.
    t.click(380, 284);
    assert_eq!(browser(&mut t).len(), 1, "errores: {:?}", t.errors());
    assert_eq!(t.js("seen"), "true true;");
    assert_eq!(t.rect("v"), [0.0, 0.0, 1280.0, 800.0]);
    // A pantalla completa el boton esta en la esquina de la ventana.
    t.click(1260, 784);
    browser(&mut t);
    assert_eq!(t.js("seen"), "true true;false false;");
    assert_eq!(t.rect("v"), [0.0, 0.0, 400.0, 300.0]);
}

#[test]
fn only_real_elements_and_the_popover_backdrop_lets_clicks_through() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><button id=go style='width:200px;height:100px'>go</button><div id=p popover>p</div>
         <script>let seen = ''; go.onclick = () => other.requestFullscreen().then(() => seen = 'si', e => seen = e.name);
         const other = document.createElementNS('urn:x', 'x'); document.body.append(other);</script>",
    );
    t.click_on("go");
    t.tick(100);
    assert!(t.host.fullscreen.is_empty(), "{:?}", t.host.fullscreen);
    assert_eq!(t.js("seen"), "TypeError");
    // El telon de un popover no tapa lo de debajo a efectos del raton.
    t.js("p.showPopover(); 0");
    assert_eq!(t.js("document.elementFromPoint(10, 10).id"), "go");
}

#[test]
fn removing_the_filling_element_ends_it_even_with_others_under_it() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div id=a><button id=go style='width:200px;height:100px'>go</button></div><div id=b><button id=two style='width:200px;height:100px'>two</button></div>
         <script>const log = []; go.onclick = () => a.requestFullscreen(); a.addEventListener('click', e => { if (e.target.id === 'in') b.requestFullscreen(); });
         document.onfullscreenchange = () => log.push(String(document.fullscreenElement && document.fullscreenElement.id));
         const inside = document.createElement('button'); inside.id = 'in'; inside.textContent = 'in'; inside.style.cssText = 'width:200px;height:100px'; a.prepend(inside);</script>",
    );
    t.click_on("go");
    browser(&mut t);
    t.click_on("in");
    browser(&mut t);
    assert_eq!(t.js("log.join()"), "a,b");
    t.js("log.length = 0; b.remove(); 0");
    assert_eq!(t.js("document.fullscreenElement.id"), "a", "hasta que sale el evento, queda el de debajo");
    assert_eq!(browser(&mut t), [(0, false)]);
    assert_eq!(t.js("log.join() + ' ' + a.matches(':fullscreen')"), "null false");
}
