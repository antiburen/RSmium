//! Ciclo de vida: analisis incremental, hojas de estilo, recursos y estado de carga.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;
use rsm_gfx::Color;

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);

#[test]
fn title_and_states() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><title> Hola \n mundo </title><p id=p>texto");
    assert_eq!(t.host.titles, ["Hola mundo"]);
    assert_eq!(t.host.states.first(), Some(&LoadState::Started));
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
    assert!(glyph_runs(&t.paint()) > 0);
    assert_eq!(t.rect("p")[0], 8.0);
}

#[test]
fn stylesheet_blocks_first_paint_and_keeps_document_order() {
    let mut t = Test::new();
    t.resource("https://example.test/dir/a.css", "text/css", "#p{background:red;color:blue}");
    t.page.load_document(&mut t.host, &head("https://example.test/dir/page.html", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><link rel=stylesheet href=a.css><style>#p{color:green}</style><p id=p>texto");
    // Sin la hoja no se pinta nada del documento.
    let blank = t.paint();
    assert!(blank.items.is_empty());
    let r = &t.host.requests[0].1;
    assert_eq!(
        (r.url.as_str(), r.destination, r.mode, r.credentials),
        ("https://example.test/dir/a.css", Destination::Style, RequestMode::NoCors, Credentials::Include)
    );
    // Con el documento aun sin terminar, la hoja llega y ya se puede pintar.
    t.serve();
    let list = t.paint();
    assert!(has_fill(&list, RED) && glyph_runs(&list) > 0);
    // La hoja enlazada va antes que el <style>, aunque llegara despues.
    assert_eq!(t.style("p", "color"), "rgb(0, 128, 0)");
    t.page.document_end(&mut t.host, false);
    t.settle();
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
}

/// Un documento nuevo no se pinta hasta salir del `<head>` con sus hojas cargadas: antes, un
/// fotograma vacio (el documento sin datos aun) contaba como primer pintado y lo que llegaba
/// despues se pintaba sin estilos mientras sus hojas seguian en camino.
#[test]
fn first_paint_waits_for_head_sheets_even_if_data_comes_late() {
    let mut t = Test::composited();
    t.resource("https://example.test/dir/a.css", "text/css", "#p{background:red}");
    t.page.load_document(&mut t.host, &head("https://example.test/dir/page.html", "text/html; charset=utf-8"), None);
    // Aun sin datos (red lenta o renderer ocupado): nada que pintar, se sigue viendo lo anterior.
    assert!(t.page.commit(&mut t.host).is_none());
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><html><head><title>t</title>");
    assert!(t.page.commit(&mut t.host).is_none());
    t.page.document_data(&mut t.host, b"<link rel=stylesheet href=a.css></head><body><p id=p>texto");
    assert!(t.page.commit(&mut t.host).is_none(), "sin su hoja no se pinta");
    t.serve();
    let c = t.page.commit(&mut t.host).expect("con la hoja ya se pinta");
    assert!(has_fill(&c.frame.expect("fotograma").list, RED));
    // Un documento sin cuerpo tambien se pinta al terminar.
    let mut t = Test::composited();
    t.page.load_document(&mut t.host, &head("https://example.test/v", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<title>vacio</title>");
    assert!(t.page.commit(&mut t.host).is_none());
    t.page.document_end(&mut t.host, false);
    assert!(t.page.commit(&mut t.host).is_some());
    // Con una hoja que no llega, el tope de 5 s.
    let mut t = Test::composited();
    t.page.load_document(&mut t.host, &head("https://example.test/l", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<link rel=stylesheet href=lenta.css><p>x");
    t.tick(4000);
    assert!(t.page.commit(&mut t.host).is_none());
    t.tick(1100);
    assert!(t.page.commit(&mut t.host).is_some());
}

#[test]
fn chunked_parsing_gives_the_same_layout() {
    let html = "<!DOCTYPE html><style>.b{margin:3px;padding:2px;border:1px solid}</style><body><div class=b id=a>uno <b>dos</b> tres<p id=p>parrafo largo que sigue y sigue con mas texto para ocupar varias lineas en una caja estrecha, y todavia un poco mas de texto.</p></div><ul><li id=l>elemento</ul><table><tr><td id=c>celda<td>otra</table><div id=z>final</div>";
    let mut whole = Test::new();
    whole.load(html);
    for size in [1, 7, 64] {
        let mut t = Test::new();
        t.page.load_document(&mut t.host, &head("https://example.test/", "text/html; charset=utf-8"), None);
        for c in html.as_bytes().chunks(size) {
            t.page.document_data(&mut t.host, c);
            // Pintar entre trozos obliga a colocar el documento a medias.
            t.paint();
        }
        t.page.document_end(&mut t.host, false);
        t.settle();
        for id in ["a", "p", "l", "c", "z"] {
            assert_eq!(t.rect(id), whole.rect(id), "#{id} con trozos de {size}");
        }
        assert_eq!(glyph_runs(&t.paint()), glyph_runs(&whole.paint()), "trozos de {size}");
    }
}

#[test]
fn imports_base_and_data_urls() {
    let mut t = Test::new();
    t.resource("https://cdn.test/css/a.css", "text/css", "@import 'b.css'; @import url(no.css) print; #p{color:red}");
    t.resource("https://cdn.test/css/no.css", "text/css", "#r{color:blue}");
    t.resource("https://cdn.test/css/b.css", "text/css", "#q{background:url(../img/x.png) green}");
    t.resource("https://cdn.test/img/x.png", "image/png", png(4, 4, [0, 0, 255, 255]));
    t.load(
        "<!DOCTYPE html><base href='https://cdn.test/css/'><link rel=stylesheet href=a.css>
         <link rel=stylesheet href='data:text/css,%23r{color:rgb(1,2,3)}'><link rel=stylesheet media=print href=print.css>
         <p id=p>a<p id=q>b<p id=r>c",
    );
    assert_eq!(t.style("p", "color"), "rgb(255, 0, 0)");
    assert_eq!(t.style("r", "color"), "rgb(1, 2, 3)");
    // Lo de impresion se pide igual, como en Chrome, aunque no se aplique; las URL de una hoja son
    // relativas a ella, y las `data:` no salen de la maquina.
    let urls = ["a.css", "print.css", "b.css", "no.css"].map(|n| format!("https://cdn.test/css/{n}"));
    assert_eq!(t.urls()[..4], urls);
    assert_eq!(t.urls()[4..], ["https://cdn.test/img/x.png"]);
    let list = t.paint();
    assert!(has_fill(&list, GREEN) && images(&list) > 0);
}

#[test]
fn stylesheet_type_and_integrity_are_checked() {
    let mut t = Test::new();
    t.resource("https://example.test/dir/a.css", "text/html", "#p{color:red}");
    t.resource("https://example.test/dir/b.css", "text/css", "#p{background:red}");
    t.resource("https://example.test/dir/c.css", "text/css", "#p{border:1px solid red}");
    // El resumen de mentira son cuatro bytes con la longitud: "GBgYGA==" vale para 24 bytes.
    t.load("<!DOCTYPE html><link rel=stylesheet href=a.css><link rel=stylesheet href=b.css integrity='sha256-AAAA'><link rel=stylesheet href=c.css integrity='sha256-GBgYGA=='><p id=p>x");
    assert_eq!(t.style("p", "color"), "rgb(0, 0, 0)");
    assert_eq!(t.style("p", "background-color"), "rgba(0, 0, 0, 0)");
    assert_eq!(t.style("p", "border-top-width"), "1px");
    assert_eq!(t.host.warnings.len(), 1);
}

#[test]
fn charset_from_header_and_late_meta() {
    let mut t = Test::new();
    t.load_as("https://example.test/", "text/html; charset=windows-1252", b"<title>a\xf1o</title>");
    assert_eq!(t.host.titles, ["a\u{f1}o"]);
    // Un <meta> mas alla de lo que se examina al principio obliga a empezar de nuevo.
    let mut body = b"<!DOCTYPE html><!--".to_vec();
    body.extend(std::iter::repeat_n(b'x', 3000));
    body.extend_from_slice(b"--><p>\xe1</p><meta charset=iso-8859-5><title>\xd0\xd1</title>");
    let mut t = Test::new();
    t.load_as("https://example.test/", "text/html", &body);
    assert_eq!(t.host.titles.last().map(String::as_str), Some("\u{430}\u{431}"));
}

#[test]
fn meta_refresh_and_noscript() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><meta http-equiv=refresh content='2; url=/otra'><noscript><p id=n>sin scripts</p></noscript><script>document.write('<p id=s>')</script>");
    // Sin scripts, <noscript> se muestra y el script no se ejecuta.
    assert!(t.rect("n")[3] > 0.0);
    assert!(t.page.document().unwrap().element_by_id("s").is_none());
    t.tick(1000);
    assert!(t.host.navigations.is_empty());
    t.tick(1500);
    let n = &t.host.navigations[0];
    assert_eq!((n.url.as_str(), n.user_gesture, n.replace), ("https://example.test/otra", false, true));
}

#[test]
fn favicon_is_decoded_and_small() {
    let mut t = Test::new();
    t.resource("https://example.test/i.png", "image/png", png(100, 50, [9, 9, 9, 255]));
    t.load("<link rel='shortcut icon' href=/i.png><link rel=icon href=/otro.png>");
    assert_eq!(t.host.favicons, [(32, 16)]);
    // Solo se pide el primer icono, y nunca /favicon.ico por iniciativa propia.
    assert_eq!(t.urls(), ["https://example.test/i.png"]);
}

#[test]
fn plain_text_and_image_documents() {
    let mut t = Test::new();
    t.load_as("https://example.test/a.txt", "text/plain; charset=iso-8859-1", b"<b>no es html</b>\nl\xednea & fin");
    let doc = t.page.document().unwrap();
    assert!(doc.text_content(doc.root()).contains("<b>no es html</b>\nl\u{ed}nea & fin"));
    assert!(glyph_runs(&t.paint()) >= 2);

    let mut t = Test::new();
    t.load_as("https://example.test/foto.png", "image/png", &png(40, 20, [255, 0, 0, 255]));
    assert!(t.host.requests.is_empty());
    assert_eq!(t.host.titles.last().map(String::as_str), Some("foto.png (40\u{d7}20)"));
    assert_eq!(images(&t.paint()), 1);
}

#[test]
fn failed_document_reports_failure_but_shows_content() {
    let mut t = Test::new();
    t.page.load_document(&mut t.host, &head("https://example.test/", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<p id=p>parcial");
    t.page.document_end(&mut t.host, true);
    t.settle();
    assert_eq!(t.host.states.last(), Some(&LoadState::Failed));
    assert!(t.rect("p")[3] > 0.0);
}

#[test]
fn new_document_cancels_pending_requests() {
    let mut t = Test::new();
    t.page.load_document(&mut t.host, &head("https://example.test/", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<link rel=stylesheet href=lenta.css><img src=a.png>");
    assert_eq!(t.host.requests.len(), 2);
    t.page.load_document(&mut t.host, &head("https://example.test/b", "text/html; charset=utf-8"), None);
    assert_eq!(t.host.cancelled.len(), 2);
    // Las respuestas tardias del documento anterior no hacen nada.
    t.page.fetch_end(&mut t.host, 1, true);
    t.page.document_end(&mut t.host, false);
    t.settle();
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
}

#[test]
fn messages_to_the_host_are_few() {
    let mut t = Test::new();
    let mut html = String::from("<!DOCTYPE html><title>t</title>");
    for i in 0..2000 {
        html.push_str(&format!("<p>parrafo {i}</p>"));
    }
    t.page.load_document(&mut t.host, &head("https://example.test/", "text/html; charset=utf-8"), None);
    for c in html.as_bytes().chunks(512) {
        t.page.document_data(&mut t.host, c);
    }
    t.page.document_end(&mut t.host, false);
    t.settle();
    assert!(t.host.states.len() <= 12, "{} cambios de estado", t.host.states.len());
    assert_eq!(t.host.titles.len(), 1);
}

#[test]
fn a_big_document_arriving_in_pieces_is_not_laid_out_for_each_one() {
    let mut t = Test::new();
    let h = head("https://example.test/grande", "text/html; charset=utf-8");
    t.page.load_document(&mut t.host, &h, None);
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><body style='margin:0'>");
    let (pieces, mut passes) = (300, 0);
    for i in 0..pieces {
        let before = t.host.damage.len();
        let piece: String = (0..20).map(|k| format!("<p style='margin:0;height:10px'><b>fila</b> {i} <i>{k}</i></p>")).collect();
        t.page.document_data(&mut t.host, piece.as_bytes());
        passes += usize::from(t.host.damage.len() > before);
    }
    assert!(passes < pieces / 2, "{passes} pasadas para {pieces} trozos");
    // Al acabar esta todo, sin esperar a nada.
    t.page.document_data(&mut t.host, b"<p id=fin style='margin:0'>fin</p>");
    t.page.document_end(&mut t.host, false);
    assert_eq!(t.rect("fin")[1], 60000.0);
}

/// `document.currentScript` como Chrome: el elemento en todo script clasico y en sus
/// microtareas; `null` en modulos, arboles de sombra y tareas posteriores.
#[test]
fn current_script_names_the_running_classic_script() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/e.js", "text/javascript", "log('externo'); Promise.resolve().then(() => log('externo micro'))");
    t.resource("https://example.test/dir/d.js", "text/javascript", "log('dinamico'); queueMicrotask(() => log('dinamico micro'))");
    t.load(
        "<!DOCTYPE html><script>function log(t) { console.log(t + '=' + (document.currentScript && document.currentScript.id)) }</script>\
         <script id=a>log('en linea'); Promise.resolve().then(() => log('micro')); setTimeout(() => log('tarea'), 0);\
           new MutationObserver(() => log('observador')).observe(document.documentElement, {attributes: true}); document.documentElement.dataset.x = 1;\
           (async () => { await 0; log('tras await') })();</script>\
         <script id=e src=e.js></script>\
         <script id=o>const s = document.createElement('script'); s.id = 'n'; s.textContent = \"log('anidado'); Promise.resolve().then(() => log('micro del anidado'))\"; document.documentElement.append(s); log('tras anidar');\
           const h = document.createElement('div'); document.documentElement.append(h); const i = document.createElement('script'); i.textContent = \"log('en sombra')\"; h.attachShadow({mode: 'open'}).append(i);\
           const d = document.createElement('script'); d.id = 'd'; d.src = 'd.js'; document.head.append(d);</script>\
         <script type=module id=m>log('modulo')</script>",
    );
    let mut logs = t.logs();
    logs.sort_unstable();
    let mut expected = [
        "en linea=a",
        "micro=a",
        "observador=a",
        "tras await=a",
        "tarea=null",
        "externo=e",
        "externo micro=e",
        "anidado=n",
        "tras anidar=o",
        "micro del anidado=o",
        "en sombra=null",
        "dinamico=d",
        "dinamico micro=d",
        "modulo=null",
    ];
    expected.sort_unstable();
    assert_eq!(logs, expected);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}
