//! Marcos: lo que un documento pide para los suyos, el hueco que les deja al pintar y los
//! mensajes con otras ventanas.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;
use std::time::Duration;

#[test]
fn message_changes_are_painted() {
    let mut t = Test::scripted_composited();
    t.load("<!DOCTYPE html><body><p id=p></p><script>addEventListener('message', e => { document.getElementById('p').textContent = 'dicho: ' + e.data + ' ' + e.origin; });</script>");
    assert!(t.page.commit(&mut t.host).is_some_and(|c| c.frame.is_some()));
    assert!(t.page.commit(&mut t.host).is_some_and(|c| c.frame.is_none()));
    t.host.damage.clear();
    t.page.frame_message(&mut t.host, WindowRef::Child(3), "https://otro.test", &text("hola"), &[]);
    assert_eq!(t.js("document.getElementById('p').textContent"), "dicho: hola https://otro.test");
    assert!(!t.host.damage.is_empty());
    assert!(t.page.commit(&mut t.host).is_some_and(|c| c.frame.is_some()));
}

/// Un cambio que solo toca texto (sin estilos que dependan de el) tambien se coloca y se pinta.
#[test]
fn text_only_changes_are_laid_out() {
    for composited in [true, false] {
        for html in ["<!DOCTYPE html><body><p id=p></p>", "<!DOCTYPE html><body><p id=p>a</p>"] {
            let mut t = if composited { Test::scripted_composited() } else { Test::scripted() };
            t.load(html);
            if composited {
                t.page.commit(&mut t.host);
                t.page.commit(&mut t.host);
            } else {
                t.paint();
            }
            t.host.damage.clear();
            t.js("document.getElementById('p').textContent = 'un texto bastante mas largo'");
            assert!(!t.host.damage.is_empty(), "{html} composited={composited}");
            assert!(t.rect("p")[3] > 0.0);
            t.host.damage.clear();
            t.js("document.getElementById('p').firstChild.data = 'otro'; ");
            assert!(!t.host.damage.is_empty(), "{html} composited={composited}");
            t.host.damage.clear();
            t.js("document.getElementById('p').firstChild.remove()");
            assert!(!t.host.damage.is_empty(), "{html} composited={composited}");
            assert_eq!(t.rect("p")[3], 0.0);
        }
    }
}

/// Carga un documento sin esperar a que termine: con marcos sin resolver no termina.
fn open(t: &mut Test, html: &str) {
    let mut h = head("https://example.test/dir/page.html", "text/html; charset=utf-8");
    h.headers = t.headers.clone();
    t.page.load_document(&mut t.host, &h, t.script.clone());
    t.page.document_data(&mut t.host, html.as_bytes());
    t.page.document_end(&mut t.host, false);
    for _ in 0..3 {
        t.serve();
        t.tick(0);
    }
}

/// Una cadena en el formato de los mensajes entre ventanas.
fn text(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut v = vec![4];
    v.extend(5f64.to_bits().to_le_bytes());
    v.push(5);
    v.extend((units.len() as u32).to_le_bytes());
    v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    v
}

fn frame_url(t: &Test, i: usize) -> &str {
    &t.host.frame_loads[i].1.url
}

/// Lo que el documento pide al anfitrion para cada `<iframe>`: que cargar, con que nombre y
/// aislamiento, y cuando deja de existir.
#[test]
fn iframes_ask_the_host_for_their_documents() {
    let mut t = Test::scripted();
    open(
        &mut t,
        "<!DOCTYPE html><meta name=referrer content=no-referrer><body>
         <iframe id=a src='/mapa?x=1' name=mapa sandbox='allow-scripts allow-forms'></iframe>
         <iframe id=b srcdoc='<p>hola</p>' src='https://ignorada.test/'></iframe>
         <iframe id=c></iframe>
         <iframe id=d src='javascript:alert(1)'></iframe>
         <iframe id=e src='data:text/html,<b>x</b>' referrerpolicy=origin></iframe>
         <iframe id=f src='ftp://viejo.test/'></iframe>",
    );
    let urls: Vec<&str> = (0..6).map(|i| frame_url(&t, i)).collect();
    assert_eq!(urls, ["https://example.test/mapa?x=1", "about:srcdoc", "about:blank", "about:blank", "data:text/html,<b>x</b>", "about:blank"]);
    let a = &t.host.frame_loads[0].1;
    assert_eq!((a.name.as_str(), a.sandbox.as_deref(), a.srcdoc.as_deref()), ("mapa", Some("allow-scripts allow-forms"), None));
    assert_eq!(a.referrer_policy, Some(ReferrerPolicy::NoReferrer));
    assert_eq!(t.host.frame_loads[1].1.srcdoc.as_deref(), Some("<p>hola</p>"));
    assert_eq!(t.host.frame_loads[4].1.referrer_policy, Some(ReferrerPolicy::Origin));
    // Cada marco tiene su clave, la misma con la que `contentWindow` habla de el.
    let mut keys: Vec<u32> = t.host.frame_loads.iter().map(|f| f.0).collect();
    keys.dedup();
    assert_eq!(keys.len(), 6);

    // El `load` de la ventana espera a los marcos; el de cada elemento llega con el aviso.
    assert_ne!(t.host.states.last(), Some(&LoadState::Complete));
    t.js("window.cargas = []; for (const f of document.querySelectorAll('iframe')) f.addEventListener('load', () => cargas.push(f.id)); addEventListener('load', () => cargas.push('ventana'));");
    for k in keys.clone() {
        t.page.frame_loaded(&mut t.host, k);
    }
    t.settle();
    assert_eq!(t.js("cargas.join()"), "a,b,c,d,e,f,ventana");
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));

    // Cambiar `src` vuelve a cargar; otro atributo, no. Quitar el elemento retira el marco.
    let n = t.host.frame_loads.len();
    t.js("document.getElementById('a').className = 'x'; document.getElementById('c').setAttribute('src', 'otra.html')");
    assert_eq!(t.host.frame_loads.len(), n + 1);
    assert_eq!((t.host.frame_loads[n].0, frame_url(&t, n)), (keys[2], "https://example.test/dir/otra.html"));
    assert!(!t.host.frame_loads[n].1.replace);
    t.js("document.getElementById('a').remove()");
    assert_eq!(t.host.frame_detached, [keys[0]]);
    // Un marco creado por script, y uno que nunca entra en el documento.
    t.js("const s = document.createElement('iframe'); s.src = 'https://otro.test/x'; window.suelto = document.createElement('iframe'); suelto.src = '/nunca'; document.body.append(s)");
    assert_eq!(frame_url(&t, n + 1), "https://otro.test/x");
    assert_eq!(t.host.frame_loads.len(), n + 2);
    assert_eq!(t.js("String(suelto.contentWindow) + ' ' + (s.contentWindow !== null) + ' ' + s.contentDocument + ' ' + length"), "null true null 6");
}

/// `<embed>` y `<object>` son marcos solo para un PDF: por su `type` o, sin el, por la ruta.
/// Lo demas sigue sin complementos (y `<object>` muestra su contenido alternativo).
#[test]
fn pdf_embeds_and_objects_are_frames() {
    use rsm_engine::compose::Composer;
    let mut t = Test::scripted_composited();
    open(
        &mut t,
        "<!DOCTYPE html><body style='margin:0'>
         <embed src='/a.pdf' style='display:block;width:200px;height:100px'>
         <object data='/b' type='application/pdf; x=1' width=150 height=80 style='display:block'>alternativo</object>
         <embed src='/c.PDF?d=1#p=2' type=''>
         <embed src='/d' type='text/pdf' sandbox='allow-scripts' loading=lazy>
         <embed src='/e.pdf' type='image/png'>
         <object data='/f.html'><p id=alt>alt</p></object>
         <embed src='/g.pdfx'>
         <embed type='application/pdf'>
         <object src='/h.pdf'></object>",
    );
    let urls: Vec<&str> = (0..t.host.frame_loads.len()).map(|i| frame_url(&t, i)).collect();
    assert_eq!(urls, ["https://example.test/a.pdf", "https://example.test/b", "https://example.test/c.PDF?d=1#p=2", "https://example.test/d"]);
    // Sin `sandbox` ni `srcdoc`, que son de `<iframe>`.
    assert_eq!(t.host.frame_loads[3].1.sandbox, None);
    // Ocupan su caja como un `<iframe>`; `<object>` con su `width` y `height`.
    let frame = t.page.commit(&mut t.host).and_then(|c| c.frame).expect("fotograma");
    let mut c = Composer::default();
    c.commit(frame, None, std::time::Instant::now());
    let rects: Vec<(i32, i32, i32, i32)> = c.frames().iter().map(|f| (f.rect.x, f.rect.y, f.rect.w, f.rect.h)).collect();
    assert!(rects.contains(&(0, 0, 200, 100)) && rects.contains(&(0, 100, 150, 80)), "{rects:?}");
    // Cambiar el tipo deja de ser un PDF: el marco se retira.
    let key = t.host.frame_loads[0].0;
    t.js("document.querySelector('embed').type = 'image/png'");
    t.serve();
    t.tick(0).paint();
    assert!(t.host.frame_detached.contains(&key), "{:?}", t.host.frame_detached);
}

/// Sin scripts tambien hay marcos; `loading=lazy` espera a estar cerca de lo visible.
#[test]
fn lazy_frames_wait_until_near_the_viewport() {
    let mut t = Test::new();
    open(&mut t, "<!DOCTYPE html><iframe src='/a' loading=lazy></iframe>");
    assert_eq!(t.host.frame_loads.len(), 1, "sin scripts no se aplaza nada");
    let mut t = Test::scripted();
    open(
        &mut t,
        "<!DOCTYPE html><body style='margin:0'><iframe id=cerca src='/cerca' loading=lazy></iframe><div style='height:6000px'></div><iframe id=lejos src='/lejos' loading=lazy></iframe>",
    );
    assert_eq!(t.host.frame_loads.len(), 1);
    assert_eq!(frame_url(&t, 0), "https://example.test/cerca");
    t.js("scrollTo(0, 5800)");
    t.tick(50).paint();
    t.tick(50);
    assert_eq!(t.host.frame_loads.len(), 2);
    assert_eq!(frame_url(&t, 1), "https://example.test/lejos");
}

/// El hueco del marco en lo grabado: su caja de contenido, lo que la recorta y lo que el
/// documento pinta encima, que se mueve con el desplazamiento si no es fijo.
#[test]
fn frame_slots_follow_scroll_and_report_covers() {
    use rsm_engine::compose::Composer;
    use rsm_gfx::IRect;
    let mut t = Test::composited();
    open(
        &mut t,
        "<!DOCTYPE html><body style='margin:0'>
         <div style='height:100px'></div>
         <div style='width:250px;height:120px;overflow:hidden;margin-left:50px'>
           <iframe src='/a' style='display:block;border:5px solid black;padding:10px;width:300px;height:200px'></iframe>
         </div>
         <div style='position:fixed;left:0;top:0;width:800px;height:120px;background:green'></div>
         <div style='position:absolute;left:60px;top:150px;width:20px;height:20px;background:blue'></div>
         <div style='height:3000px'></div>",
    );
    let key = t.host.frame_loads[0].0;
    let frame = t.page.commit(&mut t.host).and_then(|c| c.frame).expect("fotograma");
    let mut c = Composer::default();
    let now = std::time::Instant::now();
    c.commit(frame, None, now);
    let placed = c.frames();
    assert_eq!(placed.len(), 1);
    let f = &placed[0];
    // La caja de contenido: sin el borde ni el relleno.
    assert_eq!((f.key, f.rect), (key, IRect::new(65, 115, 300, 200)));
    // Recortada por el ancestro con `overflow: hidden`.
    assert_eq!(f.clip, IRect::new(65, 115, 235, 105));
    // Encima tiene la barra fija (5 px) y el cuadro azul; las marcas llevan un pixel de margen.
    let covered = |x: i32, y: i32| f.covers.iter().any(|r| x >= r.x && y >= r.y && x < r.right() && y < r.bottom());
    assert!(covered(100, 117) && covered(70, 160) && !covered(200, 180), "{:?}", f.covers);

    // Al desplazar el documento el marco sube; la barra fija no, y lo tapa mas.
    c.order(rsm_engine::compose::ScrollOrder { serial: 1, to: (0.0, 60.0), glide: None, by: None }, now);
    let f = &c.frames()[0];
    assert_eq!(f.rect, IRect::new(65, 55, 300, 200));
    let covered = |x: i32, y: i32| f.covers.iter().any(|r| x >= r.x && y >= r.y && x < r.right() && y < r.bottom());
    assert!(covered(200, 100) && covered(70, 100) && !covered(200, 150), "{:?}", f.covers);
    // Sin marcos no hay nada que colocar ni que calcular.
    let mut t = Test::composited();
    t.load("<!DOCTYPE html><p>sin marcos");
    let mut c = Composer::default();
    c.commit(t.page.commit(&mut t.host).and_then(|c| c.frame).unwrap(), None, now);
    assert!(c.frames().is_empty());
}

/// `postMessage` a otras ventanas sale serializado hacia el anfitrion, con el destino y el
/// origen exigido; lo que no se puede clonar lanza `DataCloneError`.
#[test]
fn messages_to_other_windows_go_through_the_host() {
    let mut t = Test::scripted();
    open(&mut t, "<!DOCTYPE html><iframe id=f src='/a'></iframe><script>var f = document.getElementById('f');</script>");
    let key = t.host.frame_loads[0].0;
    // En la ventana de nivel superior, `parent` y `top` son ella misma.
    assert_eq!(t.js("(parent === window) + ' ' + (top === self) + ' ' + (f.contentWindow === f.contentWindow) + ' ' + (f.contentWindow.parent === window) + ' ' + (f.contentWindow.top === window)"), "true true true true true");
    t.js("f.contentWindow.postMessage({ n: 1, lista: [true, null, 'x'] }, 'https://otro.test/ruta'); f.contentWindow.postMessage('todos', '*'); f.contentWindow.postMessage('mio')");
    let m = &t.host.messages;
    assert_eq!(m.len(), 3);
    assert_eq!((m[0].0.clone(), m[0].1.as_str()), (WindowRef::Child(key), "https://otro.test"));
    assert_eq!((m[1].1.as_str(), m[2].1.as_str()), ("*", "https://example.test"));
    for bad in ["() => 1", "Symbol('s')", "document.body", "window"] {
        assert_eq!(t.js(&format!("try {{ f.contentWindow.postMessage({bad}, '*'); 'paso' }} catch (e) {{ e.name }}")), "DataCloneError", "{bad}");
    }
    assert_eq!(t.js("try { f.contentWindow.postMessage(1, 'no es un origen'); 'paso' } catch (e) { e.name }"), "SyntaxError");
    // Un buffer transferido se mueve: aqui queda vacio.
    assert_eq!(t.js("const ab = new ArrayBuffer(4); f.contentWindow.postMessage(ab, '*', [ab]); ab.byteLength"), "0");
    assert_eq!(t.host.messages.len(), 4);

    // Lo recibido se reconstruye: tipos, referencias repetidas y ciclos.
    t.js("f.contentWindow.postMessage((() => { const o = { f: new Date(7), m: new Map([['k', new Set([1])]]), b: new Uint8Array([1, 2, 255]).buffer, g: 12n, u: undefined, nan: NaN, e: new RangeError('mal') }; o.yo = o; o.dos = [o.f, o.f]; return o; })(), '*')");
    let data = t.host.messages.pop().unwrap().2;
    t.js("window.visto = null; addEventListener('message', e => { visto = e; })");
    t.page.frame_message(&mut t.host, WindowRef::Child(key), "https://otro.test", &data, &[]);
    assert_eq!(
        t.js("const d = visto.data; [visto.origin, visto.source === f.contentWindow, d.f.getTime(), d.m.get('k').has(1), new Uint8Array(d.b).join(), d.g === 12n, 'u' in d && d.u === undefined, Number.isNaN(d.nan), d.e instanceof RangeError && d.e.message, d.yo === d, d.dos[0] === d.f && d.dos[1] === d.f, visto.isTrusted].join(' ')"),
        "https://otro.test true 7 true 1,2,255 true true true mal true true true"
    );
    // Basura de un renderer hostil: se descarta sin romper nada.
    t.page.frame_message(&mut t.host, WindowRef::Top, "https://otro.test", &[99, 1, 2], &[]);
    t.page.frame_message(&mut t.host, WindowRef::Top, "https://otro.test", &[4], &[]);
    assert!(t.errors().is_empty(), "{:?}", t.errors());

    // Navegar otra ventana y los destinos con nombre los resuelve el anfitrion.
    t.js("f.contentWindow.location = '/nueva'; f.contentWindow.location.replace('https://otro.test/b')");
    let n = &t.host.frame_navigations;
    assert_eq!((n[0].0.clone(), n[0].2.url.as_str(), n[0].2.replace), (Some(WindowRef::Child(key)), "https://example.test/nueva", false));
    assert_eq!((n[1].2.url.as_str(), n[1].2.replace), ("https://otro.test/b", true));
}

/// Dentro de un marco: `parent` y `top` son otras ventanas, el origen es el que dice el
/// anfitrion y el lienzo no tiene fondo propio.
#[test]
fn a_page_that_is_a_frame() {
    let mut t = Test::scripted();
    t.page.set_frame(FrameOptions {
        depth: 2,
        origin: "https://padre.test".into(),
        base: "https://padre.test/dir/pagina".into(),
        name: "caja".into(),
        ..FrameOptions::default()
    });
    t.page.set_sandbox(false, true);
    t.load_as("about:srcdoc", "text/html", b"<!DOCTYPE html><a id=a href='rel'>x</a><form id=fo method=post action='/envio'><button id=bo>enviar</button></form><a id=arriba target=_top href='/fuera'>salir</a><script>parent.postMessage('hola', '*'); top.postMessage('arriba', 'https://cima.test');</script>");
    assert_eq!(
        t.js("[origin, name, parent !== window, top !== window, parent !== top, parent.parent === top, top.top === top, frameElement, document.getElementById('a').href, (() => { try { return typeof parent.document } catch (e) { return e.name } })(), parent.closed].join(' ')"),
        "https://padre.test caja true true true true true  https://padre.test/dir/rel SecurityError false"
    );
    let m = &t.host.messages;
    assert_eq!((m[0].0.clone(), m[0].1.as_str(), m[1].0.clone(), m[1].1.as_str()), (WindowRef::Parent, "*", WindowRef::Top, "https://cima.test"));
    // Sin fondo propio: deja ver lo que hay debajo.
    assert_eq!(t.paint().background, rsm_gfx::Color::TRANSPARENT);
    // `allow-forms` ausente: el envio no sale.
    t.js("document.getElementById('fo').submit()");
    t.tick(10);
    assert!(t.host.navigations.is_empty() && t.host.frame_navigations.is_empty());
    // Se niega antes del evento `submit`, como Chrome: el aviso sale en la consola de la pagina.
    assert!(t.host.console.iter().any(|c| c.1.contains("allow-forms")), "{:?}", t.host.console);
    // `target=_top` se pide al anfitrion, que decide si el marco puede.
    t.js("document.getElementById('arriba').click()");
    t.tick(10);
    let n = &t.host.frame_navigations;
    assert_eq!((n[0].0.clone(), n[0].1.as_str(), n[0].2.url.as_str()), (None, "_top", "https://padre.test/fuera"));
    // En un marco de primer nivel, el padre es la ventana superior.
    let mut t = Test::scripted();
    t.page.set_frame(FrameOptions { depth: 1, origin: "null".into(), ..FrameOptions::default() });
    t.load_as("https://aislado.test/", "text/html", b"<!DOCTYPE html><script>parent.postMessage(1, '*')</script>");
    assert_eq!(t.js("[origin, parent === top, parent !== window].join(' ')"), "null true true");
    assert_eq!(t.host.messages[0].0, WindowRef::Top);
    assert_eq!(t.js("try { localStorage.x = 1; 'paso' } catch (e) { e.name }"), "SecurityError");
}

/// Un marco con `display: none` se anuncia como no mostrado; salirse de la vista, no.
#[test]
fn hidden_frames_are_reported() {
    let mut t = Test::scripted_composited();
    open(&mut t, "<!DOCTYPE html><body><div id=d><iframe src='/a'></iframe></div><div style='height:9000px'>");
    let key = t.host.frame_loads[0].0;
    t.page.commit(&mut t.host);
    t.js("scrollTo(0, 8000)");
    t.page.commit(&mut t.host);
    assert!(t.host.frame_rendered.is_empty());
    t.js("document.getElementById('d').style.display = 'none'");
    t.page.commit(&mut t.host);
    t.js("document.getElementById('d').style.display = ''");
    t.page.commit(&mut t.host);
    assert_eq!(t.host.frame_rendered, [(key, false), (key, true)]);
}

/// `<iframe scrolling=no>`: el documento del marco no reserva barras ni se desplaza con la
/// rueda, pero un script si puede desplazarlo.
#[test]
fn frames_without_scrollbars() {
    for no_scrollbars in [false, true] {
        let mut t = Test::scripted();
        t.page.set_frame(FrameOptions {
            depth: 1,
            origin: "https://padre.test".into(),
            base: String::new(),
            name: String::new(),
            no_scrollbars,
            ..FrameOptions::default()
        });
        t.load("<!DOCTYPE html><body style='margin:0'><div style='width:3000px;height:3000px'></div>");
        t.input(InputEvent::Wheel { x: 100, y: 100, dx: 0.0, dy: -1.0, precise: true, mods: Default::default() });
        let wheel = t.page.scroll_position().1;
        let script = t.js("scrollTo(0, 50); scrollY");
        assert_eq!((wheel > 0.0, script.as_str()), (!no_scrollbars, "50"), "scrolling=no {no_scrollbars}");
    }
}

/// Un `<frameset>` reparte la ventana entre sus `<frame>` como una rejilla: `cols="18,82"` (sin
/// `*`, en proporcion), `rows="100,*"` anidado, y el borde entre marcos (`border`).
#[test]
fn frameset_divides_the_window_between_its_frames() {
    use rsm_engine::compose::Composer;
    use rsm_gfx::IRect;
    let place = |html: &str| {
        let mut t = Test::scripted_composited();
        open(&mut t, html);
        let keys: Vec<u32> = t.host.frame_loads.iter().map(|f| f.0).collect();
        let mut c = Composer::default();
        c.commit(t.page.commit(&mut t.host).and_then(|c| c.frame).expect("fotograma"), None, std::time::Instant::now());
        let rects: Vec<IRect> = keys.iter().map(|k| c.frames().iter().find(|f| f.key == *k).expect("marco colocado").rect).collect();
        (t, rects)
    };
    let (mut t, rects) = place(
        "<!DOCTYPE html><html><head><title>t</title></head>
         <frameset cols='18,82' border=0><frame src='menu.html' name=menu>
           <frameset rows='100,*'><frame src='arriba.html'><frame src='main.html' name=main></frameset>
         </frameset><noframes><p>sin marcos</p></noframes></html>",
    );
    assert_eq!(rects, [IRect::new(0, 0, 144, 600), IRect::new(144, 0, 656, 100), IRect::new(144, 100, 656, 500)]);
    let urls: Vec<&str> = (0..3).map(|i| frame_url(&t, i)).collect();
    assert_eq!(urls, ["https://example.test/dir/menu.html", "https://example.test/dir/arriba.html", "https://example.test/dir/main.html"]);
    // Son marcos para la ventana, con su nombre y su `load`; `<noframes>` no se ve.
    assert_eq!(t.js("[length, frames[0] === document.querySelector('frame').contentWindow, document.querySelector('frame').contentWindow !== null, menu === frames[0], String(document.querySelector('frame'))].join()"), "3,true,true,true,[object HTMLFrameElement]");
    assert_eq!(
        t.js("const f = document.querySelector('frame'); f.noResize = true; [f.name, f.src, f.getAttribute('noresize'), f.contentDocument].join()"),
        // Hasta que carga, el documento inicial en blanco (mismo origen), como en Chrome.
        "menu,https://example.test/dir/menu.html,,[object HTMLDocument]"
    );
    t.js("window.cargas = []; for (const f of document.querySelectorAll('frame')) f.addEventListener('load', () => cargas.push(f.name || 'sin'));");
    for k in t.host.frame_loads.iter().map(|f| f.0).collect::<Vec<_>>() {
        t.page.frame_loaded(&mut t.host, k);
    }
    t.settle();
    assert_eq!(t.js("cargas.join()"), "menu,sin,main");
    // Un enlace con `target` lleva al marco por su nombre, como con un `<iframe>`.
    let n = t.host.frame_navigations.len();
    t.js("const a = document.createElement('a'); a.href = 'otra.html'; a.target = 'main'; document.body.append(a); a.click()");
    let nav = t.host.frame_navigations.get(n).map(|(w, name, r)| (w.clone(), name.clone(), r.url.clone()));
    let main = t.host.frame_loads[2].0;
    assert!(
        matches!(&nav, Some((w, name, url)) if url == "https://example.test/dir/otra.html" && (*w == Some(WindowRef::Child(main)) || name == "main")),
        "{nav:?}"
    );

    // Sin `border`, 6 px entre marcos; los porcentajes y los `*` se reparten lo que queda.
    let (_, rects) = place("<!DOCTYPE html><frameset rows='25%,*,2*'><frame><frame><frame></frameset>");
    assert_eq!(rects, [IRect::new(0, 0, 800, 147), IRect::new(0, 153, 800, 147), IRect::new(0, 306, 800, 294)]);
}

/// Lo que un `<frame>` pide al anfitrion es lo mismo que pediria un `<iframe>` (asi pasa por las
/// mismas politicas del navegador), salvo lo que un `<frame>` no tiene: `sandbox` y `srcdoc`.
#[test]
fn frame_asks_the_host_like_an_iframe() {
    // En un documento normal `<frame>` no se crea (el analizador lo descarta); por DOM, si.
    let mut t = Test::scripted();
    open(&mut t, "<!DOCTYPE html><meta name=referrer content=origin><body>");
    t.js("const f = document.createElement('frame'); for (const [k, v] of [['src', 'https://otro.test/x'], ['name', 'n'], ['sandbox', ''], ['srcdoc', '<p>no</p>'], ['referrerpolicy', 'no-referrer'], ['loading', 'lazy'], ['style', 'margin-top:5000px']]) f.setAttribute(k, v); document.body.append(f)");
    assert_eq!(t.host.frame_loads.len(), 1);
    let frame = format!("{:?}", t.host.frame_loads[0].1);
    let mut plain = Test::scripted();
    open(&mut plain, "<!DOCTYPE html><meta name=referrer content=origin><body><iframe src='https://otro.test/x' name=n referrerpolicy=no-referrer></iframe>");
    assert_eq!(frame, format!("{:?}", plain.host.frame_loads[0].1), "frame frente a iframe sin sandbox ni srcdoc");
    assert!(frame.contains("otro.test") && frame.contains("sandbox: None") && frame.contains("srcdoc: None"), "{frame}");
}

/// `marginwidth`/`marginheight`: el elemento del marco los pide al anfitrion y el documento del
/// marco los aplica a su `body`, por debajo de los estilos del documento.
#[test]
fn frame_margins_reach_the_body() {
    let mut t = Test::scripted();
    open(&mut t, "<!DOCTYPE html><iframe src=a marginwidth=0 marginheight=' 12px'></iframe><iframe src=b marginwidth=-3></iframe><iframe src=c></iframe>");
    let margins: Vec<_> = t.host.frame_loads.iter().map(|f| f.1.margin).collect();
    assert_eq!(margins, [(Some(0), Some(12)), (None, None), (None, None)]);
    let body = |margin: (Option<u32>, Option<u32>), html: &str| {
        let mut t = Test::scripted();
        t.page.set_frame(FrameOptions { depth: 1, origin: "https://padre.test".into(), margin, ..FrameOptions::default() });
        t.load(html);
        t.js("const s = getComputedStyle(document.body); [s.marginTop, s.marginRight, s.marginBottom, s.marginLeft].join(' ')")
    };
    assert_eq!(body((Some(0), Some(0)), "<p>x"), "0px 0px 0px 0px");
    assert_eq!(body((Some(3), None), "<p>x"), "8px 3px 8px 3px");
    assert_eq!(body((None, None), "<p>x"), "8px 8px 8px 8px");
    // Los estilos del documento mandan.
    assert_eq!(body((Some(0), Some(0)), "<style>body { margin: 20px }</style><p>x"), "20px 20px 20px 20px");
}

/// Los bordes de un `<frameset>` se arrastran (columnas y filas, anidados) salvo junto a un marco
/// con `noresize`; los atributos no cambian y lo relativo sigue siendolo.
#[test]
fn frameset_borders_can_be_dragged() {
    let drag = |t: &mut Test, from: (i32, i32), to: (i32, i32)| {
        let m = Modifiers::default();
        t.move_to(from.0, from.1);
        t.input(InputEvent::MouseDown { button: MouseButton::Left, x: from.0, y: from.1, clicks: 1, mods: m });
        t.input(InputEvent::MouseMove { x: to.0, y: to.1, left: true, mods: m });
        t.input(InputEvent::MouseUp { button: MouseButton::Left, x: to.0, y: to.1, mods: m });
    };
    let mut t = Test::scripted();
    open(
        &mut t,
        "<!DOCTYPE html><html><frameset cols='200,*'><frame id=a>
         <frameset rows='50%,*'><frame id=b><frame id=c></frameset></frameset></html>",
    );
    assert_eq!(t.rect("a"), [0.0, 0.0, 200.0, 600.0]);
    assert_eq!(t.rect("b"), [206.0, 0.0, 594.0, 297.0]);
    // Sobre el borde, el cursor de cambiar el tamano.
    t.host.cursors.clear();
    t.move_to(203, 300);
    assert_eq!(t.host.cursors.last(), Some(&Cursor::ResizeEW));
    drag(&mut t, (203, 300), (303, 320));
    assert_eq!(t.rect("a"), [0.0, 0.0, 300.0, 600.0]);
    assert_eq!(t.rect("b"), [306.0, 0.0, 494.0, 297.0]);
    drag(&mut t, (500, 300), (500, 100));
    // El porcentaje nuevo da la fila con decimales.
    let round = |r: [f32; 4]| r.map(f32::round);
    assert_eq!((round(t.rect("b")), round(t.rect("c"))), ([306.0, 0.0, 494.0, 97.0], [306.0, 103.0, 494.0, 497.0]));
    // No se sale de los marcos de los lados.
    drag(&mut t, (303, 300), (900, 300));
    assert_eq!(t.rect("a")[2], 794.0);
    assert_eq!(t.js("document.querySelector('frameset').cols + ' ' + document.querySelectorAll('frameset')[1].rows"), "200,* 50%,*");

    let mut t = Test::scripted();
    open(&mut t, "<!DOCTYPE html><html><frameset cols='200,*'><frame id=a><frame id=b noresize></frameset></html>");
    t.host.cursors.clear();
    t.move_to(203, 300);
    assert_ne!(t.host.cursors.last(), Some(&Cursor::ResizeEW));
    drag(&mut t, (203, 300), (303, 300));
    assert_eq!(t.rect("a"), [0.0, 0.0, 200.0, 600.0]);
}

#[test]
fn an_iframe_name_reaches_the_host_whole() {
    // Un reproductor incrustado lee su configuracion de `window.name`.
    let mut t = Test::composited();
    let long = "n".repeat(3000);
    open(&mut t, &format!("<!DOCTYPE html><iframe src='/a' name='{long}'></iframe>"));
    assert_eq!(t.host.frame_loads[0].1.name, long);
}

/// Carga una pagina y da por cargados sus marcos, como el anfitrion: sin el aviso la pagina
/// no termina y cada espera se agota.
fn open_with_frames(t: &mut Test, html: &str) {
    open(t, html);
    for k in t.host.frame_loads.iter().map(|f| f.0).collect::<Vec<_>>() {
        t.page.frame_loaded(&mut t.host, k);
    }
    t.settle();
}

/// Las imagenes y hojas del documento en blanco de un marco se piden y avisan en el.
#[test]
fn a_blank_frame_loads_its_images_and_sheets() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.png", "image/png", png(3, 2, [255, 0, 0, 255]));
    t.resource("https://example.test/dir/s.css", "text/css", "p {}");
    t.resource("https://example.test/dir/texto.css", "text/plain", "p {}");
    open_with_frames(
        &mut t,
        r#"<!DOCTYPE html><title>padre</title><body><iframe id=f></iframe><script>
        window.log = [];
        const d = document.getElementById('f').contentDocument;
        window.add = (tag, attrs, name) => {
          const e = d.createElement(tag);
          for (const k in attrs) e.setAttribute(k, attrs[k]);
          e.onload = () => log.push(name + ' load');
          e.onerror = () => log.push(name + ' error');
          return d.body.appendChild(e);
        };
        window.img = add('img', { src: 'a.png' }, 'img');
        log.push('antes ' + img.complete + ' ' + img.naturalWidth);
        add('img', { src: 'no.png' }, 'falta');
        add('img', { src: '' }, 'vacia');
        add('link', { rel: 'stylesheet', href: 's.css' }, 'hoja');
        add('link', { rel: 'stylesheet', href: 'texto.css' }, 'texto');
        d.title = 'hijo';
        </script>"#,
    );
    let sorted = "[...log].sort().join()";
    assert_eq!(t.js(sorted), "antes false 0,falta error,hoja load,img load,texto error,vacia error");
    assert_eq!(t.js("[img.complete, img.naturalWidth, img.naturalHeight, img.currentSrc].join()"), "true,3,2,https://example.test/dir/a.png");
    assert_eq!(t.js("document.title"), "padre");
    assert_eq!(t.host.titles.last().map(String::as_str), Some("padre"));
    // Cambiar `src` pide otra vez; el mismo elemento en una imagen suelta de la ventana tambien.
    t.js("log = []; img.src = 'no2.png'; const s = new (document.getElementById('f').contentWindow.Image)(); s.onload = () => log.push('suelta load'); s.src = 'a.png'");
    t.settle();
    assert_eq!(t.js(sorted), "img error,suelta load");
}

/// El hijo pide con la politica que heredo al crearse, tambien aislado sin scripts, y quitar
/// despues el atributo no la cambia.
#[test]
fn a_blank_frame_obeys_the_inherited_policy() {
    for sandbox in ["", "allow-same-origin"] {
        let mut t = Test::scripted();
        t.headers.push(("content-security-policy".into(), "img-src https://example.test/dir/si/; style-src-elem 'none'; script-src 'unsafe-inline'".into()));
        for url in ["https://example.test/dir/si/a.png", "https://example.test/dir/b.png"] {
            t.resource(url, "image/png", png(1, 1, [0, 0, 0, 255]));
        }
        t.resource("https://example.test/dir/s.css", "text/css", "p {}");
        t.resource("https://example.test/dir/s.js", "text/javascript", "");
        let attr = if sandbox.is_empty() { String::new() } else { format!("sandbox='{sandbox}'") };
        open_with_frames(
            &mut t,
            &format!(
                r#"<!DOCTYPE html><body><iframe id=f {attr}></iframe><script>
            window.log = [];
            const f = document.getElementById('f'), d = f.contentDocument;
            d.addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective + ' ' + e.blockedURI.split('/').pop()));
            f.removeAttribute('sandbox');
            const add = (tag, attrs, name) => {{
              const e = d.createElement(tag);
              for (const k in attrs) e.setAttribute(k, attrs[k]);
              e.onload = () => log.push(name + ' load');
              e.onerror = () => log.push(name + ' error');
              d.body.appendChild(e);
            }};
            add('img', {{ src: 'si/a.png' }}, 'si');
            add('img', {{ src: 'b.png' }}, 'no');
            add('link', {{ rel: 'stylesheet', href: 's.css' }}, 'hoja');
            if ('{sandbox}' === '') add('script', {{ src: 's.js' }}, 'guion');
            </script>"#
            ),
        );
        // Sin aislamiento, ademas, un script externo del hijo: tambien lo para la CSP heredada.
        let script = if sandbox.is_empty() { ("guion error,", "script-src-elem s.js,") } else { ("", "") };
        let heard = format!("{}hoja error,img-src b.png,no error,{}si load,style-src-elem s.css", script.0, script.1);
        assert_eq!(t.js("[...log].sort().join()"), heard, "{sandbox}");
        let asked: Vec<&str> = t.host.requests.iter().map(|r| r.1.url.as_str()).collect();
        assert_eq!(asked, ["https://example.test/dir/si/a.png"], "{sandbox}");
    }
}

/// Lo pedido por un marco que se quita antes de la respuesta no avisa a nadie.
#[test]
fn a_removed_blank_frame_hears_nothing() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.png", "image/png", png(1, 1, [0, 0, 0, 255]));
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f></iframe>");
    t.js(r#"window.log = [];
        const d = document.getElementById('f').contentDocument;
        const img = d.body.appendChild(d.createElement('img'));
        img.onload = img.onerror = () => log.push('aviso');
        img.src = 'a.png';"#);
    assert_eq!(t.host.requests.len(), 1);
    t.js("document.getElementById('f').remove()");
    t.settle();
    assert_eq!(t.js("log.length"), "0");
}

/// Lo que pide un documento en blanco, ya cargado, no retrasa el `load` de la pagina, como en
/// Chrome.
#[test]
fn a_blank_frame_request_does_not_delay_the_page() {
    let mut t = Test::scripted();
    let h = head("https://example.test/dir/page.html", "text/html; charset=utf-8");
    t.page.load_document(&mut t.host, &h, t.script.clone());
    let html = "<!DOCTYPE html><body><iframe id=f></iframe><script>
        const d = document.getElementById('f').contentDocument;
        d.body.appendChild(d.createElement('img')).src = 'lenta.png';
        </script>";
    t.page.document_data(&mut t.host, html.as_bytes());
    t.page.document_end(&mut t.host, false);
    for k in t.host.frame_loads.iter().map(|f| f.0).collect::<Vec<_>>() {
        t.page.frame_loaded(&mut t.host, k);
    }
    for _ in 0..3 {
        t.tick(0);
    }
    // Sin respuesta a la imagen.
    assert_eq!(t.host.requests.len(), 1);
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
}

/// Un marco dentro del documento en blanco de otro no tiene quien lo cargue, pero su `load`
/// llega igual: quien lo espera no se queda parado.
#[test]
fn frames_inside_a_blank_frame_still_fire_load() {
    let mut t = Test::scripted();
    // Con el marco de fuera cargado: si no, cada espera agota su plazo.
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f></iframe>");
    t.js(r#"
        window.log = [];
        const d = document.getElementById('f').contentDocument;
        const watch = (e, name) => e.addEventListener('load', () => log.push(name));
        // Sin `src`, creado fuera y metido dentro.
        window.a = document.createElement('iframe'); watch(a, 'a'); d.body.appendChild(a);
        // Con `src`, creado dentro.
        window.b = d.createElement('iframe'); watch(b, 'b'); b.src = '/x.html'; d.body.appendChild(b);
        // Con `innerHTML`.
        const div = d.body.appendChild(d.createElement('div'));
        div.innerHTML = '<iframe id=c></iframe>'; watch(d.getElementById('c'), 'c');
        // Quitado antes de que llegue: no hay `load`.
        const gone = d.createElement('iframe'); watch(gone, 'gone'); d.body.appendChild(gone); gone.remove();
        // Ninguno llega en el acto a un oyente puesto despues de insertarlo sin mas.
        log.push('fin');
    "#);
    t.settle();
    assert_eq!(t.js("log.join()"), "fin,a,b,c");
    // El vacio tiene su documento, con la ventana de arriba como `top`; el de `src` no se carga.
    assert_eq!(t.js("[a.contentWindow.top === window, a.contentDocument !== null, b.contentDocument].join()"), "true,true,");
    // Cambiar `src` avisa otra vez.
    t.js("log = []; b.src = '/y.html'");
    t.settle();
    assert_eq!(t.js("log.join()"), "b");

    // Lo que escribe `document.write`, con o sin `close()`, y una sola vez.
    t.js(r#"
        log = [];
        const g = document.body.appendChild(document.createElement('iframe'));
        const w = g.contentDocument;
        w.open();
        w.write('<iframe id=e></iframe>');
        w.getElementById('e').addEventListener('load', () => log.push('e'));
        w.write('<p>mas</p>');
        window.w = w;
    "#);
    let g = t.host.frame_loads.last().unwrap().0;
    t.page.frame_loaded(&mut t.host, g);
    t.settle();
    assert_eq!(t.js("log.join()"), "e");
    t.js("w.write('<iframe id=h></iframe>'); w.getElementById('h').addEventListener('load', () => log.push('h')); w.close()");
    t.settle();
    assert_eq!(t.js("log.join()"), "e,h");
}

/// Carga un documento y da por cargados sus marcos sin responder a ninguna peticion, para mirar
/// que sale y en que orden.
fn open_unanswered(t: &mut Test, url: &str, html: &str) {
    let mut h = head(url, "text/html; charset=utf-8");
    h.headers = t.headers.clone();
    t.page.load_document(&mut t.host, &h, t.script.clone());
    t.page.document_data(&mut t.host, html.as_bytes());
    t.page.document_end(&mut t.host, false);
    for k in t.host.frame_loads.iter().map(|f| f.0).collect::<Vec<_>>() {
        t.page.frame_loaded(&mut t.host, k);
    }
    t.tick(0);
    t.paint();
    t.tick(0);
}

/// El documento en blanco no pide nada que la pagina no pueda: ni archivos, ni esquemas
/// internos, ni un `blob:` de otro origen.
#[test]
fn a_blank_frame_asks_only_for_what_the_page_may() {
    let mut t = Test::scripted();
    open_with_frames(
        &mut t,
        r#"<!DOCTYPE html><body><iframe id=f></iframe><script>
        window.log = [];
        const d = document.getElementById('f').contentDocument;
        const bad = ['file:///c:/x.png', 'ftp://example.test/x.png', 'rsm:ajustes', 'chrome://settings/x.png',
          'about:blank', 'javascript:alert(1)', 'blob:https://otro.test/8a6e', 'ws://example.test/x'];
        for (const [i, u] of bad.entries()) {
          for (const [tag, attr] of [['img', 'src'], ['link', 'href']]) {
            const e = d.createElement(tag);
            if (tag === 'link') e.rel = 'stylesheet';
            e.onload = () => log.push(tag + i + ' load');
            e.onerror = () => log.push(tag + i + ' error');
            e.setAttribute(attr, u);
            d.body.appendChild(e);
          }
        }
        </script>"#,
    );
    let asked: Vec<&str> = t.host.requests.iter().map(|r| r.1.url.as_str()).collect();
    assert_eq!(asked, Vec::<&str>::new());
    assert_eq!(t.js("[log.length, log.filter(x => x.endsWith(' load')).length].join()"), "16,0");
}

/// Lo que sale de un documento en blanco es, campo a campo, lo que sale de la pagina por los
/// mismos elementos: el navegador le aplica el origen, las cookies y el contenido mixto de la
/// pagina. En un marco `data:`, de origen opaco, el hijo pide como el.
#[test]
fn a_blank_frame_asks_like_the_page() {
    for page in ["https://example.test/dir/page.html", "data:text/html,x"] {
        let mut t = Test::scripted();
        // Una pagina `data:` solo ejecuta scripts en un marco.
        if page.starts_with("data:") {
            t.page.set_frame(FrameOptions { depth: 1, origin: "null".into(), base: "https://example.test/".into(), ..FrameOptions::default() });
        }
        open_unanswered(
            &mut t,
            page,
            r#"<!DOCTYPE html><body><iframe id=f></iframe><script>
            const d = document.getElementById('f').contentDocument;
            const all = [
              ['img', {src: 'https://cdn.test/a.png'}],
              ['img', {src: 'https://cdn.test/b.png', crossorigin: 'anonymous'}],
              ['img', {src: 'https://cdn.test/c.png#x', crossorigin: 'use-credentials', referrerpolicy: 'no-referrer'}],
              ['img', {src: 'http://cdn.test/d.png'}],
              ['link', {rel: 'stylesheet', href: 'https://cdn.test/e.css', crossorigin: ''}],
              ['link', {rel: 'stylesheet', href: 'http://cdn.test/f.css'}],
            ];
            for (const doc of [document, d]) for (const [tag, attrs] of all) {
              const e = doc.createElement(tag);
              for (const k in attrs) e.setAttribute(k, attrs[k]);
              doc.body.appendChild(e);
            }
            </script>"#,
        );
        for name in ["a.png", "b.png", "c.png", "d.png", "e.css", "f.css"] {
            let asked: Vec<String> = t.host.requests.iter().filter(|r| r.1.url.contains(name)).map(|r| format!("{:?}", r.1)).collect();
            assert_eq!(asked.len(), 2, "{page} {name}: {asked:?}");
            assert_eq!(asked[0], asked[1], "{page} {name}");
        }
    }
}

/// Un marco aislado sin `allow-same-origin` (origen opaco) no tiene documento en blanco en la
/// pagina: no hay por donde pedir nada en su nombre con el origen y las cookies de ella.
#[test]
fn a_sandboxed_frame_has_no_blank_document_to_ask_through() {
    for sandbox in ["", "allow-scripts", "allow-forms allow-popups"] {
        let mut t = Test::scripted();
        open_with_frames(&mut t, &format!("<!DOCTYPE html><body><iframe id=f sandbox='{sandbox}'></iframe>"));
        let seen = t.js(
            "let r = String(document.getElementById('f').contentDocument); try { frames[0].document.body; r += ' abierto' } catch (e) { r += ' ' + e.name } r",
        );
        assert_eq!(seen, "null SecurityError", "{sandbox}");
        assert!(t.host.requests.is_empty(), "{sandbox}");
    }
}

/// Muchas peticiones de documentos en blanco esperan su turno: pocas en vuelo, la pagina no
/// queda detras y ninguna se pierde.
#[test]
fn many_blank_frame_requests_wait_their_turn() {
    let mut t = Test::scripted();
    open_unanswered(
        &mut t,
        "https://example.test/dir/page.html",
        r#"<!DOCTYPE html><body><iframe></iframe><iframe></iframe><script>
        window.heard = 0;
        for (const f of document.querySelectorAll('iframe')) {
          const d = f.contentDocument;
          for (let i = 0; i < 3000; i++) {
            const img = d.createElement('img');
            img.onload = img.onerror = () => heard++;
            img.src = 'https://cdn.test/' + i + '.png';
            d.body.appendChild(img);
          }
        }
        document.body.appendChild(document.createElement('img')).src = 'https://cdn.test/pagina.png';
        </script>"#,
    );
    assert_eq!(t.host.requests.len(), 65);
    assert!(t.host.requests.iter().any(|r| r.1.url.ends_with("/pagina.png")));
    // Cada pasada atiende una tanda de tareas: hasta que no quede ninguna. Cuantas pasadas hacen
    // falta depende de la maquina; solo se deja si en cinco minutos no llega ni una respuesta mas.
    let (mut heard, mut since) = (t.js("heard"), std::time::Instant::now());
    while heard != "6000" && since.elapsed() < std::time::Duration::from_secs(300) {
        t.settle();
        let now = t.js("heard");
        if now != heard {
            (heard, since) = (now, std::time::Instant::now());
        }
    }
    assert_eq!(t.js("heard"), "6000");
}

/// Un documento aislado sin `allow-same-origin`, tambien uno `data:`, no alcanza el documento en
/// blanco de su marco, como en Chrome: el hijo tiene otro origen opaco. Sin aislar, un `data:`
/// si, y el hijo de su hijo tambien.
#[test]
fn an_opaque_document_reaches_its_blank_frames_only_without_sandbox() {
    for url in ["https://example.test/dir/page.html", "data:text/html,x"] {
        for sandboxed in [true, false] {
            let mut t = Test::scripted();
            if url.starts_with("data:") {
                t.page.set_frame(FrameOptions { depth: 1, origin: "null".into(), base: "https://example.test/".into(), ..FrameOptions::default() });
            }
            t.page.set_sandbox(sandboxed, false);
            t.load_as(url, "text/html", b"<!DOCTYPE html><body>");
            let seen = t.js(r#"const look = (doc, attrs, deep) => {
                  const f = doc.createElement('iframe');
                  for (const k in attrs) f.setAttribute(k, attrs[k]);
                  doc.body.appendChild(f);
                  let d; try { d = f.contentDocument ? 'doc' : 'null'; } catch (e) { d = e.name; }
                  let w; try { w = typeof f.contentWindow.Array; } catch (e) { w = e.name; }
                  return d + '/' + w + (deep && d === 'doc' ? ' ' + look(f.contentDocument, {}, false) : '');
                };
                [look(document, {}, true), look(document, {src: 'about:blank'}, false), look(document, {src: 'javascript:1'}, false)].join(', ')"#);
            let want =
                if sandboxed { "null/SecurityError, null/SecurityError, null/SecurityError" } else { "doc/function doc/function, doc/function, doc/function" };
            assert_eq!(seen, want, "{url} sandboxed={sandboxed}");
        }
    }
}

/// El documento en blanco de un marco tiene su estilo y su geometria, del tamano de su elemento, y
/// la vista no se hace hasta que alguien los pide o hay algo que pintar.
#[test]
fn a_blank_frame_has_its_own_style_and_layout() {
    let mut t = Test::scripted();
    open_with_frames(
        &mut t,
        "<!DOCTYPE html><style>div { width: 7px !important; color: rgb(9, 9, 9) }</style><body>\
         <iframe id=f style='width:300px;height:120px;border:0;padding:5px'></iframe>\
         <iframe id=g style='display:none'></iframe>",
    );
    assert_eq!(t.js("const d = f.contentDocument; d.body.innerHTML = '<div id=a></div>'; g.contentDocument.body.innerHTML = '<div></div>'; 0"), "0");
    // El que se ve ya tiene algo que pintar; el que no, ni vista.
    assert_eq!(t.js("%frameviews"), "1");
    // Las hojas de la pagina no le llegan, y la ventana es la caja de contenido del marco.
    assert_eq!(
        t.js("const w = f.contentWindow, a = d.getElementById('a'); [w.innerWidth, w.innerHeight, a.offsetWidth, a.getBoundingClientRect().x, w.getComputedStyle(a).color, w.getComputedStyle(a).width].join()"),
        "300,120,284,8,rgb(0, 0, 0),284px"
    );
    assert_eq!(t.js("%frameviews"), "1");
    // Sus estilos, los que se anaden y los que cambian; y los cambios del arbol.
    assert_eq!(
        t.js(
            "const s = d.head.appendChild(d.createElement('style')); s.textContent = '#a { width: 40px; height: 9px }'; [a.offsetWidth, a.offsetHeight].join()"
        ),
        "40,9"
    );
    assert_eq!(
        t.js("s.textContent = '#a { width: 41px }'; [a.offsetWidth, d.styleSheets.length, w.matchMedia('(max-width: 300px)').matches].join()"),
        "41,1,true"
    );
    assert_eq!(t.js("a.style.width = '12px'; a.appendChild(d.createElement('p')).textContent = 'x'; [a.offsetWidth, a.offsetHeight > 0].join()"), "12,true");
    assert_eq!(t.js("s.remove(); a.removeAttribute('style'); a.offsetWidth"), "284");
    // El elemento cambia de tamano.
    assert_eq!(t.js("f.style.width = '200px'; [w.innerWidth, a.offsetWidth].join()"), "200,184");
    // Sin caja no hay geometria.
    assert_eq!(t.js("const h = g.contentDocument.querySelector('div'); [h.offsetWidth, g.contentWindow.innerWidth].join()"), "0,0");
    assert_eq!(t.js("%frameviews"), "1");
    // Al retirar el marco se suelta.
    t.js("const el = f; el.remove(); 0");
    assert_eq!(t.js("%frameviews"), "0");
    // Tambien cuando el marco pasa a mostrar otra cosa.
    assert_eq!(t.js("document.body.appendChild(el); el.contentDocument.body.offsetWidth; 0"), "0");
    assert_eq!(t.js("%frameviews"), "1");
    t.js("el.srcdoc = 'x'; el.contentDocument; 0");
    assert_eq!(t.js("%frameviews"), "0");
}

/// Las URL `blob:` que crea un documento en blanco valen en quien lo contiene y en sus hermanos,
/// y al reves, mientras el que las creo siga.
#[test]
fn blank_frames_share_blob_urls() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f></iframe><iframe id=g></iframe>");
    assert_eq!(
        t.js("const w = f.contentWindow; const u = w.URL.createObjectURL(new w.Blob(['hija'], { type: 'text/plain' }));               const v = URL.createObjectURL(new Blob(['madre'])); var r = [];               fetch(u).then(x => x.text()).then(x => r[0] = x); g.contentWindow.fetch(u).then(x => x.text()).then(x => r[1] = x);               w.fetch(v).then(x => x.text()).then(x => r[2] = x); 0"),
        "0"
    );
    t.wait_until(|t| t.js("r.join()") == "hija,hija,madre");
    assert_eq!(t.js("r.join()"), "hija,hija,madre");
    t.js("URL.revokeObjectURL(u); g.contentWindow.URL.revokeObjectURL(v); r = []; fetch(u).catch(() => r[0] = 'no'); w.fetch(v).catch(() => r[1] = 'no'); 0");
    t.wait_until(|t| t.js("r.join()") == "no,no");
    assert_eq!(t.js("r.join()"), "no,no");
    // Con el documento se van las suyas.
    t.js("const x = w.URL.createObjectURL(new w.Blob(['z'])); f.remove(); r = []; fetch(x).then(() => r[0] = 'si', () => r[0] = 'no'); 0");
    t.wait_until(|t| t.js("r.length === 1") == "true");
    assert_eq!(t.js("r.join()"), "no");
}

/// Uno dentro de otro: cada uno con la suya, medida en la de fuera.
#[test]
fn nested_blank_frames_have_their_own_views() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f style='width:300px;height:150px;border:0'></iframe>");
    assert_eq!(
        t.js("const d = f.contentDocument; const i = d.body.appendChild(d.createElement('iframe')); i.style.cssText = 'width:80px;height:40px;border:0'; \
              const e = i.contentDocument; const p = e.body.appendChild(e.createElement('div')); [i.contentWindow.innerWidth, p.offsetWidth].join()"),
        "80,64"
    );
    assert_eq!(t.js("%frameviews"), "2");
    assert_eq!(t.js("i.style.width = '100px'; p.offsetWidth"), "84");
    t.js("i.remove(); 0");
    assert_eq!(t.js("%frameviews"), "1");
    assert_eq!(t.js("d.body.appendChild(i); i.contentWindow.innerWidth"), "100");
    t.js("f.remove(); 0");
    assert_eq!(t.js("%frameviews"), "0");
}

/// Los marcos que no se ven, aunque se toquen y se escriban su documento y su ventana, no tienen
/// vista.
#[test]
fn untouched_blank_frames_have_no_view() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, &format!("<!DOCTYPE html><body>{}", "<iframe style='display:none'></iframe>".repeat(32)));
    assert_eq!(
        t.js("let n = 0; for (const f of document.querySelectorAll('iframe')) { const d = f.contentDocument; d.open(); d.write('<div>x</div>'); d.close(); n += f.contentWindow.document.body.childNodes.length } n"),
        "32"
    );
    assert_eq!(t.js("%frameviews"), "0");
}

/// La CSP heredada rige los estilos del documento en blanco.
#[test]
fn the_inherited_policy_rules_blank_frame_styles() {
    let mut t = Test::scripted();
    t.headers = vec![("content-security-policy".into(), "style-src 'none'".into())];
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f></iframe>");
    assert_eq!(
        t.js("const d = f.contentDocument; d.body.innerHTML = '<style>div { width: 10px }</style><div id=a style=\"height: 30px\">';\
              const a = d.getElementById('a'); [a.offsetWidth > 100, a.offsetHeight].join()"),
        "true,0"
    );
    assert_eq!(t.js("d.body.appendChild(d.createElement('style')).textContent = 'div { width: 10px }'; a.setAttribute('style', 'height: 9px'); [a.offsetWidth > 100, a.offsetHeight].join()"), "true,0");
}

/// Cada documento en blanco mide en su propia ventana, la caja de contenido de su elemento: los
/// bordes y el relleno de los marcos de fuera no cuentan. Los numeros son los de Chrome.
#[test]
fn nested_blank_frames_measure_in_their_own_viewport() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body style='margin:0'><iframe id=f style='width:300px;height:200px;border:7px solid;padding:11px'></iframe>");
    t.js("const d = f.contentDocument, w = f.contentWindow; d.body.style.margin = '0'; \
          d.body.innerHTML = '<div style=\"height:20px\"></div><iframe id=i style=\"display:block;margin-left:13px;width:150px;height:90px;border:5px solid;padding:9px\"></iframe>'; \
          const i = d.getElementById('i'), e = i.contentDocument, x = i.contentWindow; e.body.style.margin = '0'; \
          e.body.innerHTML = '<div id=a style=\"margin:4px 0 0 6px;width:40px;height:30px;font:10px monospace\">abc</div>'; \
          const a = e.getElementById('a'), R = r => [r.x, r.y, r.width, r.height].join(' '), name = n => n ? (n.id || n.localName) : 'null'; 0");
    assert_eq!(t.js("[R(f.getBoundingClientRect()), w.innerWidth, w.innerHeight].join()"), "0 0 336 236,300,200");
    assert_eq!(t.js("[R(i.getBoundingClientRect()), i.offsetWidth, i.clientWidth, x.innerWidth, x.innerHeight].join()"), "13 20 178 118,178,168,150,90");
    assert_eq!(t.js("R(a.getBoundingClientRect())"), "6 4 40 30");
    assert_eq!(
        t.js("[[7, 5], [45, 33], [1, 1], [149, 30], [150, 10], [10, 90], [-1, 5]].map(p => name(e.elementFromPoint(p[0], p[1]))).join(' ')"),
        "a a html body null null null"
    );
    assert_eq!(t.js("[[34, 39], [14, 21], [299, 5], [300, 5]].map(p => name(d.elementFromPoint(p[0], p[1]))).join(' ')"), "i i div null");
    assert_eq!(t.js("[e.elementsFromPoint(7, 5).map(name).join(' '), name(document.elementFromPoint(30, 30))].join()"), "a body html,f");
    assert_eq!(
        t.js("const rg = e.createRange(); rg.selectNodeContents(a); const q = rg.getClientRects()[0]; [q.x, q.y >= 4 && q.y < 8, q.width > 10 && q.width < 25, q.height > 8 && q.height < 16].join()"),
        "6,true,true,true"
    );
}

/// Con otra escala de dispositivo la ventana del marco sigue midiendo su ancho en CSS.
#[test]
fn a_blank_frame_keeps_its_css_width_at_any_scale() {
    for scale in [1.25, 1.5, 0.9] {
        let mut t = Test { page: Test::sized(800, 600, scale).page, ..Test::scripted() };
        open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f style='border:0'></iframe><script></script>");
        let seen = t.js("[301, 302, 333].map(v => { f.style.width = v + 'px'; return f.contentWindow.innerWidth; }).join()");
        assert_eq!(seen, "301,302,333", "{scale}");
    }
}

/// La vista de un documento en blanco no pide nada: ni lo que citan sus estilos (`@import`,
/// fondos, fuentes) ni otros recursos. Lo que el hijo pide lo pide `loads.rs` por sus `<img>` y
/// `<link>`.
#[test]
fn a_blank_frame_view_requests_nothing() {
    const MARKUP: &str = "<style>@import url(https://example.test/import.css); \
        @font-face { font-family: propia; src: url(https://example.test/fuente.woff2) } \
        div { font-family: propia; background-image: url(https://example.test/fondo.png); list-style-image: url(https://example.test/lista.png); \
        cursor: url(https://example.test/cursor.png), auto; display: list-item } \
        div::before { content: url(https://example.test/antes.png) }</style>\
        <div style=\"border-image: url(https://example.test/borde.png) 1\">hola</div>\
        <svg><use href=\"https://example.test/iconos.svg#a\"></use></svg><video poster=\"https://example.test/cartel.png\"></video>\
        <input type=image src=\"https://example.test/boton.png\">";
    // En la pagina si se piden: la marca de abajo sabe verlo.
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body>");
    t.js(&format!("document.body.innerHTML = `{}`; document.body.offsetWidth; 0", MARKUP.replace('`', "")));
    t.settle();
    let asked = |t: &Test| t.host.requests.iter().map(|r| r.1.url.rsplit('/').next().unwrap().to_string()).collect::<Vec<_>>();
    let page = asked(&t);
    for name in ["fuente.woff2", "fondo.png"] {
        assert!(page.iter().any(|u| u == name), "{name}: {page:?}");
    }

    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=f></iframe>");
    t.js(&format!("const d = f.contentDocument, w = f.contentWindow; d.body.innerHTML = `{MARKUP}`; 0"));
    // Geometria, estilo (tambien de los pseudoelementos), punto y cambios con la vista ya hecha.
    t.js("const q = d.querySelector('div'); [q.offsetWidth, w.getComputedStyle(q).backgroundImage, w.getComputedStyle(q, '::before').content, d.elementFromPoint(9, 9), d.styleSheets.length]; 0");
    t.js("q.style.background = 'url(https://example.test/otro.png)'; d.head.appendChild(d.createElement('style')).textContent = '@import url(https://example.test/dos.css); body { background: url(https://example.test/cuerpo.png) }'; q.offsetWidth");
    // La pagina pasa por un fotograma despues, que es cuando pide lo que tenga apuntado.
    t.js("document.body.appendChild(document.createElement('p')).textContent = 'x'; document.body.offsetWidth");
    t.settle();
    t.paint();
    t.tick(16).settle();
    assert_eq!(t.js("%frameviews"), "1");
    assert_eq!(asked(&t), Vec::<String>::new());
}

/// Un marco aislado sin `allow-same-origin` no tiene documento en blanco, ni lo tienen los marcos
/// de un documento aislado: ninguno entra en la familia que comparte las `blob:`.
#[test]
fn isolated_frames_cannot_reach_blank_blob_urls() {
    for isolated_page in [false, true] {
        let mut t = Test::scripted();
        t.page.set_sandbox(isolated_page, false);
        open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=a sandbox></iframe><iframe id=b sandbox='allow-scripts'></iframe><iframe id=c></iframe>");
        assert_eq!(
            t.js("const u = URL.createObjectURL(new Blob(['madre'])); var r = []; const name = e => e.name; \
                  for (const f of [a, b, c]) { \
                    try { f.contentWindow.URL.revokeObjectURL('blob:x'); r.push('alcanza') } catch (e) { r.push(name(e)) } \
                    try { f.contentWindow.fetch.call; r.push(f.contentDocument ? 'doc' : 'null') } catch (e) { r.push(name(e)) } } \
                  r.join()"),
            if isolated_page {
                "SecurityError,SecurityError,SecurityError,SecurityError,SecurityError,SecurityError"
            } else {
                "SecurityError,SecurityError,SecurityError,SecurityError,alcanza,doc"
            }
        );
        t.js("r = []; fetch(u).then(x => x.text()).then(x => r[0] = x); 0");
        t.settle();
        assert_eq!(t.js("r.join()"), "madre");
    }
}

/// Color del pixel `(x, y)` de la pagina pintada ahora.
fn at(t: &mut Test, x: u32, y: u32) -> (u8, u8, u8) {
    let list = t.paint();
    pixel(&raster(&list, W, H), W, x, y)
}

const RED: (u8, u8, u8) = (255, 0, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const GREEN: (u8, u8, u8) = (0, 128, 0);
const WHITE: (u8, u8, u8) = (255, 255, 255);

/// Una pagina azul con un marco en blanco de 100x50 cuya caja de contenido empieza en (16, 16), y
/// en su documento un cuadro rojo de 30x20 en la esquina.
fn painted(style: &str) -> Test {
    let mut t = Test::scripted();
    open_with_frames(
        &mut t,
        &format!(
            "<!DOCTYPE html><style>body {{ margin: 0; background: blue; height: 2000px }} \
             iframe {{ display: block; margin: 10px; border: 2px solid blue; padding: 4px; width: 100px; height: 50px }}</style>\
             <body><iframe id=f style='{style}'></iframe><script></script>"
        ),
    );
    t.js("var d = f.contentDocument, w = f.contentWindow; d.body.style.margin = '0'; \
          d.body.innerHTML = '<div id=a style=\"width:30px;height:20px;background:red\"></div>'; var a = d.getElementById('a'); 0");
    t
}

/// Lo que el script escribe en un marco en blanco se ve en la caja de contenido de su elemento, y
/// sigue sus cambios.
#[test]
fn a_written_blank_frame_is_painted_in_its_slot() {
    let mut t = painted("");
    assert_eq!([at(&mut t, 16, 16), at(&mut t, 45, 35), at(&mut t, 46, 16), at(&mut t, 16, 36), at(&mut t, 15, 16)], [RED, RED, BLUE, BLUE, BLUE]);
    // Lo que no cabe se recorta a la caja de contenido.
    t.js("a.style.width = a.style.height = '300px'; 0");
    // Con sus barras de desplazamiento.
    assert_eq!([at(&mut t, 90, 40), at(&mut t, 116, 16), at(&mut t, 16, 66)], [RED, BLUE, BLUE]);
    // El fondo del documento de dentro llena el hueco; sin el, se ve la pagina.
    t.js("a.remove(); d.body.style.background = 'green'; 0");
    assert_eq!([at(&mut t, 16, 16), at(&mut t, 115, 65), at(&mut t, 116, 65)], [GREEN, GREEN, BLUE]);
    t.js("d.body.style.background = ''; 0");
    assert_eq!(at(&mut t, 60, 40), BLUE);
    // Un marco dentro del documento en blanco, pintado igual.
    t.js("var i = d.body.appendChild(d.createElement('iframe')); i.style.cssText = 'display:block;border:0;margin-left:20px;width:40px;height:20px'; \
          var e = i.contentDocument; e.body.style.margin = '0'; e.body.innerHTML = '<div style=\"width:10px;height:10px;background:red\"></div>'; 0");
    assert_eq!([at(&mut t, 36, 16), at(&mut t, 45, 25), at(&mut t, 46, 16), at(&mut t, 35, 16)], [RED, RED, BLUE, BLUE]);
    t.js("e.body.firstChild.style.background = 'green'; 0");
    assert_eq!(at(&mut t, 36, 16), GREEN);
    t.js("i.remove(); 0");
    assert_eq!(at(&mut t, 36, 16), BLUE);
    // Al retirar el marco no queda nada.
    t.js("d.body.style.background = 'green'; 0");
    assert_eq!(at(&mut t, 60, 40), GREEN);
    t.js("f.remove(); 0");
    assert_eq!([at(&mut t, 16, 16), at(&mut t, 60, 40)], [BLUE, BLUE]);
}

/// El elemento le aplica lo suyo: esquinas, transformacion, opacidad, filtro y el desplazamiento de
/// la pagina.
#[test]
fn a_painted_blank_frame_follows_its_element() {
    let mut t = painted("padding: 0; border: 0; border-radius: 20px");
    t.js("a.style.width = '100px'; a.style.height = '50px'; 0");
    assert_eq!([at(&mut t, 11, 11), at(&mut t, 60, 11), at(&mut t, 11, 35), at(&mut t, 108, 58)], [BLUE, RED, RED, BLUE]);
    let mut t = painted("transform: translate(50px, 30px)");
    assert_eq!([at(&mut t, 16, 16), at(&mut t, 66, 46), at(&mut t, 95, 65), at(&mut t, 96, 46)], [BLUE, RED, RED, BLUE]);
    let mut t = painted("opacity: 0.5");
    let (r, g, b) = at(&mut t, 20, 20);
    assert!((126..=129).contains(&r) && g == 0 && (126..=129).contains(&b), "{r} {g} {b}");
    let mut t = painted("filter: invert(1)");
    assert_eq!(at(&mut t, 20, 20), (0, 255, 255));
    let mut t = painted("");
    assert_eq!(at(&mut t, 20, 20), RED);
    t.js("scrollTo(0, 10); 0");
    assert_eq!([at(&mut t, 20, 6), at(&mut t, 20, 25), at(&mut t, 20, 26)], [RED, RED, BLUE]);
    let mut t = painted("visibility: hidden");
    assert_eq!(at(&mut t, 20, 20), BLUE);
    assert_eq!(t.js("%frameviews"), "0");
    t.js("f.style.visibility = 'visible'; 0");
    assert_eq!(at(&mut t, 20, 20), RED);
    t.js("f.style.display = 'none'; 0");
    assert_eq!(at(&mut t, 20, 20), BLUE);
    t.js("f.style.display = 'block'; 0");
    assert_eq!(at(&mut t, 20, 20), RED);
}

/// Con un esquema de color distinto del de su elemento, el documento de dentro tiene fondo opaco,
/// como en Chrome.
#[test]
fn a_blank_frame_of_another_color_scheme_is_opaque() {
    let mut t = painted("");
    assert_eq!(at(&mut t, 60, 40), BLUE);
    t.js("d.documentElement.style.colorScheme = 'dark'; 0");
    assert_eq!([at(&mut t, 60, 40), at(&mut t, 20, 20), at(&mut t, 116, 40)], [(18, 18, 18), RED, BLUE]);
    t.js("f.style.colorScheme = 'dark'; 0");
    assert_eq!(at(&mut t, 60, 40), BLUE);
    t.js("d.documentElement.style.colorScheme = ''; 0");
    assert_eq!([at(&mut t, 60, 40), at(&mut t, 20, 20)], [WHITE, RED]);
}

/// Si el marco pasa a mostrar un documento de verdad, por su `src` o por su cuenta, lo pintado del
/// documento en blanco desaparece.
#[test]
fn a_painted_blank_frame_goes_when_the_frame_navigates() {
    let mut t = painted("");
    assert_eq!(at(&mut t, 20, 20), RED);
    // Con `src`, en cuanto el documento en blanco se retira (Chrome lo deja hasta que llega el otro).
    t.js("f.src = '/otra.html'; 0");
    assert_eq!(at(&mut t, 20, 20), BLUE);
    let key = t.host.frame_loads.last().unwrap().0;
    t.page.frame_loaded(&mut t.host, key);
    t.settle();
    assert_eq!(at(&mut t, 20, 20), BLUE);
    // Vaciado otra vez, su documento es nuevo: nada de lo anterior.
    t.js("f.removeAttribute('src'); 0");
    assert_eq!(at(&mut t, 20, 20), BLUE);
    t.js("f.contentDocument.body.style.background = 'green'; 0");
    assert_eq!(at(&mut t, 60, 40), GREEN);

    // Sin cambiar `src`: un formulario o un enlace con `target`.
    let mut t = painted("");
    assert_eq!(at(&mut t, 20, 20), RED);
    let key = t.host.frame_loads.last().unwrap().0;
    t.page.frame_loaded(&mut t.host, key);
    t.settle();
    assert_eq!(at(&mut t, 20, 20), BLUE);
    t.js("a.style.background = 'green'; 0");
    assert_eq!(at(&mut t, 20, 20), BLUE);
}

/// Un documento en blanco quieto no hace grabar ni repintar la pagina, y lo que cambia en el solo
/// dana su hueco.
#[test]
fn a_quiet_blank_frame_does_not_repaint_the_page() {
    let mut t = painted("");
    t.js("var p = document.body.appendChild(document.createElement('p')); 0");
    let first = t.paint();
    t.tick(16).settle();
    t.host.damage.clear();
    // Nada visible cambia en el.
    t.js("a.setAttribute('data-x', '1'); a.style.background = 'red'; d.title = 'otro'; 0");
    t.tick(16);
    assert!(t.host.damage.iter().all(|z| z.is_some_and(|z| z.is_empty())), "{:?}", t.host.damage);
    assert!(std::sync::Arc::ptr_eq(&first, &t.paint()), "se grabo de nuevo");
    // Un cambio suyo: solo su hueco (la caja de contenido empieza en 16, 16 y mide 100x50).
    t.host.damage.clear();
    t.js("a.style.background = 'green'; 0");
    t.tick(16);
    let zones: Vec<_> = t.host.damage.iter().map(|z| z.expect("repinta todo")).filter(|z| !z.is_empty()).collect();
    assert!(!zones.is_empty(), "no se repinta");
    let hole = rsm_gfx::IRect::new(15, 15, 102, 52);
    assert!(zones.iter().all(|z| hole.contains(z)), "{zones:?}");
    // Y lo que cambia la pagina fuera no toca el hueco (pintar entrega lo que habia pendiente).
    t.paint();
    t.js("p.style.cssText = 'margin: 100px 0 0; height: 5px; background: red'; 0");
    t.tick(16);
    let zones: Vec<_> = t.host.damage.iter().map(|z| z.expect("repinta todo")).filter(|z| !z.is_empty()).collect();
    assert!(!zones.is_empty() && zones.iter().all(|z| z.intersect(&hole).is_empty()), "{zones:?}");
}

/// Los marcos en blanco vacios, o que no se ven, no cuestan nada al pintar: ni vista tienen.
#[test]
fn empty_and_hidden_blank_frames_cost_nothing_to_paint() {
    let mut t = Test::scripted();
    let empty = "<iframe></iframe>".repeat(30);
    open_with_frames(
        &mut t,
        &format!("<!DOCTYPE html><body>{empty}<iframe id=g style='display:none'></iframe><iframe id=h style='visibility:hidden'></iframe>"),
    );
    t.paint();
    t.js("for (const f of document.querySelectorAll('iframe:not([id])')) { const d = f.contentDocument; d.open(); d.close(); d.body.textContent = ' ' } 0");
    t.paint();
    assert_eq!(t.js("%frameviews"), "0");
    t.js("g.contentDocument.body.innerHTML = '<p>x</p>'; h.contentDocument.body.innerHTML = '<p>x</p>'; 0");
    t.paint();
    assert_eq!(t.js("%frameviews"), "0");
    t.js("document.querySelector('iframe').contentDocument.body.innerHTML = 'x'; 0");
    t.paint();
    assert_eq!(t.js("%frameviews"), "1");
}

/// Un punto de la pagina se lleva al documento del marco deshaciendo su transformacion y el
/// desplazamiento, con la misma caja que se pinta.
#[test]
fn a_page_point_maps_into_the_blank_frame() {
    let mut t = painted("");
    t.paint();
    assert_eq!([t.js("%framepoint 16 16"), t.js("%framepoint 115 65"), t.js("%framepoint 15 16"), t.js("%framepoint 116 40")], ["f 0 0", "f 99 49", "-", "-"]);
    t.js("scrollTo(0, 10); 0");
    assert_eq!(t.js("%framepoint 20 10"), "f 4 4");
    let mut t = painted("transform: scale(2); transform-origin: 0 0");
    t.paint();
    assert_eq!(t.js("%framepoint 30 32"), "f 4 5");
    assert_eq!(t.js("%framepoint 21 32"), "-");
}

/// Las animaciones de CSS del documento en blanco avanzan en la pintura.
#[test]
fn a_painted_blank_frame_animates() {
    let mut t = painted("");
    t.js("d.head.appendChild(d.createElement('style')).textContent = '@keyframes m { from { width: 10px } to { width: 90px } } div { animation: m 1s linear forwards }'; a.style.width = ''; 0");
    assert_eq!([at(&mut t, 20, 20), at(&mut t, 60, 20)], [RED, BLUE]);
    t.tick(2000);
    assert_eq!(at(&mut t, 100, 20), RED);
}

// --- Entrada en los documentos en blanco ---

/// La pagina de [`painted`] (el `<div id=a>` de 30x20 del marco esta en (16, 16)) y un boton
/// debajo del marco. Cada documento apunta en `r` lo que oye de los sucesos de `types`.
fn listening(types: &str) -> Test {
    let mut t = painted("");
    t.js(&format!(
        "var r = []; const note = who => e => r.push(who + ' ' + e.type + ' ' + (e.target.id || e.target.localName) + ' ' + e.clientX + ',' + e.clientY); \
         for (const type of '{types}'.split(' ')) {{ addEventListener(type, note('page'), true); w.addEventListener(type, note('frame'), true) }} \
         document.body.insertAdjacentHTML('beforeend', '<button id=b style=\"display:block;width:50px;height:20px\">b</button>'); 0"
    ));
    t.paint();
    t
}

/// Lo apuntado desde la ultima vez.
fn heard(t: &mut Test) -> String {
    t.js("r.splice(0).join('; ')")
}

/// El clic sobre lo que se ve de un marco lo oye su documento, con sus coordenadas; la pagina no.
#[test]
fn a_click_on_a_painted_blank_frame_reaches_its_document() {
    let mut t = listening("pointerdown mousedown pointerup mouseup click");
    t.click(20, 22);
    assert_eq!(heard(&mut t), "frame pointerdown a 4,6; frame mousedown a 4,6; frame pointerup a 4,6; frame mouseup a 4,6; frame click a 4,6");
    // En el relleno y el borde del `<iframe>` es de la pagina.
    t.click(13, 13);
    assert_eq!(heard(&mut t), "page pointerdown f 13,13; page mousedown f 13,13; page pointerup f 13,13; page mouseup f 13,13; page click f 13,13");
    // Fuera de su contenido, del `<body>`: un `about:blank` esta en modo quirks y lo llena.
    t.click(100, 50);
    assert!(heard(&mut t).ends_with("frame click body 84,34"));
}

/// Al cruzar el borde cada documento ve entrar y salir lo suyo; dentro, la pagina no ve moverse.
#[test]
fn crossing_a_blank_frame_fires_enter_and_leave_in_each_document() {
    let mut t = listening("mouseover mouseout mousemove");
    t.move_to(300, 300);
    heard(&mut t);
    t.move_to(20, 22);
    assert_eq!(heard(&mut t), "page mouseout body 20,22; page mouseover f 20,22; frame mouseover a 4,6; frame mousemove a 4,6");
    t.move_to(21, 22);
    assert_eq!(heard(&mut t), "frame mousemove a 5,6");
    t.move_to(300, 300);
    assert_eq!(heard(&mut t), "frame mouseout a 0,0; page mouseout f 300,300; page mouseover body 300,300; page mousemove body 300,300");
    t.move_to(20, 22);
    heard(&mut t);
    t.input(InputEvent::MouseLeave);
    assert_eq!(heard(&mut t), "frame mouseout a 0,0; page mouseout f 0,0");
}

/// `:hover` y `:active` en cada documento, el cursor del de dentro y el menu donde esta el raton.
#[test]
fn a_blank_frame_has_hover_active_cursor_and_menu() {
    let mut t = listening("contextmenu");
    t.js("d.head.appendChild(d.createElement('style')).textContent = '#a { cursor: pointer } #a:hover { background: green !important } #a:active { width: 60px !important }'; \
          document.head.appendChild(document.createElement('style')).textContent = 'iframe:hover { border-color: red !important }'; 0");
    t.paint();
    let state = "getComputedStyle(f).borderTopColor + ' ' + w.getComputedStyle(a).backgroundColor + ' ' + w.getComputedStyle(a).width";
    t.move_to(20, 22);
    assert_eq!(t.js(state), "rgb(255, 0, 0) rgb(0, 128, 0) 30px");
    assert_eq!(at(&mut t, 30, 22), GREEN);
    assert_eq!(t.host.cursors.last(), Some(&Cursor::Hand));
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 22, clicks: 1, mods: Modifiers::default() });
    assert_eq!(t.js("w.getComputedStyle(a).width"), "60px");
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 20, y: 22, mods: Modifiers::default() });
    assert_eq!(t.js("w.getComputedStyle(a).width"), "30px");
    t.click_with(20, 22, MouseButton::Right, Modifiers::default());
    assert_eq!(heard(&mut t), "frame contextmenu a 4,6");
    let menu = t.host.menus.last().expect("menu");
    assert_eq!((menu.x, menu.y, menu.editable, menu.flags.paste), (20, 22, false, false));
    t.move_to(300, 300);
    assert_eq!(t.js(state), "rgb(0, 0, 255) rgb(255, 0, 0) 30px");
    assert_eq!(at(&mut t, 30, 22), RED);
    assert_eq!(t.host.cursors.last(), Some(&Cursor::Arrow));
    t.js("a.addEventListener('contextmenu', e => e.preventDefault()); 0");
    t.click_with(20, 22, MouseButton::Right, Modifiers::default());
    assert_eq!(t.host.menus.len(), 1);
}

/// Lo pulsado fuera de un marco sigue siendo de la pagina aunque se suelte dentro, y al reves.
#[test]
fn the_document_that_was_pressed_gets_the_release() {
    let mut t = listening("mousedown mouseup click");
    let none = Modifiers::default();
    t.move_to(300, 300);
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 300, y: 300, clicks: 1, mods: none });
    t.input(InputEvent::MouseMove { x: 20, y: 22, left: true, mods: none });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 20, y: 22, mods: none });
    assert_eq!(heard(&mut t), "page mousedown body 300,300; page mouseup f 20,22");
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 22, clicks: 1, mods: none });
    t.input(InputEvent::MouseMove { x: 300, y: 300, left: true, mods: none });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 300, y: 300, mods: none });
    assert_eq!(heard(&mut t), "frame mousedown a 4,6; frame mouseup html 284,284");
}

/// Un marco vacio que nadie midio tambien recibe: puede tener oyentes. Y uno dentro de otro.
#[test]
fn empty_and_nested_blank_frames_get_input() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body style='margin:0'><iframe id=f style='border:0;display:block'></iframe><script></script>");
    t.js("var r = []; f.contentWindow.addEventListener('click', e => r.push('empty ' + e.clientX + ',' + e.clientY)); 0");
    t.paint();
    assert_eq!(t.js("%frameviews"), "0");
    t.click(20, 30);
    assert_eq!(heard(&mut t), "empty 20,30");
    t.js("const d = f.contentDocument; d.body.style.margin = '0'; d.body.innerHTML = '<iframe id=g style=\"display:block;border:0;width:50px;height:30px;margin-top:5px\"></iframe>'; \
          d.getElementById('g').contentWindow.addEventListener('click', e => r.push('deep ' + e.clientX + ',' + e.clientY)); 0");
    t.paint();
    t.click(20, 30);
    assert_eq!(heard(&mut t), "deep 20,25");
}

/// Nada llega a un marco tapado por la pagina, oculto, que no recibe el puntero o que ya muestra
/// otra cosa.
#[test]
fn hidden_covered_and_navigated_blank_frames_get_no_input() {
    for hide in [
        "document.body.insertAdjacentHTML('beforeend', '<div style=\"position:absolute;left:0;top:0;width:300px;height:300px\"></div>')",
        "f.style.visibility = 'hidden'",
        "f.style.pointerEvents = 'none'",
        "f.src = 'https://other.test/x'",
    ] {
        let mut t = listening("mousedown click mouseover");
        t.js(&format!("{hide}; 0"));
        t.tick(0).paint();
        t.click(20, 22);
        let got = heard(&mut t);
        assert!(!got.contains("frame "), "{hide}: {got}");
    }
}

/// Un oyente del marco que lanza, se corta por tiempo o despacha otros sucesos (y mide la pagina)
/// deja todo en su sitio: sigue llegando la entrada a los dos documentos.
#[test]
fn a_blank_frame_listener_may_throw_time_out_or_dispatch() {
    for (act, extra) in [
        ("throw new Error('boom')", ""),
        ("while (true) {}", ""),
        (
            "a.dispatchEvent(new f.contentWindow.MouseEvent('click', { bubbles: true })); b.click(); r.push(f.getBoundingClientRect().width + '/' + a.getBoundingClientRect().width)",
            "click; page; 100/30; ",
        ),
    ] {
        let mut t = Test::scripted();
        // El plazo cuenta CPU del hilo: un bucle sin fin lo agota en cualquier maquina.
        t.script.as_mut().unwrap().task_time = Duration::from_millis(300);
        open_with_frames(
            &mut t,
            "<!DOCTYPE html><style>body { margin: 0 } iframe { display: block; border: 0; width: 100px; height: 50px }</style><body><iframe id=f></iframe><button id=b>b</button><script></script>",
        );
        t.js(&format!(
            "var r = [], d = f.contentDocument; d.body.style.margin = '0'; d.body.innerHTML = '<div id=a style=\"width:30px;height:20px\"></div>'; var a = d.getElementById('a'); \
             a.addEventListener('mousedown', () => {{ r.push('down'); {act} }}, {{ once: true }}); a.addEventListener('click', () => r.push('click')); b.onclick = () => r.push('page'); 0"
        ));
        t.paint();
        t.click(5, 5);
        assert_eq!(heard(&mut t), format!("down; {extra}click"), "{act} {:?}", t.errors());
        t.click(5, 5);
        t.click_on("b");
        assert_eq!(heard(&mut t), "click; page", "{act}");
        assert_eq!([t.js("%frameviews"), t.js("f.getBoundingClientRect().width")], ["1", "100"], "{act}");
    }
}

/// Un oyente puede quitar o navegar el marco a mitad de cualquiera de los sucesos: lo que quede
/// por hacer en su documento no toca la pagina (que no oye nada con las coordenadas de dentro, ni
/// pierde el foco), y la pagina sigue.
#[test]
fn a_blank_frame_listener_may_remove_or_navigate_the_frame() {
    for type_ in ["pointerover", "mouseover", "mousemove", "pointerdown", "mousedown", "pointerup", "mouseup", "click", "contextmenu"] {
        for act in ["f.remove()", "f.src = 'https://other.test/x'"] {
            let mut t = listening("pointerover pointermove mouseover mousemove pointerdown mousedown pointerup mouseup click contextmenu");
            // Los nodos de la pagina comparten numeros con los de dentro: un enfocado delata si algo
            // de lo que quedaba por hacer cae en ella.
            t.js(&format!("b.focus(); a.addEventListener('{type_}', () => {{ r.push('act'); {act} }}); 0"));
            t.click(20, 22);
            t.click_with(20, 22, MouseButton::Right, Modifiers::default());
            t.move_to(300, 300);
            t.tick(0).paint();
            let got = heard(&mut t);
            assert!(got.contains("act"), "{type_} {act}");
            let leaked: Vec<&str> = got.split("; ").filter(|e| e.starts_with("page ") && e.ends_with(" 4,6")).collect();
            assert!(leaked.is_empty(), "{type_} {act}: {leaked:?}");
            assert_eq!(t.js("%frameviews"), "0", "{type_} {act}");
            t.click_on("b");
            assert!(heard(&mut t).contains("page click b "), "{type_} {act}");
        }
    }
}

/// Un oyente del marco navega la pagina entera: se pide al anfitrion y la accion termina.
#[test]
fn a_blank_frame_listener_may_navigate_the_page() {
    let mut t = listening("click");
    t.js("a.addEventListener('mousedown', () => location.href = 'https://example.test/otra'); 0");
    t.click(20, 22);
    assert_eq!(t.host.navigations.len(), 1);
    assert_eq!(t.host.navigations[0].url, "https://example.test/otra");
    assert_eq!(heard(&mut t), "frame click a 4,6");
    assert_eq!(t.js("%frameviews"), "1");
}

/// Las ventanas que se piden abrir: (clave, gesto, sin `opener`).
fn opened(t: &mut Test) -> Vec<(u32, bool, bool)> {
    let ops = std::mem::take(&mut t.host.window_ops);
    ops.into_iter()
        .filter_map(|op| match op {
            WindowOp::Open { key, user_gesture, noopener, .. } => Some((key, user_gesture, noopener)),
            _ => None,
        })
        .collect()
}

/// Un gesto en el marco vale para una sola ventana en toda la familia, la abra quien la abra.
#[test]
fn a_gesture_opens_one_window_for_the_whole_family() {
    for first in ["w.open('https://example.test/a')", "open('https://example.test/a')"] {
        let mut t = listening("click");
        t.js("document.body.insertAdjacentHTML('beforeend', '<iframe id=s></iframe>'); s.contentWindow; 0");
        let open = format!(
            "r.push(String(navigator.userActivation.isActive + ' ' + w.navigator.userActivation.isActive + ' ' + s.contentWindow.navigator.userActivation.isActive)); \
                            {first}; w.open('https://example.test/b'); open('https://example.test/c'); s.contentWindow.open('https://example.test/d'); \
                            r.push(String(navigator.userActivation.isActive || w.navigator.userActivation.isActive || s.contentWindow.navigator.userActivation.isActive))"
        );
        t.js(&format!("a.addEventListener('click', () => {{ {open} }}); 0"));
        t.click(20, 22);
        assert_eq!(heard(&mut t), "frame click a 4,6; true true true; false", "{first}");
        let ops = opened(&mut t);
        assert_eq!(ops.iter().map(|o| o.1).collect::<Vec<_>>(), [true, false, false, false], "{first}");
        // Cada una con su clave: son las que conoce el navegador.
        let mut keys: Vec<u32> = ops.iter().map(|o| o.0).collect();
        keys.dedup();
        assert_eq!(keys.len(), 4, "{keys:?}");
    }
    // Y el clic en la pagina vale para el marco.
    let mut t = listening("click");
    t.js("b.onclick = () => r.push(String(w.navigator.userActivation.isActive)); 0");
    t.click_on("b");
    assert!(heard(&mut t).ends_with("; true"));
}

/// Desde un marco en blanco se abren ventanas como desde la pagina, salvo que su elemento o la
/// pagina no lo dejen; con `noopener` no queda con que llegar a ellas.
#[test]
fn a_blank_frame_opens_windows_only_where_allowed() {
    let none: &[(u32, bool, bool)] = &[];
    for (sandbox, blocked_page, opens) in [
        (None, false, true),
        (Some("allow-same-origin allow-scripts"), false, false),
        // Una pestana no hereda el aislamiento: sin salir de el no se abre.
        (Some("allow-same-origin allow-scripts allow-popups"), false, false),
        (Some("allow-same-origin allow-scripts allow-popups-to-escape-sandbox"), false, false),
        (Some("allow-same-origin allow-scripts allow-popups allow-popups-to-escape-sandbox"), false, true),
        (Some("allow-same-origin allow-scripts allow-popups allow-popups-to-escape-sandbox"), true, false),
        (None, true, false),
    ] {
        let mut t = Test::scripted();
        let attr = sandbox.map_or(String::new(), |s| format!("sandbox='{s}'"));
        open_with_frames(
            &mut t,
            &format!("<!DOCTYPE html><body style='margin:0'><iframe id=f {attr} style='border:0;display:block'></iframe><script></script>"),
        );
        if blocked_page {
            let state = WindowState::Context { opener: false, script_opened: false, name: String::new(), popups_blocked: true, unblocked: false };
            t.page.window_state(&mut t.host, state);
        }
        t.js(
            "var r = [], w = f.contentWindow; w.addEventListener('click', () => { r.push(String(w.open('https://example.test/x', '_blank', 'noopener'))) }); 0",
        );
        t.paint();
        t.click(20, 30);
        assert_eq!(heard(&mut t), "null", "{sandbox:?} {blocked_page}");
        let ops = opened(&mut t);
        if opens {
            assert_eq!(ops.iter().map(|o| (o.1, o.2)).collect::<Vec<_>>(), [(true, true)], "{sandbox:?}");
        } else {
            assert_eq!(ops, none, "{sandbox:?} {blocked_page}");
        }
    }
}

/// Pulsar dentro de un marco le quita el foco a la pagina (lo que se teclee ya no va a su campo),
/// salvo que el documento de dentro cancele la pulsacion.
#[test]
fn a_press_inside_a_blank_frame_takes_the_focus_from_the_page() {
    for cancel in [false, true] {
        let mut t = listening("click");
        t.js("document.body.insertAdjacentHTML('beforeend', '<input id=i>'); i.onblur = () => r.push('blur'); i.focus(); 0");
        if cancel {
            t.js("a.addEventListener('mousedown', e => e.preventDefault()); 0");
        }
        t.click(20, 22);
        t.text("x");
        let want = if cancel { ["frame click a 4,6", "i x"] } else { ["blur; frame click a 4,6", "body "] };
        assert_eq!([heard(&mut t), t.js("(document.activeElement.id || document.activeElement.localName) + ' ' + i.value")], want, "{cancel}");
    }
}

// --- Desplazamiento de los documentos en blanco ---

/// La rueda en `(x, y)`: `notches` muescas hacia abajo. Con `precise` salta; sin el, se anima.
fn wheel_at(t: &mut Test, x: i32, y: i32, notches: f32, precise: bool) {
    t.input(InputEvent::Wheel { x, y, dx: 0.0, dy: -notches, precise, mods: Modifiers::default() });
    // Si se anima, el aviso del final llega en el paso siguiente.
    t.tick(1000).paint();
    t.tick(16).paint();
}

/// Cuanto se han desplazado el marco y la pagina.
fn scrolled(t: &mut Test) -> String {
    t.js("Math.round(w.scrollY) + ' ' + Math.round(scrollY)")
}

/// La rueda sobre un marco en blanco mueve su documento, con sus avisos, y la pagina solo cuando
/// el de dentro no da mas; la rueda no la oye la pagina.
#[test]
fn the_wheel_scrolls_a_blank_frame_and_then_the_page() {
    for precise in [true, false] {
        let mut t = painted("");
        t.js("var r = []; d.body.insertAdjacentHTML('beforeend', '<div style=\"height:100px\"></div><div style=\"width:30px;height:20px;background:green\"></div>'); \
              w.addEventListener('wheel', () => r.push('frame wheel'), { passive: true }); addEventListener('wheel', () => r.push('page wheel'), { passive: true }); \
              d.addEventListener('scroll', () => r.push('frame scroll')); 0");
        t.paint();
        // El contenido mide 140 y el hueco 50.
        wheel_at(&mut t, 20, 22, 0.4, precise);
        assert_eq!(scrolled(&mut t), "40 0", "{precise}");
        let got = heard(&mut t);
        assert!(got.starts_with("frame wheel; frame scroll") && !got.contains("page"), "{precise}: {got}");
        wheel_at(&mut t, 20, 22, 2.0, precise);
        assert_eq!(scrolled(&mut t), "90 0", "{precise}");
        // Lo de abajo esta a la vista.
        assert_eq!(at(&mut t, 20, 50), GREEN, "{precise}");
        heard(&mut t);
        wheel_at(&mut t, 20, 22, 0.1, precise);
        assert_eq!(scrolled(&mut t), "90 10", "{precise}");
        assert_eq!(heard(&mut t), "frame wheel", "{precise}");
        // Hacia arriba, otra vez primero el marco.
        wheel_at(&mut t, 20, 22, -0.4, precise);
        assert_eq!(scrolled(&mut t), "50 10", "{precise}");
    }
}

/// Si el marco no se desplaza (contenido que cabe, `overflow: hidden`, `scrolling=no`), la rueda
/// es de la pagina; si su oyente la cancela, de nadie.
#[test]
fn a_blank_frame_that_cannot_scroll_passes_the_wheel_on() {
    let tall = "d.body.insertAdjacentHTML('beforeend', '<div style=\"height:100px\"></div>')";
    for (setup, scrolling, expected) in [
        ("0", "", "0 100"),
        ("d.documentElement.style.overflow = 'hidden'", "", "0 100"),
        ("0", "no", "0 100"),
        ("w.addEventListener('wheel', e => e.preventDefault(), { passive: false })", "", "0 0"),
    ] {
        let mut t = painted("");
        if !scrolling.is_empty() {
            t.js("f.setAttribute('scrolling', 'no'); 0");
        }
        if setup != "0" || !scrolling.is_empty() {
            t.js(&format!("{tall}; {setup}; 0"));
        }
        t.paint();
        wheel_at(&mut t, 20, 22, 1.0, true);
        assert_eq!(scrolled(&mut t), expected, "{setup} {scrolling}");
    }
}

/// Dentro del marco se mueve primero la caja que hay bajo el raton, luego su documento y al final
/// la pagina.
#[test]
fn the_wheel_goes_up_from_a_box_inside_a_blank_frame() {
    let mut t = painted("");
    t.js("d.body.innerHTML = '<div id=z style=\"width:80px;height:30px;overflow:auto\"><div style=\"height:70px\"></div></div><div style=\"height:100px\"></div>'; 0");
    t.paint();
    let state = "d.getElementById('z').scrollTop + ' ' + Math.round(w.scrollY) + ' ' + Math.round(scrollY)";
    wheel_at(&mut t, 20, 22, 1.0, true);
    assert_eq!(t.js(state), "40 0 0");
    wheel_at(&mut t, 20, 22, 2.0, true);
    assert_eq!(t.js(state), "40 80 0");
    wheel_at(&mut t, 20, 22, 0.1, true);
    assert_eq!(t.js(state), "40 80 10");
}

/// Si el compositor ya movio la pagina, el documento de dentro aun oye la rueda; y el oyente que
/// quita su marco no deja nada que desplazar.
#[test]
fn the_wheel_listeners_of_a_blank_frame_hear_it_and_may_remove_it() {
    let mut t = painted("");
    t.js("var r = []; w.addEventListener('wheel', e => r.push('frame ' + e.clientX + ',' + e.clientY), { passive: true }); \
          addEventListener('wheel', () => r.push('page'), { passive: true }); 0");
    t.paint();
    let event = InputEvent::Wheel { x: 20, y: 22, dx: 0.0, dy: -1.0, precise: true, mods: Modifiers::default() };
    t.page.wheel_seen(&mut t.host, &event);
    assert_eq!(heard(&mut t), "frame 4,6");
    // Sin oyente en la pagina tampoco se pierde.
    let mut t = painted("");
    t.js("var r = []; w.addEventListener('wheel', () => r.push('frame'), { passive: true }); 0");
    t.paint();
    t.page.wheel_seen(&mut t.host, &event);
    assert_eq!(heard(&mut t), "frame");
    t.js("w.addEventListener('wheel', () => f.remove()); 0");
    wheel_at(&mut t, 20, 22, 1.0, true);
    assert_eq!(t.js("Math.round(scrollY) + ' ' + document.querySelectorAll('iframe').length"), "0 0");
}

/// El documento de dentro se desplaza por sus propias funciones, con su aviso, sin mover la pagina
/// si el marco ya esta a la vista.
#[test]
fn a_blank_frame_document_can_scroll_itself() {
    let mut t = painted("");
    t.js("var r = []; d.body.insertAdjacentHTML('beforeend', '<div style=\"height:100px\"></div><div id=g style=\"width:30px;height:20px;background:green\"></div><div style=\"height:100px\"></div>'); \
          d.addEventListener('scroll', () => r.push('scroll ' + w.scrollY)); 0");
    t.paint();
    t.js("w.scrollTo(0, 40); 0");
    t.tick(16);
    assert_eq!([scrolled(&mut t), heard(&mut t)], ["40 0", "scroll 40"]);
    t.js("w.scrollBy(0, 5); 0");
    t.tick(16);
    assert_eq!(scrolled(&mut t), "45 0");
    t.js("d.documentElement.scrollTop = 0; 0");
    t.tick(16);
    assert_eq!(scrolled(&mut t), "0 0");
    t.js("d.getElementById('g').scrollIntoView(); 0");
    t.tick(16).paint();
    assert_eq!(scrolled(&mut t), "120 0");
    assert_eq!(at(&mut t, 20, 20), GREEN);
}

/// La barra de desplazamiento del marco se arrastra.
#[test]
fn the_scrollbar_of_a_blank_frame_can_be_dragged() {
    let mut t = painted("");
    t.js("var r = []; d.body.insertAdjacentHTML('beforeend', '<div style=\"height:100px\"></div>'); \
          for (const type of ['mousedown', 'mouseup', 'click']) w.addEventListener(type, () => r.push(type), true); 0");
    t.paint();
    let none = Modifiers::default();
    // La barra vertical, pegada al borde derecho del contenido (16..116), con el tirador arriba.
    t.move_to(112, 20);
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 112, y: 20, clicks: 1, mods: none });
    t.input(InputEvent::MouseMove { x: 112, y: 200, left: true, mods: none });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 112, y: 200, mods: none });
    t.tick(16).paint();
    assert_eq!(scrolled(&mut t), "70 0");
    // Como en la pagina, la barra no da sucesos de raton.
    assert_eq!(heard(&mut t), "");
}

/// Lo que se arrastra desde dentro sigue siendo del marco fuera de su hueco, hasta soltar; y lo
/// que se arrastra desde la pagina no entra en el.
#[test]
fn a_drag_stays_with_the_document_where_it_started() {
    let mut t = listening("mousemove mousedown mouseup click mouseover");
    let none = Modifiers::default();
    t.move_to(20, 22);
    heard(&mut t);
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 22, clicks: 1, mods: none });
    heard(&mut t);
    t.input(InputEvent::MouseMove { x: 300, y: 300, left: true, mods: none });
    t.input(InputEvent::MouseMove { x: 2, y: 3, left: true, mods: none });
    let got = heard(&mut t);
    assert!(got.contains("frame mousemove html 284,284") && got.contains("frame mousemove html -14,-13") && !got.contains("page "), "{got}");
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 300, y: 300, mods: none });
    let got = heard(&mut t);
    assert!(got.starts_with("frame mouseup html 284,284") && !got.contains("click"), "{got}");
    assert!(got.contains("page mouseover body 300,300"), "{got}");

    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 300, y: 300, clicks: 1, mods: none });
    t.input(InputEvent::MouseMove { x: 20, y: 22, left: true, mods: none });
    let got = heard(&mut t);
    assert!(!got.contains("frame "), "{got}");
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 20, y: 22, mods: none });
    let got = heard(&mut t);
    assert!(!got.contains("frame mouseup") && !got.contains("frame click"), "{got}");

    // Tampoco lo que no selecciona texto al arrastrar.
    t.move_to(20, 90);
    heard(&mut t);
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 90, clicks: 1, mods: none });
    assert!(heard(&mut t).contains("page mousedown b "));
    t.input(InputEvent::MouseMove { x: 20, y: 22, left: true, mods: none });
    let got = heard(&mut t);
    assert!(!got.contains("frame "), "{got}");
}

// --- Enlaces y formularios de los documentos en blanco ---

/// Lo que el anfitrion recibe desde la ultima vez: (destino, url, metodo, disposicion, gesto,
/// `opener`). `page` es la pagina misma; `frame`, el marco `f`.
fn asked(t: &mut Test) -> Vec<String> {
    use rsm_engine::host::WindowRef;
    let key = t.host.frame_loads.first().map_or(0, |f| f.0);
    let line = |to: &str, r: &NavigationRequest| {
        format!(
            "{to} {} {} {:?} {}{}",
            r.url,
            r.method,
            r.disposition,
            if r.user_gesture { "gesto" } else { "sin gesto" },
            if r.opener { " opener" } else { "" }
        )
    };
    let mut out: Vec<String> = t.host.navigations.drain(..).map(|r| line("page", &r)).collect();
    out.extend(t.host.frame_navigations.drain(..).map(|(w, name, r)| {
        let to = match w {
            Some(WindowRef::Child(k)) if k == key => "frame".to_string(),
            Some(w) => format!("{w:?}"),
            None => name,
        };
        line(&to, &r)
    }));
    out
}

/// La pagina de [`painted`] con `frame` como marco y `body` dentro de el.
fn linking(sandbox: &str, body: &str) -> Test {
    let mut t = Test::scripted();
    open_with_frames(
        &mut t,
        &format!(
            "<!DOCTYPE html><style>body {{ margin: 0 }} iframe {{ display: block; border: 0; width: 200px; height: 100px }}</style>\
             <body><iframe id=f name=mine {sandbox}></iframe><script></script>"
        ),
    );
    t.js(&format!("var d = f.contentDocument, w = f.contentWindow; d.body.style.margin = '0'; d.body.innerHTML = '{body}'; 0"));
    t.paint();
    t
}

const LINK: &str = "<a id=l href=\"https://example.test/a\" style=\"display:block;width:40px;height:20px\">x</a>";

/// El clic en un enlace de dentro navega el marco; `target` y `rel` deciden otra cosa.
#[test]
fn a_link_in_a_blank_frame_navigates_by_its_target() {
    let url = "https://example.test/a GET";
    for (attrs, expected) in [
        ("", format!("frame {url} CurrentTab gesto opener")),
        ("target=_self", format!("frame {url} CurrentTab gesto opener")),
        ("target=mine", format!("frame {url} CurrentTab gesto opener")),
        ("target=_parent", format!("page {url} CurrentTab gesto opener")),
        ("target=_top", format!("_top {url} CurrentTab gesto opener")),
        ("target=otra", format!("otra {url} ForegroundTab gesto opener")),
        ("target=otra rel=noopener", format!("otra {url} ForegroundTab gesto")),
        ("target=_blank", format!("page {url} ForegroundTab gesto")),
        ("target=_blank rel=opener", format!("_blank {url} ForegroundTab gesto opener")),
    ] {
        let mut t = linking("", LINK);
        t.js(&format!("for (const [k, v] of '{attrs}'.split(' ').filter(Boolean).map(a => a.split('='))) d.getElementById('l').setAttribute(k, v); 0"));
        t.click(10, 10);
        assert_eq!(asked(&mut t), [expected], "{attrs}");
    }
    let mut t = linking("", LINK);
    t.click_with(10, 10, MouseButton::Left, Modifiers { ctrl: true, ..Default::default() });
    assert_eq!(asked(&mut t).len(), 1);
    t.click_with(10, 10, MouseButton::Middle, Modifiers::default());
    assert_eq!(asked(&mut t), [format!("page {url} BackgroundTab gesto")]);
}

/// El boton central sobre un enlace que no abre nada no cambia donde va lo que pida su oyente.
#[test]
fn a_middle_click_that_opens_nothing_leaves_other_navigations_alone() {
    let mut t = linking("", "<a id=l href=\"javascript:void 0\" style=\"display:block;width:40px;height:20px\">x</a>");
    t.js("d.getElementById('l').addEventListener('auxclick', () => w.location.href = 'https://example.test/b'); 0");
    t.click_with(10, 10, MouseButton::Middle, Modifiers::default());
    assert_eq!(asked(&mut t), ["frame https://example.test/b GET CurrentTab sin gesto opener"]);
    // El que si abre es un gesto del usuario, sin ninguno anterior.
    let mut t = linking("", LINK);
    t.click_with(10, 10, MouseButton::Middle, Modifiers::default());
    assert_eq!(asked(&mut t), ["page https://example.test/a GET BackgroundTab gesto"]);
}

/// El referente sigue a quien pide: el del documento, salvo que el enlace diga otra cosa.
#[test]
fn a_link_in_a_blank_frame_keeps_the_referrer_rules() {
    for (attrs, expected) in [("", "None"), ("rel=noreferrer", "Some(NoReferrer)"), ("referrerpolicy=origin", "Some(Origin)")] {
        let mut t = linking("", LINK);
        t.js(&format!("for (const [k, v] of '{attrs}'.split(' ').filter(Boolean).map(a => a.split('='))) d.getElementById('l').setAttribute(k, v); 0"));
        t.click(10, 10);
        let got = t.host.frame_navigations.pop().expect("navegacion").2;
        assert_eq!(format!("{:?}", got.referrer_policy), expected, "{attrs}");
    }
}

/// Las navegaciones que piden sus scripts salen igual.
#[test]
fn a_blank_frame_script_can_navigate_it() {
    let mut t = linking("", LINK);
    t.js("w.location.href = 'https://example.test/b'; 0");
    assert_eq!(asked(&mut t), ["frame https://example.test/b GET CurrentTab sin gesto opener"]);
    t.js("d.getElementById('l').click(); 0");
    assert_eq!(asked(&mut t), ["frame https://example.test/a GET CurrentTab sin gesto opener"]);
}

const FORM: &str =
    "<form action=\"https://example.test/s\"><input type=hidden name=q value=1><button id=s style=\"display:block;width:40px;height:20px\">s</button></form>";

/// Los formularios se envian con su metodo y su cuerpo, y pasan por el `submit` y el
/// `form-action` de su documento.
#[test]
fn a_form_in_a_blank_frame_is_submitted() {
    let mut t = linking("", FORM);
    t.click(10, 10);
    assert_eq!(asked(&mut t), ["frame https://example.test/s?q=1 GET CurrentTab gesto opener"]);
    t.js("d.forms[0].method = 'post'; d.forms[0].target = '_parent'; 0");
    t.click(10, 10);
    let got = &t.host.navigations[0];
    assert_eq!((got.body.as_deref(), got.content_type.as_deref(), got.form), (Some(&b"q=1"[..]), Some("application/x-www-form-urlencoded"), true));
    assert_eq!(asked(&mut t), ["page https://example.test/s POST CurrentTab gesto opener"]);
    t.js("d.forms[0].addEventListener('submit', e => e.preventDefault()); 0");
    t.click(10, 10);
    assert_eq!(asked(&mut t), [""; 0]);
    t.js("d.forms[0].submit(); 0");
    assert_eq!(asked(&mut t), ["page https://example.test/s POST CurrentTab gesto opener"]);
    t.js(
        "d.head.insertAdjacentHTML('beforeend', '<meta http-equiv=Content-Security-Policy content=\"form-action https://otro.test\">'); d.forms[0].submit(); 0",
    );
    assert_eq!(asked(&mut t), [""; 0]);
}

/// El `form-action` de la pagina lo hereda el documento en blanco, con su `'self'`.
#[test]
fn a_blank_frame_inherits_the_form_action_of_its_page() {
    for (action, expected) in [("https://example.test/s", 1), ("https://otro.test/s", 0)] {
        let mut t = Test::scripted();
        open_with_frames(
            &mut t,
            "<!DOCTYPE html><meta http-equiv=Content-Security-Policy content=\"form-action 'self'\"><body style='margin:0'><iframe id=f style='display:block;border:0'></iframe><script></script>",
        );
        t.js(&format!("const d = f.contentDocument; d.body.style.margin = '0'; d.body.innerHTML = '<form action=\"{action}\"><button style=\"display:block;width:40px;height:20px\">s</button></form>'; 0"));
        t.paint();
        t.click(10, 10);
        assert_eq!(asked(&mut t).len(), expected, "{action}");
    }
}

/// Sin `allow-same-origin` su origen es opaco: la pagina no llega a su documento, asi que no
/// tiene contenido ni puede salir nada de el con el origen de la pagina. Tampoco uno de mas dentro.
#[test]
fn a_sandboxed_blank_frame_without_same_origin_has_nothing_to_send() {
    let all = "allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-top-navigation";
    for flags in ["", "allow-scripts", all] {
        let mut t = Test::scripted();
        open_with_frames(
            &mut t,
            &format!(
                "<!DOCTYPE html><body style='margin:0'><iframe id=f sandbox='{flags}' style='display:block;border:0;width:200px;height:100px'></iframe>\
                 <iframe id=h style='display:block;border:0;width:200px;height:100px'></iframe><script></script>"
            ),
        );
        t.js(&format!("h.contentDocument.body.style.margin = '0'; h.contentDocument.body.innerHTML = '<iframe id=g sandbox=\"{flags}\" style=\"display:block;border:0;width:200px;height:100px\"></iframe>'; 0"));
        t.paint();
        let reach = "const g = h.contentDocument.getElementById('g'); let w; try { w = typeof f.contentWindow.document } catch (e) { w = e.name } \
                     [f.contentDocument, g.contentDocument, w].join()";
        assert_eq!(t.js(reach), ",,SecurityError", "{flags}");
        for y in [10, 110] {
            t.click(10, y);
            t.click_with(10, y, MouseButton::Middle, Modifiers::default());
        }
        assert!(t.host.navigations.is_empty() && t.host.frame_navigations.is_empty() && t.host.window_ops.is_empty(), "{flags}");
        // Solo tiene vista el marco de fuera, que si es del mismo origen.
        assert_eq!(t.js("%frameviews"), "1", "{flags}");
    }
}

/// El `sandbox` del elemento rige lo que se pide desde dentro, tambien sin scripts.
#[test]
fn the_sandbox_of_the_frame_limits_what_its_links_and_forms_can_do() {
    let same = "sandbox=\"allow-same-origin";
    for (flags, target, allowed) in [
        ("", "_self", true),
        ("", "_parent", false),
        ("", "_top", false),
        ("", "_blank", false),
        ("", "otra", false),
        (" allow-top-navigation", "_parent", true),
        (" allow-top-navigation", "_top", true),
        (" allow-top-navigation-by-user-activation", "_top", true),
        (" allow-popups", "_blank", false),
        (" allow-popups allow-popups-to-escape-sandbox", "_blank", true),
        (" allow-popups allow-popups-to-escape-sandbox", "otra", true),
    ] {
        let mut t = linking(&format!("{same}{flags}\""), LINK);
        t.js(&format!("d.getElementById('l').target = '{target}'; 0"));
        t.click(10, 10);
        let got = asked(&mut t);
        assert_eq!(got.len(), usize::from(allowed), "{flags} {target}: {got:?}");
        // Cambiar el atributo despues no cambia lo del documento que ya se muestra.
        t.js("f.setAttribute('sandbox', 'allow-same-origin allow-top-navigation allow-popups allow-popups-to-escape-sandbox'); 0");
        t.click(10, 10);
        assert_eq!(asked(&mut t).len(), usize::from(allowed), "{flags} {target} cambiado");
    }
    for (flags, allowed) in [("", false), (" allow-forms", true)] {
        let mut t = linking(&format!("{same}{flags}\""), FORM);
        t.click(10, 10);
        assert_eq!(asked(&mut t).len(), usize::from(allowed), "{flags}");
    }
    // Lo mismo por `window.open` hacia una ventana que lo contiene.
    for (flags, allowed) in [("", false), (" allow-top-navigation", true)] {
        let mut t = linking(&format!("{same} allow-scripts{flags}\""), LINK);
        t.js("w.open('https://example.test/a', '_top'); w.open('https://example.test/a', '_parent'); 0");
        assert_eq!(asked(&mut t).len(), if allowed { 2 } else { 0 }, "{flags}");
    }
    // Sin activacion del usuario no vale la bandera que la pide.
    let mut t = linking(&format!("{same} allow-scripts allow-top-navigation-by-user-activation\""), LINK);
    t.js("d.getElementById('l').target = '_top'; d.getElementById('l').click(); 0");
    assert_eq!(asked(&mut t), [""; 0]);
}

/// Un documento en blanco dentro de otro aislado no puede mas que el.
#[test]
fn a_nested_blank_frame_cannot_do_more_than_the_sandboxed_one() {
    let inner = "<iframe id=g style=\"display:block;border:0;width:100px;height:50px\"></iframe>";
    for (flags, allowed) in [("", false), (" allow-top-navigation", true)] {
        let mut t = linking(&format!("sandbox=\"allow-same-origin{flags}\""), inner);
        t.js(&format!(
            "const e = d.getElementById('g').contentDocument; e.body.style.margin = '0'; e.body.innerHTML = '{LINK}'; e.getElementById('l').target = '_top'; 0"
        ));
        t.paint();
        t.click(10, 10);
        assert_eq!(asked(&mut t).len(), usize::from(allowed), "{flags}");
    }
    // Y el aislado de dentro no hereda lo que puede el de fuera.
    let mut t = linking("", "<iframe id=g sandbox=allow-same-origin style=\"display:block;border:0;width:100px;height:50px\"></iframe>");
    t.js(&format!(
        "const e = d.getElementById('g').contentDocument; e.body.style.margin = '0'; e.body.innerHTML = '{LINK}'; e.getElementById('l').target = '_top'; 0"
    ));
    t.paint();
    t.click(10, 10);
    assert_eq!(asked(&mut t), [""; 0]);
}

/// Un enlace o formulario que quita su marco al pulsarlo no navega nada: tampoco la pagina.
#[test]
fn a_link_that_removes_its_frame_navigates_nothing() {
    for (body, target) in [(LINK, "_self"), (LINK, "_parent"), (LINK, "_top"), (LINK, "_blank"), (FORM, "_parent")] {
        let mut t = linking("", body);
        t.js(&format!("const e = d.querySelector('a, button'); (e.form || e).target = '{target}'; e.addEventListener('click', () => f.remove()); 0"));
        t.click(10, 10);
        assert_eq!(asked(&mut t), [""; 0], "{target}");
    }
}

/// Desde un documento en blanco dentro de otro, `_parent` es el marco de la pagina y `_top` la
/// pestana.
#[test]
fn links_of_a_nested_blank_frame_resolve_from_their_place() {
    let inner = "<iframe id=g style=\"display:block;border:0;width:100px;height:50px\"></iframe>";
    for (target, expected) in [("_parent", vec!["frame"]), ("_top", vec!["_top"]), ("_self", vec![])] {
        let mut t = linking("", inner);
        t.js(&format!(
            "const e = d.getElementById('g').contentDocument; e.body.style.margin = '0'; e.body.innerHTML = '{LINK}'; e.getElementById('l').target = '{target}'; 0"
        ));
        t.paint();
        t.click(10, 10);
        let got: Vec<String> = asked(&mut t).iter().map(|s| s.split(' ').next().unwrap_or_default().to_string()).collect();
        assert_eq!(got, expected, "{target}");
    }
}

/// Carga lo que el motor haya pedido desde la ultima vez.
fn load_asked(t: &mut Test) {
    for k in std::mem::take(&mut t.host.frame_loads).into_iter().map(|f| f.0) {
        t.page.frame_loaded(&mut t.host, k);
    }
    t.settle();
}

/// `make(sandbox)` pone un marco; `runs(f)`, si un guion insertado en su documento corre.
const SANDBOXING: &str = "var make = sb => { const f = document.createElement('iframe'); if (sb !== null) f.setAttribute('sandbox', sb); document.body.appendChild(f); return f; };
    var runs = f => { const d = f.contentDocument; if (!d) return 'sin acceso'; window.ran = false; const s = d.createElement('script'); s.textContent = 'parent.ran = true'; d.body.appendChild(s); return window.ran; }; 0";

/// Como en Chrome, al documento inicial lo rige el `sandbox` que habia al insertar el marco, se
/// cambie el atributo antes o despues de mirarlo.
#[test]
fn a_blank_frame_keeps_the_sandbox_it_was_inserted_with() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><iframe id=parsed sandbox='allow-same-origin'></iframe><script></script>");
    t.js(SANDBOXING);
    for (code, expected) in [
        ("const f = make('allow-same-origin'); f.removeAttribute('sandbox'); runs(f)", "false"),
        ("const f = make(''); f.removeAttribute('sandbox'); runs(f)", "sin acceso"),
        ("const f = make(null); f.setAttribute('sandbox', ''); runs(f)", "true"),
        ("const f = make(null); runs(f); f.setAttribute('sandbox', ''); runs(f)", "true"),
        ("const f = make('allow-same-origin'); f.sandbox.add('allow-scripts'); runs(f)", "false"),
        ("const f = make('allow-same-origin'); f.getAttributeNode('sandbox').value = 'allow-same-origin allow-scripts'; runs(f)", "false"),
        ("const f = make('allow-same-origin'); f.toggleAttribute('sandbox'); runs(f)", "false"),
        // Vuelto a insertar o movido (que lo vuelve a cargar), el de ahora.
        ("const f = make(null); runs(f); f.setAttribute('sandbox', ''); f.remove(); document.body.appendChild(f); runs(f)", "sin acceso"),
        ("const f = make(''); f.setAttribute('sandbox', 'allow-same-origin allow-scripts'); f.remove(); document.body.appendChild(f); runs(f)", "true"),
        (
            "const f = make(null); runs(f); f.setAttribute('sandbox', 'allow-same-origin'); document.body.insertBefore(f, document.body.firstChild); runs(f)",
            "false",
        ),
        // `moveBefore` no lo vuelve a cargar.
        ("const f = make(null); runs(f); f.setAttribute('sandbox', ''); document.body.moveBefore(f, document.body.firstChild); runs(f)", "true"),
        ("const f = document.getElementById('parsed'); f.removeAttribute('sandbox'); runs(f)", "false"),
    ] {
        assert_eq!(t.js(&format!("{{ {code} }}")), expected, "{code}");
    }
}

/// Ese `sandbox` vale tambien para sus formularios y sus ventanas.
#[test]
fn what_a_blank_frame_may_send_does_not_follow_the_attribute() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><script></script>");
    t.js(SANDBOXING);
    let form = "const d = f.contentDocument; d.body.innerHTML = '<form action=\"https://example.test/s\"></form>'; d.forms[0].submit()";
    let open = "const w = f.contentWindow.open('https://example.test/w'); String(w === null)";
    t.js(&format!("{{ const f = make('allow-same-origin'); f.removeAttribute('sandbox'); {form}; 0 }}"));
    assert_eq!(asked(&mut t), [""; 0]);
    assert_eq!(
        t.js(&format!(
            "{{ const f = make('allow-same-origin'); f.setAttribute('sandbox', 'allow-same-origin allow-popups allow-popups-to-escape-sandbox'); {open} }}"
        )),
        "true"
    );
    assert_eq!(opened(&mut t), []);
    // Y al reves: lo que se le quita despues lo conserva.
    t.js(&format!("{{ const f = make('allow-same-origin allow-forms'); f.setAttribute('sandbox', 'allow-same-origin'); {form}; 0 }}"));
    assert_eq!(asked(&mut t).len(), 1);
}

/// Un documento nuevo (`src`, `srcdoc`) toma el `sandbox` de entonces; mientras no llega, sigue el
/// de antes. Una URL `javascript:` corre en el que hay.
#[test]
fn a_blank_frame_that_loads_again_takes_the_sandbox_of_that_moment() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><script></script>");
    t.js(SANDBOXING);
    // Con la primera carga ya hecha.
    t.js("var a = make(null), b = make('allow-same-origin'), c = make(null), was = [a, b, c].map(f => f.contentDocument); 0");
    load_asked(&mut t);
    t.js("a.setAttribute('sandbox', 'allow-same-origin'); a.src = 'about:blank'; b.removeAttribute('sandbox'); b.src = 'about:blank'; \
          c.setAttribute('sandbox', 'allow-same-origin'); c.src = 'javascript:void 0'; 0");
    assert_eq!(t.js("[a, b, c].map((f, i) => f.contentDocument === was[i]) + ' ' + [a, b, c].map(runs)"), "true,true,true true,false,true");
    load_asked(&mut t);
    assert_eq!(t.js("[a, b, c].map((f, i) => f.contentDocument === was[i]) + ' ' + [a, b, c].map(runs)"), "false,false,true false,true,true");
    // Tambien cuando lo pide `location`, que no toca el elemento.
    t.js("var g = make(null); 0");
    let key = t.host.frame_loads[0].0;
    load_asked(&mut t);
    t.js("var old = g.contentDocument; g.setAttribute('sandbox', 'allow-same-origin'); g.contentWindow.location.reload(); 0");
    assert_eq!(t.js("String(g.contentDocument === old) + runs(g)"), "truetrue");
    t.page.frame_loaded(&mut t.host, key);
    t.settle();
    assert_eq!(t.js("String(g.contentDocument === old) + runs(g)"), "falsefalse");
    // Antes de la primera: pedir otro documento cuenta, cambiar solo el atributo no.
    t.js("var d = make(null), e = make(null); d.contentDocument; e.contentDocument; d.setAttribute('sandbox', 'allow-same-origin'); d.src = 'about:blank'; \
          e.setAttribute('sandbox', 'allow-same-origin'); 0");
    load_asked(&mut t);
    assert_eq!(t.js("[runs(d), runs(e)].join()"), "false,true");
}

/// Los oyentes de `beforeunload` que dispara una navegacion pedida desde un marco en blanco no
/// pueden navegar, ni por la pagina ni por el marco.
#[test]
fn a_beforeunload_listener_cannot_navigate_when_a_blank_frame_leaves_the_page() {
    for (target, to) in [("_parent", "page"), ("_top", "_top")] {
        let mut t = linking("", LINK);
        t.js(&format!(
            "var times = 0; d.getElementById('l').target = '{target}'; const other = d.createElement('a'); other.href = 'https://example.test/b'; d.body.appendChild(other); \
             onbeforeunload = () => {{ times++; location.href = 'https://example.test/c'; other.click(); window.open('https://example.test/d'); history.back() }}; 0"
        ));
        t.click(10, 10);
        assert_eq!(asked(&mut t), [format!("{to} https://example.test/a GET CurrentTab gesto opener")]);
        // Lo pide el navegador al recibir la navegacion; el motor no lo dispara por su cuenta.
        assert_eq!(t.js("times"), "0", "{target}");
        t.page.before_unload(&mut t.host);
        t.settle();
        assert_eq!(t.js("times"), "1", "{target}");
        assert_eq!(asked(&mut t), [""; 0], "{target}");
        assert_eq!(opened(&mut t), [], "{target}");
    }
}

/// Lo que deciden las URL `javascript:` (si corren y a que ventana llegan) sale del mismo
/// `sandbox`, no del atributo de ahora.
#[test]
fn javascript_urls_of_a_blank_frame_follow_its_document_not_the_attribute() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body><script></script>");
    t.js(SANDBOXING);
    t.js("var ran = [], a = make('allow-same-origin allow-scripts'), b = make('allow-same-origin'); a.contentDocument; b.contentDocument; \
          a.setAttribute('sandbox', 'allow-same-origin'); b.setAttribute('sandbox', 'allow-same-origin allow-scripts'); \
          a.src = 'javascript:parent.ran.push(1);void 0'; b.src = 'javascript:parent.ran.push(2);void 0'; 0");
    load_asked(&mut t);
    assert_eq!(t.js("ran.join()"), "1");
    // Sin `allow-top-navigation` al insertarlo, no llega a la pagina aunque luego se le quite todo.
    t.js("var c = make('allow-same-origin allow-scripts'); c.contentDocument; c.removeAttribute('sandbox'); \
          const s = c.contentDocument.createElement('script'); s.textContent = \"window.open('javascript:window.top.ran.push(3);void 0', '_top')\"; c.contentDocument.body.appendChild(s); 0");
    load_asked(&mut t);
    assert_eq!(t.js("ran.join()"), "1");
}

/// Como en Chrome, el documento que se pide para un marco lleva el `sandbox` que habia al pedirlo
/// (al insertarlo o al ponerle `src` o `srcdoc`), no el que quede cuando el motor atiende el cambio.
#[test]
fn a_frame_is_asked_with_the_sandbox_it_had_when_its_document_was_requested() {
    let mut t = Test::scripted();
    open_with_frames(&mut t, "<!DOCTYPE html><body style='margin:0'><script></script>");
    t.js(SANDBOXING);
    // Sin `settle`: con marcos sin resolver la pagina no termina de cargar.
    let run = |t: &mut Test, code: &str| {
        t.js(&format!("{{ {code} }}; 0"));
        t.tick(0);
        t.paint();
        t.tick(0);
    };
    let asked = |t: &mut Test, code: &str| {
        t.host.frame_loads.clear();
        run(t, code);
        t.host.frame_loads.iter().map(|f| f.1.sandbox.clone()).collect::<Vec<_>>()
    };
    // Todo en la misma tarea.
    for (code, expected) in [
        (
            "const f = document.createElement('iframe'); f.setAttribute('sandbox', 'allow-forms'); f.src = '/a'; document.body.appendChild(f); f.removeAttribute('sandbox')",
            Some("allow-forms"),
        ),
        ("const f = make('allow-forms'); f.src = '/b'; f.removeAttribute('sandbox')", Some("allow-forms")),
        ("const f = make('allow-forms'); f.src = '/c'; f.setAttribute('sandbox', '')", Some("allow-forms")),
        ("const f = make(null); f.src = '/d'; f.setAttribute('sandbox', '')", None),
        ("const f = make(''); f.removeAttribute('sandbox'); f.src = '/e'", None),
        ("const f = make(''); f.removeAttribute('sandbox'); f.src = '/f'; f.setAttribute('sandbox', '')", None),
        ("const f = make(null); f.src = '/g'; f.setAttribute('sandbox', 'allow-popups'); f.src = '/h'; f.setAttribute('sandbox', '')", Some("allow-popups")),
        ("const f = make('allow-forms'); f.srcdoc = 'x'; f.removeAttribute('sandbox')", Some("allow-forms")),
        ("const f = make('allow-forms'); f.removeAttribute('sandbox')", Some("allow-forms")),
    ] {
        assert_eq!(asked(&mut t, code), [expected.map(str::to_string)], "{code}");
    }
    // En tareas distintas: quitarlo no pide nada, y el documento siguiente ya no lo lleva.
    t.host.frame_loads.clear();
    run(&mut t, "window.g = make('allow-forms'); g.src = '/i'");
    for k in std::mem::take(&mut t.host.frame_loads).into_iter().map(|f| f.0) {
        t.page.frame_loaded(&mut t.host, k);
    }
    assert_eq!(asked(&mut t, "g.removeAttribute('sandbox')"), Vec::<Option<String>>::new());
    assert_eq!(asked(&mut t, "g.src = '/j'; g.setAttribute('sandbox', '')"), [None]);
    assert_eq!(asked(&mut t, "g.src = g.src"), [Some(String::new())]);
    // Uno que espera (`loading=lazy`) se pide con el que tenga cuando se acerca.
    run(&mut t, "const tall = document.createElement('div'); tall.style.height = '9000px'; document.body.appendChild(tall)");
    let lazy = "window.l = document.createElement('iframe'); l.setAttribute('sandbox', 'allow-forms'); l.loading = 'lazy'; l.src = '/lazy'; document.body.appendChild(l)";
    assert_eq!(asked(&mut t, lazy), Vec::<Option<String>>::new());
    assert_eq!(asked(&mut t, "l.removeAttribute('sandbox')"), Vec::<Option<String>>::new());
    assert_eq!(asked(&mut t, "l.scrollIntoView()"), [None]);
}

/// El elemento de otro documento del mismo origen: mandan las hojas, los medios y el viewport de
/// su ventana, y el objeto es de la que llama. Como Chrome.
#[test]
fn computed_style_of_an_element_in_a_blank_frame() {
    let mut t = Test::scripted();
    open_with_frames(
        &mut t,
        "<!DOCTYPE html><style>body { margin: 0 } p { color: rgb(255, 0, 0); margin-top: 3px }</style>
         <body><iframe id=f style='width: 200px; height: 100px; border: 0'></iframe><p id=mine>m</p>",
    );
    t.js("var f = document.getElementById('f'), d = f.contentDocument, mine = document.getElementById('mine');
          d.head.innerHTML = '<style>body { margin: 0 } p { color: rgb(0, 128, 0); margin: 0 } p::before { content: \"marco\" } @media (max-width: 300px) { p { margin-left: 7px } } .q { width: 10vw }</style>';
          d.body.innerHTML = '<p id=p class=q>x</p><div style=\"display:none\"><p id=h class=q>h</p></div>';
          var p = d.getElementById('p'), h = d.getElementById('h');
          var cs = (w, e, pseudo, ...names) => { const s = w.getComputedStyle(e, pseudo); return names.map(n => s.getPropertyValue(n)).join('|') };");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("cs(window, p, null, 'color', 'margin-left', 'margin-top', 'width')"), "rgb(0, 128, 0)|7px|0px|20px");
    assert_eq!(t.js("cs(window, h, null, 'color', 'margin-left', 'width') + ' ' + cs(window, p, '::before', 'content')"), "rgb(0, 128, 0)|7px|20px \"marco\"");
    assert_eq!(t.js("cs(f.contentWindow, mine, null, 'color', 'margin-top')"), "rgb(255, 0, 0)|3px");
    assert_eq!(
        t.js("var s = getComputedStyle(p); [s instanceof CSSStyleDeclaration, s instanceof f.contentWindow.CSSStyleDeclaration, s.color, s.length > 0].join()"),
        "true,false,rgb(0, 128, 0),true"
    );
    // El estilo es vivo, y el viewport del marco es el que manda.
    assert_eq!(t.js("f.style.width = '400px'; s.marginLeft + ' ' + s.width"), "0px 40px");
    assert_eq!(t.js("p.style.color = 'blue'; s.color"), "rgb(0, 0, 255)");
    // Un documento sin ventana no tiene estilos.
    assert_eq!(t.js("const x = new DOMParser().parseFromString('<p>x</p>', 'text/html').querySelector('p'); getComputedStyle(x).length + '|' + getComputedStyle(x).color"), "0|");
    assert_eq!(t.js("try { getComputedStyle(d.createTextNode('t')); 'sin error' } catch (e) { e.name }"), "TypeError");
    // Sin el marco, el objeto que habia queda vacio.
    assert_eq!(t.js("f.remove(); [s.length, s.color].join('|')"), "0|");
}
