//! Lo que la pintura le cuenta a `performance`: primer pintado, `largest-contentful-paint`,
//! `element`, `layout-shift` y `first-input`. Con el reloj manual: se comprueba que se anota y
//! con que datos, no cuanto tarda.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Un refresco y la tarea que entrega las entradas.
fn frame(t: &mut Test) {
    t.tick(20);
    t.paint();
    t.tick(20);
}

const OBSERVE: &str = "<script>var seen = {}; for (const type of ['paint','largest-contentful-paint','element','layout-shift','first-input'])
    new PerformanceObserver(l => (seen[type] ||= []).push(...l.getEntries())).observe({ type, buffered: true });</script>";

#[test]
fn what_is_painted_is_reported_once() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/big.png", "image/png", png(300, 200, [0, 0, 200, 255]));
    t.load(&format!(
        "<!DOCTYPE html><body style='margin:0'>{OBSERVE}<p id=h elementtiming=titulo style='margin:0'>un titular</p>
         <img id=big src=big.png elementtiming=foto style='display:block;width:600px;height:400px'>"
    ));
    frame(&mut t);
    assert_eq!(t.js("performance.getEntriesByType('paint').map(e => e.name).join()"), "first-paint,first-contentful-paint");
    assert_eq!(t.js("seen.paint.length + ' ' + (seen.paint[0].startTime >= 0) + ' ' + (seen.paint[0].paintTime === seen.paint[0].startTime)"), "2 true true");
    // La imagen ampliada cuenta por sus propios pixeles (300x200), y es mayor que el texto.
    assert_eq!(
        t.js("seen['largest-contentful-paint'].map(e => [e.id, e.size, e.url.split('/').pop(), e.element === document.getElementById('big'), e.startTime === e.renderTime].join(' ')).pop()"),
        "big 60000 big.png true true"
    );
    assert_eq!(
        t.js("seen.element.map(e => [e.name, e.identifier, e.id, e.naturalWidth, e.intersectionRect.width > 0].join(' ')).sort().join('|')"),
        "image-paint foto big 300 true|text-paint titulo h 0 true"
    );
    // Se anotan una vez, y solo por el observador (no en la linea de tiempo).
    t.js("document.body.style.background = 'rgb(250, 250, 250)'");
    frame(&mut t);
    assert_eq!(t.js("seen.element.length + ' ' + seen.paint.length + ' ' + performance.getEntriesByType('element').length"), "2 2 0");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn boxes_that_move_are_scored() {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body style='margin:0;height:2000px'>{OBSERVE}<div id=box style='width:100px;height:100px;background:green'></div>"));
    frame(&mut t);
    // Desplazar y transformar no son saltos.
    t.js("scrollTo(0, 40)");
    frame(&mut t);
    t.js("document.getElementById('box').style.transform = 'translateX(50px)'");
    frame(&mut t);
    t.js("scrollTo(0, 0); document.getElementById('box').style.transform = ''");
    frame(&mut t);
    assert_eq!(t.js("(seen['layout-shift'] || []).length"), "0");
    // 60 px de hueco encima: la caja ocupa 100x160 entre antes y despues de una ventana de
    // 800x600, y se movio 60 de 800.
    t.js("var gap = document.createElement('div'); gap.style.height = '60px'; document.body.prepend(gap)");
    frame(&mut t);
    assert_eq!(
        t.js("seen['layout-shift'].map(e => [e.value.toFixed(4), e.hadRecentInput, e.sources.length, e.sources[0].node.id, e.sources[0].previousRect.y, e.sources[0].currentRect.y].join(' ')).join('|')"),
        "0.0025 false 1 box 0 60"
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

/// Las cajas que se comparan son las de cerca de la ventana: tras desplazar lejos sin ningun
/// layout hay que volver a recogerlas, o un salto alli abajo no se veria.
#[test]
fn a_shift_far_down_a_long_page_is_scored() {
    let mut t = Test::scripted();
    t.load(&format!(
        "<!DOCTYPE html><body style='margin:0;height:11000px'>{OBSERVE}<div style='height:9000px'></div><div id=gap></div><div id=box style='width:100px;height:100px;background:green'></div>"
    ));
    frame(&mut t);
    t.js("scrollTo(0, 8800)");
    frame(&mut t);
    assert_eq!(t.js("(seen['layout-shift'] || []).length"), "0");
    t.js("document.getElementById('gap').style.height = '60px'");
    frame(&mut t);
    assert_eq!(t.js("seen['layout-shift'].map(e => [e.value.toFixed(4), e.sources[0].node.id, e.sources[0].previousRect.y, e.sources[0].currentRect.y].join(' ')).join('|')"), "0.0025 box 200 260");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn the_first_input_and_the_shift_it_causes() {
    let mut t = Test::scripted();
    t.load(&format!(
        "<!DOCTYPE html><body style='margin:0'>{OBSERVE}<button id=b style='display:block;height:40px'>mover</button><div style='height:50px;background:green'></div>
         <script>document.getElementById('b').addEventListener('click', () => {{ const g = document.createElement('div'); g.style.height = '30px'; document.body.insertBefore(g, document.getElementById('b').nextSibling); }});</script>"
    ));
    frame(&mut t);
    t.click_on("b");
    frame(&mut t);
    assert_eq!(
        t.js("seen['first-input'].map(e => [e.entryType, e.name, e.processingStart >= e.startTime, e.processingEnd >= e.processingStart, e.interactionId > 0, e.cancelable].join(' ')).join('|')"),
        "first-input pointerdown true true true true"
    );
    assert_eq!(t.js("performance.getEntriesByType('first-input').length + ' ' + performance.eventCounts.get('click')"), "1 1");
    // El salto lo provoco la pulsacion, y despues de actuar no hay mas candidatos a LCP.
    assert_eq!(t.js("seen['layout-shift'].map(e => [e.hadRecentInput, e.lastInputTime > 0].join(' ')).join('|')"), "true true");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn what_a_worker_can_observe() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><script>const w = new Worker(URL.createObjectURL(new Blob([
         `postMessage([typeof PerformanceResourceTiming, typeof LayoutShift, typeof performance.eventCounts, typeof performance.navigation, PerformanceObserver.supportedEntryTypes.join()].join(';'))`])));
         w.onmessage = e => { window.seen = e.data; };</script>",
    );
    // El worker va en su hilo: se espera a su mensaje (el plazo solo es un tope).
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while t.js("String(window.seen)") == "undefined" && std::time::Instant::now() < end {
        t.settle();
        t.tick(0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(t.js("seen"), "function;undefined;undefined;undefined;mark,measure,resource");
}
