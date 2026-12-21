//! Recursos: imagenes, `srcset`, carga diferida, fuentes web y entradas hostiles.

mod common;
use common::*;
use rsm_engine::host::*;

#[test]
fn images_size_the_layout_and_are_requested_once() {
    let mut t = Test::new();
    t.resource("https://example.test/dir/a.png", "image/png", png(40, 30, [9, 9, 9, 255]));
    t.load("<!DOCTYPE html><img id=a src=a.png><img id=b src=a.png width=20><img id=c src=a.png#frag style='height:60px'>");
    assert_eq!(&t.rect("a")[2..], [40.0, 30.0]);
    assert_eq!(&t.rect("b")[2..], [20.0, 15.0]);
    assert_eq!(&t.rect("c")[2..], [80.0, 60.0]);
    assert_eq!(t.urls(), ["https://example.test/dir/a.png"]);
    let r = &t.host.requests[0].1;
    assert_eq!((r.destination, r.mode, r.credentials), (Destination::Image, RequestMode::NoCors, Credentials::Include));
    assert_eq!(images(&t.paint()), 3);
}

#[test]
fn srcset_picks_by_density_and_lazy_images_wait() {
    let mut t = Test::sized(800, 600, 2.0);
    t.resource("https://example.test/dir/x2.png", "image/png", png(80, 60, [9, 9, 9, 255]));
    t.resource("https://example.test/dir/lejos.png", "image/png", png(10, 10, [9, 9, 9, 255]));
    t.load("<!DOCTYPE html><img id=a src=x1.png srcset='x2.png 2x, x3.png 3x'><div style='height:5000px'></div><img id=l loading=lazy src=lejos.png><img src='ftp://no/se/pide.png'><img src=''>");
    // La de doble densidad ocupa la mitad en px CSS.
    assert_eq!(&t.rect("a")[2..], [40.0, 30.0]);
    assert_eq!(t.urls(), ["https://example.test/dir/x2.png"]);
    t.key(Key::End).tick(400).settle();
    assert_eq!(t.urls(), ["https://example.test/dir/x2.png", "https://example.test/dir/lejos.png"]);
    assert_eq!(&t.rect("l")[2..], [10.0, 10.0]);
}

#[test]
fn css_images_are_requested_only_when_used() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>.no{background:url(nunca.png)} #a{background:url(usada.png)} #h{display:none;background:url(oculta.png)}</style><p id=a>x</p><p id=h>y</p>");
    assert_eq!(t.urls(), ["https://example.test/dir/usada.png"]);
}

#[test]
fn web_fonts_load_when_text_needs_them() {
    let mut t = Test::new();
    // No hay fuente que servir: la peticion falla y el texto se pinta con la alternativa.
    t.load(
        "<!DOCTYPE html><style>@font-face{font-family:Rara;src:url(rara.woff2) format('woff2'),url(rara.ttf)} @font-face{font-family:SinUso;src:url(sinuso.woff2)}
         @font-face{font-family:Lista;src:url(lista.xyz) format('desconocido')} p{font-family:Rara,Lista,Arial}</style><p id=p>texto</p>",
    );
    assert_eq!(t.urls(), ["https://example.test/dir/rara.woff2", "https://example.test/dir/rara.ttf"]);
    let r = &t.host.requests[0].1;
    assert_eq!((r.destination, r.mode, r.credentials), (Destination::Font, RequestMode::Cors, Credentials::SameOrigin));
    assert!(glyph_runs(&t.paint()) > 0);
}

#[test]
fn font_display_block_hides_text_briefly() {
    let mut t = Test::new();
    t.page.load_document(&mut t.host, &head("https://example.test/", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><style>@font-face{font-family:F;src:url(f.woff2)} @font-face{font-family:S;src:url(s.woff2);font-display:swap} #a{font-family:F,Arial} #b{font-family:S,Arial}</style><p id=a>oculto</p><p id=b>visible</p>");
    t.page.document_end(&mut t.host, false);
    t.tick(0);
    // Mientras llega, solo se pinta el texto de la fuente con `swap`.
    assert_eq!(glyph_runs(&t.paint()), 1);
    assert_eq!(t.host.requests.len(), 2);
    // Vencido el plazo se muestra todo con la fuente alternativa.
    t.tick(3100);
    assert_eq!(glyph_runs(&t.paint()), 2);
}

#[test]
fn animated_images_only_run_while_visible() {
    // GIF de dos fotogramas de 1x1.
    let gif: Vec<u8> = [
        &b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\xff"[..],
        b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00",
        b"\x21\xf9\x04\x00\x02\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00",
        b"\x21\xf9\x04\x00\x02\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x4c\x01\x00\x3b",
    ]
    .concat();
    let mut t = Test::new();
    t.resource("https://example.test/dir/a.gif", "image/gif", gif);
    t.load("<!DOCTYPE html><img id=g src=a.gif width=20 height=20><div style='height:3000px'></div>");
    assert_eq!(&t.rect("g")[2..], [20.0, 20.0]);
    // Cada fotograma de la animacion se decodifica en otro hilo: se espera a que termine
    // (`settle`), no a que pase un tiempo (NORMAS, regla 9).
    let mut seen = 0;
    for _ in 0..40 {
        t.tick(120);
        t.settle();
        seen += images(&t.paint());
    }
    assert!(seen > 0, "la animacion llega a pintarse");
}

#[test]
fn hostile_documents_do_not_panic() {
    let cases: Vec<Vec<u8>> = vec![
        b"<svg><path d='M0 0 A 1e30 1e30 0 1 1 5 5 L'/><use href='#x' id=x /><circle r=-1 /><rect width=1e40 height=NaN /></svg>".to_vec(),
        b"<svg viewBox='0 0 0 0' width=10 height=10><g id=a><use href=#a /></g><linearGradient id=g href=#g /><rect fill='url(#g)' width=5 height=5 /></svg>".to_vec(),
        "<div style='width:1e30px;height:1e30px;border-radius:1e30px;box-shadow:0 0 1e9px 1e9px red;transform:scale(1e20) rotate(1e9deg);filter:blur(1e9px)'>x</div>".into(),
        "<div style='background:linear-gradient(red,red -1e30px,blue 1e30px),radial-gradient(circle 0px at 50% 50%,red,blue),conic-gradient(from 1e30deg,red,blue);background-size:0 0,1e-9px 1e-9px,1e30px'>x</div>".into(),
        "<img srcset=',,,, 1e99x, a 0w' sizes='calc(' src='data:image/png;base64,AAAA'><img src='data:image/gif;base64,R0lGODlh//////8AAAA='>".into(),
        "<input size=4000000000 maxlength=-1 value='x'><select size=99999999 multiple><option>a</select><textarea rows=4000000000 cols=4000000000></textarea><meter min=5 max=1 value=NaN></meter>".into(),
        "<table><td colspan=100000 rowspan=100000 style='border:1e9px solid'>x</table><meta http-equiv=refresh content='99999999999999999999;url=//[::'>".into(),
        "<base href='::::'><link rel=stylesheet href='http://[bad'><link rel=stylesheet href='data:text/css,@import url(data:text/css,@import%20url(x))'><style>@import url('');@import 'data:,'</style>".into(),
        "<form action='javascript:alert(1)'><input name=a><input id=s type=submit></form><a href='\u{0}'>x</a><details open><summary>s</summary></details>".into(),
        vec![0xff; 5000],
        "<p>".repeat(20_000).into_bytes(),
        format!("<div style='display:inline'>{}</div>", "<span>".repeat(5000)).into_bytes(),
    ];
    for (i, body) in cases.iter().enumerate() {
        let mut t = Test::sized(200, 150, 1.5);
        t.load_as("https://example.test/", "text/html; charset=utf-8", body);
        let list = t.paint();
        raster(&list, 200, 150);
        // Un poco de todo sobre cada documento.
        t.move_to(20, 20).click(20, 20).click_with(30, 30, MouseButton::Right, Modifiers::default());
        t.key(Key::Tab).key(Key::Enter).key(Key::Space).text("abc").key(Key::End);
        t.input(InputEvent::Wheel { x: 5, y: 5, dx: f32::MAX, dy: -3.0, precise: false, mods: Modifiers::default() });
        t.page.find(&mut t.host, 1, "x", true, false, false);
        t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
        t.page.edit(&mut t.host, EditCommand::Copy, 2, None);
        t.page.set_zoom(&mut t.host, 5.0);
        t.page.resize(&mut t.host, 1, 1, 8.0);
        t.tick(5000);
        raster(&t.paint(), 1, 1);
        t.page.resize(&mut t.host, 0, 0, 1.0);
        t.paint();
        assert!(t.page.memory_bytes() < 256 << 20, "caso {i}");
    }
}

#[test]
fn truncated_and_oversized_resources() {
    let mut t = Test::new();
    let mut png = png(64, 64, [1, 2, 3, 255]);
    png.truncate(png.len() / 2);
    t.resource("https://example.test/dir/corta.png", "image/png", png);
    t.resource("https://example.test/dir/basura.png", "image/png", vec![7u8; 3000]);
    t.resource("https://example.test/dir/s.css", "text/css", vec![b'{'; 200_000]);
    t.resource("https://example.test/dir/f.woff2", "font/woff2", vec![0u8; 5000]);
    t.load("<!DOCTYPE html><link rel=stylesheet href=s.css><style>@font-face{font-family:F;src:url(f.woff2)} p{font-family:F}</style><img id=a src=corta.png><img id=b src=basura.png alt=rota><p>texto</p>");
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
    assert_eq!(&t.rect("a")[2..], [64.0, 64.0]);
    t.tick(4000);
    assert!(glyph_runs(&t.paint()) >= 2);
}

/// Una fuente web que resulta ilegible cuando el texto ya se pinto oculto: al descartarla, el
/// texto tiene que aparecer con la de reserva sin esperar a que otra cosa provoque un repintado.
#[test]
fn late_font_failure_reveals_text() {
    let mut t = Test::new();
    t.resource("https://example.test/dir/f.woff2", "font/woff2", vec![0u8; 5000]);
    t.page.load_document(&mut t.host, &head("https://example.test/dir/page.html", "text/html; charset=utf-8"), None);
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><style>@font-face{font-family:F;src:url(f.woff2)} p{font-family:F}</style><p>texto</p>");
    t.page.document_end(&mut t.host, false);
    t.tick(0);
    // La fuente esta pedida y en plazo: el texto aun no se dibuja.
    assert_eq!(glyph_runs(&t.paint()), 0);
    assert_eq!(t.serve(), 1);
    for _ in 0..2000 {
        t.tick(0);
        if t.page.idle() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(t.page.idle());
    assert_eq!(glyph_runs(&t.paint()), 1);
}

/// (familia, clave) de las fuentes con que se pintan los textos de una lista.
fn painted_fonts(list: &rsm_gfx::DisplayList) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = list
        .items
        .iter()
        .filter_map(|i| match i {
            rsm_gfx::Item::Glyphs { font, .. } => list.fonts.get(font.0 as usize).map(|f| (f.names().family, f.key())),
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Una fuente web que llega despues de otra que va antes en la hoja cambia el id de las caras de
/// la pagina. La clave de una fuente salia de ese id, asi que la cara nueva heredaba la clave de
/// la anterior, y con ella su plan de shaping (cacheado por clave, con los indices de lookups de
/// otra fuente) y sus glifos: en BBC News la «o» y la «a» de una cara de Reith Sans pasaban por
/// las sustituciones ordinales de otra («H°me», «Tr°vel»). Cada cara de la pagina tiene su clave.
/// Usa dos fuentes del sistema servidas como fuentes web.
#[test]
fn web_font_faces_keep_their_own_key_when_the_page_fonts_change() {
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    let (Ok(arial), Ok(times)) = (std::fs::read(dir.join("arial.ttf")), std::fs::read(dir.join("times.ttf"))) else { return };
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/b.ttf", "font/ttf", times).resource("https://example.test/dir/a.ttf", "font/ttf", arial);
    // La cara de B va primero en la hoja, pero solo se pide cuando aparece su texto.
    t.load(
        "<!DOCTYPE html><style>@font-face{font-family:B;src:url(b.ttf)} @font-face{font-family:A;src:url(a.ttf)}\
         #a{font-family:A;font-size:20px} .b{font-family:B;font-size:20px}</style><p id=a>Home Sport</p>",
    );
    assert_eq!(t.urls(), ["https://example.test/dir/a.ttf"]);
    let before = painted_fonts(&t.paint());
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].0, "Arial");
    t.js("const p = document.createElement('p'); p.className = 'b'; p.textContent = 'Home Sport'; document.body.append(p); p.offsetWidth");
    t.settle();
    assert_eq!(t.urls(), ["https://example.test/dir/a.ttf", "https://example.test/dir/b.ttf"]);
    let after = painted_fonts(&t.paint());
    let families: Vec<&str> = after.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(families, ["Arial", "Times New Roman"]);
    // La de A conserva su clave y la de B no toma la que A tenia.
    assert_eq!(after[0].1, before[0].1);
    assert_ne!(after[1].1, before[0].1);
}

/// `new FontFace(...)`: `load()` la descarga sin usarla, `document.fonts.add` la pone en uso y
/// `delete` la quita (Duolingo crea asi su fuente y, sin `FontFace`, la pagina se quedaba en
/// blanco). Usa una fuente del sistema servida como fuente web.
#[test]
fn script_font_faces_load_and_apply_when_added() {
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    let Ok(arial) = std::fs::read(dir.join("arial.ttf")) else { return };
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.ttf", "font/ttf", arial);
    t.load("<!DOCTYPE html><p style='font-family:Web,\"Times New Roman\";font-size:20px'>Home</p>");
    let fonts = |t: &mut Test| painted_fonts(&t.paint()).into_iter().map(|f| f.0).collect::<Vec<_>>();
    assert_eq!(fonts(&mut t), ["Times New Roman"]);
    assert_eq!(
        t.js("window.f = new FontFace('Web', 'url(a.ttf)', { weight: '400', display: 'swap' }); [typeof FontFace, FontFace.length, f.family, f.weight, f.display, f.style, f.status, document.fonts.size, String(f)].join()"),
        "function,2,Web,400,swap,normal,unloaded,0,[object FontFace]"
    );
    assert!(t.urls().is_empty());
    // Descargada pero fuera de `document.fonts`: no se usa.
    t.js("f.load().then(x => window.r = [x === f, f.status].join())");
    for _ in 0..5 {
        t.settle().tick(100);
    }
    assert_eq!(t.urls(), ["https://example.test/dir/a.ttf"]);
    assert_eq!(t.js("window.r"), "true,loaded");
    assert_eq!(fonts(&mut t), ["Times New Roman"]);
    assert_eq!(
        t.js("[document.fonts.add(f) === document.fonts, document.fonts.size, document.fonts.has(f), [...document.fonts][0] === f].join()"),
        "true,1,true,true"
    );
    t.settle();
    assert_eq!(fonts(&mut t), ["Arial"]);
    assert_eq!(t.js("[document.fonts.delete(f), document.fonts.delete(f), document.fonts.size].join()"), "true,false,0");
    t.settle();
    assert_eq!(fonts(&mut t), ["Times New Roman"]);
    // Un origen que no es una lista de `url()`/`local()` deja la cara en `error`.
    t.js("window.g = new FontFace('Mala', 'nada('); g.loaded.catch(e => window.e = e.name)");
    t.settle().tick(10);
    assert_eq!(t.js("[g.status, window.e].join()"), "error,SyntaxError");
    assert_eq!(t.urls().len(), 1);
}

/// Cambiar las hojas con fuentes a medio descargar no repite las descargas ni deja la carga colgada.
#[test]
fn web_fonts_survive_style_sheet_changes() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/f.woff2", "font/woff2", b"no es una fuente").resource("https://example.test/dir/g.woff2", "font/woff2", b"tampoco");
    t.page.load_document(&mut t.host, &head("https://example.test/dir/page.html", "text/html"), t.script.clone());
    t.page.document_data(
        &mut t.host,
        b"<!DOCTYPE html><head><style id=v>@font-face{font-family:F;src:url(f.woff2)} p{font-family:F}</style></head><p>texto</p><b>otro</b>",
    );
    t.page.document_end(&mut t.host, false);
    t.tick(0).paint();
    assert_eq!(t.urls(), ["https://example.test/dir/f.woff2"]);
    // La hoja nueva declara otra familia por delante de la que se esta descargando.
    t.js("const s = document.createElement('style'); s.textContent = '@font-face{font-family:G;src:url(g.woff2)} b{font-family:G}'; document.head.append(s); const c = s.sheet; document.getElementById('v').sheet.insertRule('@font-face{font-family:H;src:url(h.woff2)}', 0); c.cssRules.length");
    t.settle();
    let mut urls = t.urls();
    urls.sort();
    assert_eq!(urls, ["https://example.test/dir/f.woff2", "https://example.test/dir/g.woff2"]);
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
}

#[test]
fn use_takes_symbols_from_same_origin_svg_files() {
    let mut t = Test::sized(100, 60, 1.0);
    let sprite = "<svg xmlns='http://www.w3.org/2000/svg'><style>.b{fill:rgb(0,0,255)}</style>\
                  <symbol id=v viewBox='0 0 10 10'><rect width=10 height=10 fill='rgb(0,128,0)'/></symbol>\
                  <symbol id=a viewBox='0 0 10 10'><rect class=b width=10 height=10 /></symbol></svg>";
    t.resource("https://example.test/dir/iconos.svg", "image/svg+xml", sprite);
    t.resource("https://otro.test/iconos.svg", "image/svg+xml", sprite);
    t.load(
        "<!DOCTYPE html><style>body{margin:0}svg{display:block}</style>\
         <svg width=20 height=20><use href='iconos.svg#v'/></svg>\
         <svg width=20 height=20><use xlink:href='/dir/iconos.svg#a' width=20 height=20 /></svg>\
         <svg width=20 height=20><use href='https://otro.test/iconos.svg#v'/></svg>",
    );
    // Un solo archivo por URL, y nada de otro origen.
    assert_eq!(t.urls(), ["https://example.test/dir/iconos.svg"]);
    let r = &t.host.requests[0].1;
    assert_eq!(r.mode, RequestMode::SameOrigin);
    let px = raster(&t.paint(), 100, 60);
    assert_eq!(pixel(&px, 100, 10, 10), (0, 128, 0));
    // Las reglas del `<style>` del archivo valen para sus simbolos.
    assert_eq!(pixel(&px, 100, 10, 30), (0, 0, 255));
    assert_eq!(pixel(&px, 100, 10, 50), (255, 255, 255));
}

#[test]
fn use_applies_page_rules_to_hidden_symbols() {
    let mut t = Test::sized(100, 60, 1.0);
    t.load("<!DOCTYPE html><style>body{margin:0}svg{display:block}.b{fill:rgb(0,0,255)}</style><svg style='display:none'><symbol id=a viewBox='0 0 10 10'><rect class=b width=10 height=10 /></symbol></svg><svg width=20 height=20><use href='#a'/></svg>");
    let px = raster(&t.paint(), 100, 60);
    assert_eq!(pixel(&px, 100, 10, 10), (0, 0, 255));
}

/// Solo el texto que se pinta pide fuentes, como en Chrome: el de `<script>` (YouTube lleva ahi
/// megas de JSON) y el que esta en `display: none` no descargan su subconjunto. Antes se recorria
/// todo ese texto en cada consulta de layout de un script.
#[test]
fn unrendered_text_does_not_request_web_fonts() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><style>@font-face{font-family:F;src:url(cir.woff2);unicode-range:U+0400-04FF} @font-face{font-family:F;src:url(lat.woff2);unicode-range:U+0000-00FF}
         body{font-family:F,Arial} .h{display:none}</style><p>hola</p><div class=h><span>привет</span></div><script type=text/plain>привет</script>",
    );
    assert_eq!(t.urls(), ["https://example.test/dir/lat.woff2"]);
}

/// Las consultas de layout de un script no buscan fuentes, pero el texto que anadieron las pide
/// en la siguiente vuelta de la pagina aunque nada mas cambie.
#[test]
fn text_added_by_script_requests_fonts_after_a_layout_query() {
    let mut t = Test::scripted();
    t.page.load_document(&mut t.host, &head("https://example.test/dir/page.html", "text/html"), t.script.clone());
    t.page.document_data(
        &mut t.host,
        b"<!DOCTYPE html><style>@font-face{font-family:F;src:url(cir.woff2);unicode-range:U+0400-04FF} body{font-family:F,Arial}</style><p id=p>hola</p>",
    );
    t.page.document_end(&mut t.host, false);
    t.tick(0).paint();
    assert!(t.urls().is_empty());
    t.js("const p = document.getElementById('p'); p.textContent = 'привет'; p.offsetWidth");
    t.tick(0).paint();
    assert_eq!(t.urls(), ["https://example.test/dir/cir.woff2"]);
}
