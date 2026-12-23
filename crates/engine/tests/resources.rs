//! Recursos: imagenes, `srcset`, carga diferida, fuentes web y entradas hostiles.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;

#[test]
fn preconnect_and_dns_prefetch_are_told_once_per_origin() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><link rel=preconnect href=https://cdn.test/a/b><link rel=preconnect href=https://cdn.test>
        <link rel='DNS-Prefetch' href=//dns.test/x><link rel=preconnect href='data:,x'><link rel=next href=https://otra.test>
        <link rel=preconnect href=https://cdn.test crossorigin><link rel=preconnect href=https://cred.test crossorigin=Use-Credentials>",
    );
    let got: Vec<_> = t.host.preconnects.iter().map(|(o, dns, anonymous)| (o.as_str(), *dns, *anonymous)).collect();
    let cdn = "https://cdn.test";
    assert_eq!(got, [(cdn, false, false), ("https://dns.test", true, false), (cdn, false, true), ("https://cred.test", false, false)]);
    assert!(t.urls().is_empty());
}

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
    // (`settle`), no a que pase un tiempo (RULES, regla 9).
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
fn images_inside_a_sprite_are_relative_to_the_file() {
    let mut t = Test::sized(100, 60, 1.0);
    t.resource(
        "https://example.test/dir/iconos/s.svg",
        "image/svg+xml",
        "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'>\
         <symbol id=v viewBox='0 0 10 10'><image href='verde.png' width='10' height='10'/></symbol>\
         <symbol id=r><image xlink:href='../rojo.png'/></symbol></svg>",
    );
    t.resource("https://example.test/dir/iconos/verde.png", "image/png", png(10, 10, [0, 128, 0, 255]));
    t.resource("https://example.test/dir/rojo.png", "image/png", png(8, 8, [255, 0, 0, 255]));
    t.load(
        "<!DOCTYPE html><style>body{margin:0}svg{display:block}</style>\
         <svg width=20 height=20><use href='iconos/s.svg#v'/></svg>\
         <svg width=20 height=20><use href='iconos/s.svg#r'/></svg>",
    );
    // Las imagenes se piden al pintar el simbolo.
    t.paint();
    t.settle();
    let px = raster(&t.paint(), 100, 60);
    assert_eq!(pixel(&px, 100, 10, 10), (0, 128, 0));
    // Sin `width` ni `height`, su tamano natural.
    assert_eq!(pixel(&px, 100, 4, 24), (255, 0, 0));
    assert_eq!(pixel(&px, 100, 14, 34), (255, 255, 255));
}

#[test]
fn stylesheets_size_svg_rects_and_images() {
    let mut t = Test::sized(100, 80, 1.0);
    t.resource("https://example.test/dir/v.png", "image/png", png(10, 10, [0, 128, 0, 255]));
    t.load(
        "<!DOCTYPE html><style>body{margin:0}svg{display:block}.c{width:10px;height:50%}image{width:16px;height:16px}.a{height:auto}</style>\
         <svg width=40 height=20><rect class=c fill=blue width=30 height=20 /></svg>\
         <svg width=40 height=20><image href='v.png' width=4 height=4 /></svg>\
         <svg width=40 height=20><rect class=a fill=blue width=30 height=20 /></svg>\
         <svg width=40 height=20><rect fill=blue width='1.5e1' height='+1E+1' /></svg>",
    );
    let px = raster(&t.paint(), 100, 80);
    let (blue, white) = ((0, 0, 255), (255, 255, 255));
    // La hoja gana a los atributos.
    assert_eq!(pixel(&px, 100, 5, 5), blue);
    assert_eq!(pixel(&px, 100, 15, 5), white);
    assert_eq!(pixel(&px, 100, 5, 15), white);
    assert_eq!(pixel(&px, 100, 13, 33), (0, 128, 0));
    // `height: auto` en un rectangulo es cero.
    assert_eq!(pixel(&px, 100, 5, 45), white);
    // Sin hoja mandan los atributos, tambien con exponente.
    assert_eq!(pixel(&px, 100, 14, 69), blue);
    assert_eq!(pixel(&px, 100, 16, 69), white);
    assert_eq!(pixel(&px, 100, 14, 71), white);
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

// ------------------------------------------------------------------------------------------
// CSP: img-src, style-src (hojas externas) y font-src
// ------------------------------------------------------------------------------------------

/// Peticiones a un servidor.
fn to(t: &Test, host: &str) -> Vec<String> {
    t.urls().iter().filter(|u| u.starts_with(host)).map(|u| u.to_string()).collect()
}

/// Sin JavaScript, el motor no pide imagenes (del elemento, del CSS y el icono), hojas de
/// estilo (`<link>` e `@import`) ni fuentes que la CSP niega, y avisa en la consola; lo
/// permitido sale.
#[test]
fn csp_blocks_images_sheets_and_fonts() {
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy".into(), "img-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'".into())];
    t.resource("https://example.test/dir/a.css", "text/css", "@import url(https://evil.test/i.css); #c{background:url(https://evil.test/fondo.png)}");
    t.load(
        "<!DOCTYPE html><link rel=icon href=https://evil.test/icono.png><link rel=stylesheet href=a.css><link rel=stylesheet href=https://evil.test/s.css>\
         <style>@font-face{font-family:Mala;src:url(https://evil.test/f.woff2)} @font-face{font-family:Buena;src:url(f.woff2)} #p{font-family:Mala} #q{font-family:Buena}</style>\
         <img src=https://evil.test/a.png><img src=bien.png><p id=p>x</p><p id=q>y</p><p id=c>z</p>",
    );
    t.paint();
    assert!(to(&t, "https://evil.test").is_empty(), "{:?}", t.urls());
    for u in ["https://example.test/dir/a.css", "https://example.test/dir/bien.png", "https://example.test/dir/f.woff2"] {
        assert!(t.urls().contains(&u), "{u}: {:?}", t.urls());
    }
    let errs = t.errors().join("\n");
    for (what, directive) in [
        ("icono.png", "img-src"),
        ("a.png", "img-src"),
        ("fondo.png", "img-src"),
        ("s.css", "style-src-elem"),
        ("i.css", "style-src-elem"),
        ("f.woff2", "font-src"),
    ] {
        assert!(
            errs.contains(&format!(
                "Refused to load 'https://evil.test/{what}' because it violates the following Content Security Policy directive: \"{directive}\""
            )),
            "{what}: {errs}"
        );
    }
}

/// Una de solo aviso avisa y no bloquea; un `<link>` con el nonce de `style-src` pasa (y el
/// navegador no lo juzga: no lleva listas); sin el, no sale.
#[test]
fn csp_report_only_and_style_nonces() {
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy-Report-Only".into(), "img-src 'none'".into())];
    t.load("<!DOCTYPE html><img src=https://cdn.test/a.png>");
    assert_eq!(t.urls(), ["https://cdn.test/a.png"]);
    assert!(t.errors().iter().any(|e| e.starts_with("[Report Only] Refused to load 'https://cdn.test/a.png'")), "{:?}", t.errors());
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc' https://ok.test".into())];
    t.load("<!DOCTYPE html><link rel=stylesheet nonce=abc href=https://cdn.test/s.css><link rel=stylesheet href=https://cdn.test/t.css><link rel=stylesheet href=https://ok.test/u.css>");
    assert_eq!(t.urls(), ["https://cdn.test/s.css", "https://ok.test/u.css"]);
    let lists = |u: &str| t.host.requests.iter().find(|r| r.1.url == u).and_then(|r| t.host.csp_src.get(&r.0)).cloned();
    assert_eq!(lists("https://cdn.test/s.css"), None);
    assert_eq!(lists("https://ok.test/u.css"), Some(vec![vec!["'nonce-abc'".to_string(), "https://ok.test".to_string()]]));
}

/// Lo permitido sale con sus listas (cabeceras y `<meta>`): una redireccion a donde la CSP no
/// deja se corta y se avisa como si se hubiera pedido alli.
#[test]
fn csp_lists_travel_with_images_for_redirects() {
    let mut t = Test::new();
    t.host.redirects.insert("https://ok.test/a.png".into(), "https://evil.test/a.png".into());
    t.resource("https://evil.test/a.png", "image/png", png(10, 10, [9, 9, 9, 255]));
    t.load("<!DOCTYPE html><head><meta http-equiv=Content-Security-Policy content=\"img-src https://ok.test\"></head><img id=i src=https://ok.test/a.png>");
    let id = t.host.requests.iter().find(|r| r.1.url == "https://ok.test/a.png").expect("pedida").0;
    assert_eq!(t.host.csp_src.get(&id), Some(&vec![vec!["https://ok.test".to_string()]]));
    assert_ne!(&t.rect("i")[2..], [10.0, 10.0], "la imagen no llega");
    assert!(t.errors().iter().any(|e| e.contains("Refused to load 'https://evil.test/'") && e.contains("img-src")), "{:?}", t.errors());
}

/// `data:` es un esquema mas: solo pasa si la lista lo nombra. Con scripts, `new Image()` y el
/// aviso `securitypolicyviolation`.
#[test]
fn csp_data_urls_and_scripted_images() {
    const PIXEL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy".into(), "img-src 'self'".into())];
    t.load(&format!("<!DOCTYPE html><img id=i src='{PIXEL}'>"));
    assert_ne!(&t.rect("i")[2..], [1.0, 1.0]);
    assert!(t.errors().iter().any(|e| e.contains("Refused to load 'data:image/png")), "{:?}", t.errors());
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy".into(), "img-src 'self' data:".into())];
    t.load(&format!("<!DOCTYPE html><img id=i src='{PIXEL}'>"));
    assert_eq!(&t.rect("i")[2..], [1.0, 1.0]);
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "img-src 'self'".into())];
    t.load(
        "<!DOCTYPE html><script>addEventListener('securitypolicyviolation', e => console.log(e.violatedDirective + ' ' + e.blockedURI));\
         const i = new Image(); i.onerror = () => console.log('error'); i.src = 'https://evil.test/x.png?secreto=1';</script>",
    );
    t.tick(10);
    assert!(to(&t, "https://evil.test").is_empty(), "{:?}", t.urls());
    let mut logs = t.logs();
    logs.sort_unstable();
    assert_eq!(logs, ["error", "img-src https://evil.test/x.png?secreto=1"]);
}

/// Mientras el parser espera a un script, el escaner no adelanta imagenes ni hojas que la CSP
/// negaria (tampoco por un `<meta>` que aun no aplico el parser); lo que adelanta lleva las
/// listas de su elemento y este lo adopta sin pedirlo de nuevo.
#[test]
fn csp_applies_to_preloaded_images_and_sheets() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "img-src 'self'; script-src 'self'".into())];
    t.resource("https://example.test/dir/a.js", "text/javascript", "console.log('a')");
    t.load(
        "<!DOCTYPE html><head><script src=a.js></script><meta http-equiv=Content-Security-Policy content=\"style-src 'self'\">\
         <link rel=stylesheet href=https://evil.test/s.css?secreto=1></head><img src=https://evil.test/x.png?secreto=1><img src=bien.png>",
    );
    assert!(to(&t, "https://evil.test").is_empty(), "{:?}", t.urls());
    assert_eq!(t.urls().iter().filter(|u| u.ends_with("bien.png")).count(), 1, "{:?}", t.urls());
}

/// Lo adelantado mientras el parser espera a un script respeta `base-uri`, venga la CSP en la
/// cabecera o en un `<meta>` anterior: un `<base>` inyectado no manda las precargas a otro origen.
#[test]
fn preloads_obey_base_uri() {
    for header in [true, false] {
        let mut t = Test::scripted();
        let meta = if header {
            t.headers = vec![("Content-Security-Policy".into(), "base-uri 'self'".into())];
            ""
        } else {
            "<meta http-equiv=Content-Security-Policy content=\"base-uri 'self'\">"
        };
        t.resource("https://example.test/dir/a.js", "text/javascript", "console.log('a')");
        t.load(&format!("<!DOCTYPE html><head>{meta}<script src=a.js></script><base href=https://evil.test/></head><img src=x.png>"));
        assert!(to(&t, "https://evil.test").is_empty(), "cabecera {header}: {:?}", t.urls());
        assert_eq!(t.urls().iter().filter(|u| **u == "https://example.test/dir/x.png").count(), 1, "cabecera {header}: {:?}", t.urls());
    }
}

/// Lo adelantado sale con la politica de referrer que tendra su elemento: la de una `<meta>` que el
/// parser aun no alcanzo, y lo que la fija en el propio elemento se deja al parser.
#[test]
fn preloads_keep_the_referrer_policy() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.js", "text/javascript", "console.log('a')");
    t.load(
        "<!DOCTYPE html><head><script src=a.js></script><meta name=referrer content=no-referrer>\
         <link rel=stylesheet href=s.css></head><img src=x.png><img src=y.png referrerpolicy=origin>",
    );
    let policy = |t: &Test, end: &str| t.host.requests.iter().filter(|r| r.1.url.ends_with(end)).map(|r| r.1.referrer_policy).collect::<Vec<_>>();
    assert_eq!(policy(&t, "/s.css"), [Some(ReferrerPolicy::NoReferrer)]);
    assert_eq!(policy(&t, "/x.png"), [Some(ReferrerPolicy::NoReferrer)]);
    assert_eq!(policy(&t, "/y.png"), [Some(ReferrerPolicy::Origin)]);
}

/// `<link rel=preload>` se juzga con la directiva del destino de su `as`: lo negado no sale y la
/// pagina recibe `error`; lo admitido sale con sus listas.
#[test]
fn csp_judges_link_preload_by_its_destination() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "default-src 'self'; script-src 'self' 'unsafe-inline'; img-src https://ok.test".into())];
    t.resource("https://ok.test/i.png", "image/png", "");
    t.load(
        "<!DOCTYPE html><script>
        for (const [as, href] of [['script', 'https://evil.test/s.js'], ['style', 'https://evil.test/s.css'], ['image', 'https://evil.test/i.png'],
            ['font', 'https://evil.test/f.woff2'], ['video', 'https://evil.test/v.mp4'], ['worker', 'https://evil.test/w.js'],
            ['fetch', 'https://evil.test/d.json'], ['image', 'https://ok.test/i.png']]) {
          const l = document.createElement('link'); l.rel = 'preload'; l.as = as; l.href = href;
          l.onerror = () => console.log('error ' + as); document.head.appendChild(l);
        }</script>",
    );
    t.settle().tick(1);
    t.settle().tick(1);
    assert!(to(&t, "https://evil.test").is_empty(), "{:?}", t.urls());
    assert_eq!(t.urls().iter().filter(|u| u.starts_with("https://ok.test/")).count(), 1, "{:?}", t.urls());
    let logs = t.logs();
    let mut logs: Vec<&str> = logs.iter().map(|l| l.as_ref()).filter(|l: &&str| l.starts_with("error ")).collect();
    logs.sort_unstable();
    assert_eq!(logs, ["error fetch", "error font", "error image", "error script", "error style", "error video", "error worker"]);
}

// ------------------------------------------------------------------------------------------
// CSP: estilo en linea (`<style>` y atributos `style`)
// ------------------------------------------------------------------------------------------

/// Ancho y alto de la caja de `id`.
fn size(t: &mut Test, id: &str) -> [f32; 2] {
    let r = t.rect(id);
    [r[2], r[3]]
}

/// Sin `'unsafe-inline'`, ni los `<style>` ni los atributos `style` se aplican (tambien sin
/// JavaScript) y se avisa; pasan los `<style>` con su nonce o su hash y los atributos con hash y
/// `'unsafe-hashes'`. Las de solo aviso no bloquean.
#[test]
fn csp_inline_styles_without_scripts() {
    const DOC: &str = "<!DOCTYPE html><style>#a{width:5px; height:5px}</style><style nonce=abc>#n{width:6px;height:6px}</style>\
        <style>#h{width:7px;height:7px}</style><div id=a></div><div id=n></div><div id=h></div>\
        <div id=s style='width:8px; height:8px'></div><div id=u style='width:9px;height:9px'></div>";
    let mut t = Test::new();
    // Resumenes de mentira del anfitrion de pruebas: cuatro bytes con la longitud del texto.
    t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc' 'sha256-GBgYGA=='; style-src-attr 'unsafe-hashes' 'sha256-FBQUFA=='".into())];
    t.load(DOC);
    t.paint();
    assert_ne!(size(&mut t, "a"), [5.0, 5.0]);
    assert_eq!(size(&mut t, "n"), [6.0, 6.0]);
    assert_eq!(size(&mut t, "h"), [7.0, 7.0]);
    assert_ne!(size(&mut t, "s"), [8.0, 8.0]);
    assert_eq!(size(&mut t, "u"), [9.0, 9.0]);
    let errs = t.errors().join("\n");
    assert_eq!(
        errs.matches("Refused to apply inline style because it violates the following Content Security Policy directive: \"style-src-elem\"").count(),
        1,
        "{errs}"
    );
    assert_eq!(
        errs.matches("Refused to apply inline style because it violates the following Content Security Policy directive: \"style-src-attr\"").count(),
        1,
        "{errs}"
    );
    // Con `'unsafe-inline'` pasa todo; con solo aviso, tambien, y avisa.
    for (header, warns) in [("Content-Security-Policy", false), ("Content-Security-Policy-Report-Only", true)] {
        let mut t = Test::new();
        let policy = if warns { "style-src 'self'" } else { "style-src 'unsafe-inline'" };
        t.headers = vec![(header.into(), policy.into())];
        t.load(DOC);
        t.paint();
        assert_eq!(size(&mut t, "a"), [5.0, 5.0], "{header}");
        assert_eq!(size(&mut t, "s"), [8.0, 8.0], "{header}");
        assert_eq!(t.errors().iter().any(|e| e.starts_with("[Report Only] Refused to apply inline style")), warns, "{header}");
    }
}

/// Con scripts: `setAttribute('style')` y lo que inserta `innerHTML` se juzgan; lo que pone el
/// CSSOM (`el.style`) no. Un `<style>` insertado sin nonce no se aplica y avisa a la pagina;
/// con el, si. En un arbol de sombra, igual.
#[test]
fn csp_inline_styles_from_scripts() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc'; script-src 'unsafe-inline'".into())];
    t.load(
        "<!DOCTYPE html><div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div><div id=f></div><div id=g></div><div id=host></div>\
         <script>addEventListener('securitypolicyviolation', e => console.log(e.violatedDirective + ' ' + e.blockedURI));\
         a.setAttribute('style', 'width:5px;height:5px'); b.style.width = '6px'; b.style.height = '6px';\
         c.innerHTML = '<p id=p style=\"width:7px;height:7px\"></p>'; d.style.cssText = 'width:8px;height:8px';\
         const s = document.createElement('style'); s.textContent = '#e{width:9px;height:9px}'; document.head.append(s);\
         const n = document.createElement('style'); n.nonce = 'abc'; n.setAttribute('nonce', 'abc'); n.textContent = '#f{width:10px;height:10px}'; document.head.append(n);\
         const r = host.attachShadow({mode:'open'}); r.innerHTML = '<style>#x{width:11px;height:11px}</style><div id=x></div><style nonce=abc>#y{width:12px;height:12px}</style><div id=y></div>';\
         g.style = 'width:13px;height:13px';</script>",
    );
    t.tick(10).paint();
    assert_ne!(size(&mut t, "a"), [5.0, 5.0]);
    assert_eq!(size(&mut t, "b"), [6.0, 6.0]);
    assert_ne!(size(&mut t, "p"), [7.0, 7.0]);
    assert_eq!(size(&mut t, "d"), [8.0, 8.0]);
    assert_ne!(size(&mut t, "e"), [9.0, 9.0]);
    assert_eq!(size(&mut t, "f"), [10.0, 10.0]);
    assert_eq!(size(&mut t, "g"), [13.0, 13.0]);
    assert_ne!(t.js("const x = host.shadowRoot.getElementById('x').getBoundingClientRect(); x.width + ',' + x.height"), "11,11");
    assert_eq!(t.js("const y = host.shadowRoot.getElementById('y').getBoundingClientRect(); y.width + ',' + y.height"), "12,12");
    // Un cambio despues por el CSSOM de un atributo negado si se aplica.
    t.js("a.style.width = '15px'");
    t.tick(10).paint();
    assert_eq!(size(&mut t, "a")[0], 15.0);
    let mut logs = t.logs();
    logs.sort_unstable();
    logs.dedup();
    assert_eq!(logs, ["style-src-attr inline", "style-src-elem inline"]);
}

// ------------------------------------------------------------------------------------------
// CSP: media-src
// ------------------------------------------------------------------------------------------

/// `media-src` (con `default-src`), tambien sin JavaScript y para un `MediaSource`: lo negado no
/// abre reproductor, falla como fuente no admitida y avisa; lo permitido se abre con sus listas
/// para las redirecciones.
#[test]
fn csp_media_src() {
    for blob in [false, true] {
        let mut t = Test::scripted();
        // `'self'` no admite las `blob:` de la pagina: hay que nombrar el esquema.
        let policy = if blob { "media-src 'self' blob:; script-src 'unsafe-inline'" } else { "media-src 'self'; script-src 'unsafe-inline'" };
        t.headers = vec![("Content-Security-Policy".into(), policy.into())];
        t.load(
            "<!DOCTYPE html><video id=m src=https://evil.test/v.mp4 onerror=\"console.log('error ' + this.error.code)\"></video><video id=b src=bien.mp4></video>\
             <video id=v></video><script>addEventListener('securitypolicyviolation', e => console.log(e.violatedDirective + ' ' + e.blockedURI.slice(0, 5)));\
             const ms = new MediaSource(); ms.addEventListener('sourceopen', () => console.log('abierto')); v.src = URL.createObjectURL(ms);</script>",
        );
        for _ in 0..10 {
            t.serve();
            t.tick(10);
        }
        let opened: Vec<String> = t.host.media_csp.iter().map(|m| m.0.clone()).collect();
        assert_eq!(opened, ["https://example.test/dir/bien.mp4"], "blob {blob}");
        let want: &[&str] = if blob { &["'self'", "blob:"] } else { &["'self'"] };
        assert_eq!(t.host.media_csp[0].1, vec![want.iter().map(|s| s.to_string()).collect::<Vec<_>>()]);
        let mut logs = t.logs();
        logs.sort_unstable();
        let want: &[&str] = if blob { &["abierto", "error 4", "media-src https"] } else { &["error 4", "media-src blob:", "media-src https"] };
        assert_eq!(logs, want, "blob {blob}: {:?}", t.errors());
    }
    // Sin JavaScript, en la consola.
    let mut t = Test::new();
    t.headers = vec![("Content-Security-Policy".into(), "default-src 'self'".into())];
    t.load("<!DOCTYPE html><audio src=https://evil.test/a.mp3></audio>");
    t.tick(50);
    assert!(t.host.media_csp.is_empty());
    assert!(t.errors().iter().any(|e| e.contains("Refused to load 'https://evil.test/a.mp3'") && e.contains("media-src")), "{:?}", t.errors());
}

/// Con una politica que restringe los atributos `style`, lo que no se llega a juzgar (un
/// `innerHTML` con mas elementos de los que se miran de una vez) no se aplica: el lado seguro
/// gana. Lo que pone el CSSOM se aplica aunque sea mucho.
#[test]
fn csp_unjudged_style_attributes_are_not_applied() {
    for n in [10usize, 5000] {
        let mut t = Test::scripted();
        t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc'; script-src 'unsafe-inline'".into())];
        t.load(&format!(
            "<!DOCTYPE html><div id=c></div><div id=m></div><script>c.innerHTML = '<b></b>'.repeat({n}) + '<p id=p style=\"width:7px;height:7px\"></p>';\
             for (let i = 0; i < 3000; i++) m.append(document.createElement('i')); m.style.width = '8px'; m.style.height = '8px';\
             for (const i of m.children) i.style.display = 'block';</script>"
        ));
        t.tick(10).paint();
        assert_ne!(size(&mut t, "p"), [7.0, 7.0], "{n}");
        assert_eq!(size(&mut t, "m"), [8.0, 8.0], "{n}");
    }
}

/// El CSSOM de un elemento cuyo atributo `style` nego la CSP empieza vacio, como en Chrome: lo
/// inyectado no vuelve al escribir la pagina otra propiedad.
#[test]
fn csp_cssom_starts_without_a_denied_attribute() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc'; script-src 'unsafe-inline'".into())];
    t.load("<!DOCTYPE html><div id=b style='width:7px;height:7px'></div><script>console.log('[' + b.style.height + ']'); b.style.width = '9px';</script>");
    t.tick(10).paint();
    assert_eq!(size(&mut t, "b"), [9.0, 0.0]);
    assert_eq!(t.logs(), ["[]"]);
    assert_eq!(t.js("b.getAttribute('style')"), "width: 9px;");
}

/// `<style>` en arboles de sombra, tambien declarativos y sin JavaScript: lo negado no se
/// aplica; con su nonce o su hash, si; con solo aviso, se aplica y avisa.
#[test]
fn csp_shadow_styles() {
    const DOC: &str = "<!DOCTYPE html>\
        <div id=h1><template shadowrootmode=open><style>#d{display:block;width:5px;height:5px}</style><div id=d></div></template></div>\
        <div id=h2><template shadowrootmode=open><style nonce=abc>#n{display:block;width:6px;height:6px}</style><div id=n></div></template></div>\
        <div id=h3><template shadowrootmode=open><style>div{display:block;width:23px;height:23px}</style><div></div></template></div>";
    let height = |t: &mut Test, id: &str| t.rect(id)[3];
    for scripted in [false, true] {
        let mut t = if scripted { Test::scripted() } else { Test::new() };
        // Resumen de mentira del anfitrion de pruebas: cuatro bytes con la longitud (41).
        t.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc' 'sha256-KSkpKQ=='".into())];
        t.load(DOC);
        t.tick(10).paint();
        t.tick(10).paint();
        assert_eq!([height(&mut t, "h1"), height(&mut t, "h2"), height(&mut t, "h3")], [0.0, 6.0, 23.0], "scripted {scripted}");
        if !scripted {
            assert!(t.errors().iter().any(|e| e.contains("Refused to apply inline style")), "{:?}", t.errors());
        }
        let mut t = if scripted { Test::scripted() } else { Test::new() };
        t.headers = vec![("Content-Security-Policy-Report-Only".into(), "style-src 'self'".into())];
        t.load(DOC);
        t.tick(10).paint();
        t.tick(10).paint();
        assert_eq!([height(&mut t, "h1"), height(&mut t, "h2"), height(&mut t, "h3")], [5.0, 6.0, 23.0], "solo aviso, scripted {scripted}");
        if !scripted {
            assert!(t.errors().iter().any(|e| e.starts_with("[Report Only] Refused to apply inline style")), "{:?}", t.errors());
        }
    }
    // Con scripts, un arbol de sombra de `attachShadow` y una de solo aviso: se aplica.
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy-Report-Only".into(), "style-src 'self'".into())];
    t.load("<!DOCTYPE html><div id=host></div><script>host.attachShadow({mode:'open'}).innerHTML = '<style>#x{display:block;width:11px;height:11px}</style><div id=x></div>';</script>");
    t.tick(10).paint();
    t.tick(10).paint();
    assert_eq!(t.js("const x = host.shadowRoot.getElementById('x').getBoundingClientRect(); x.width + ',' + x.height"), "11,11");
}

/// Un `<meta>` CSP que llega despues invalida lo ya juzgado de los `<style>` en sombra: el
/// mismo texto, admitido antes por su hash, se vuelve a juzgar con la politica nueva.
#[test]
fn csp_shadow_verdicts_follow_a_late_meta() {
    const ADD: &str = "{ const d = document.createElement('div'); d.id = ID; document.documentElement.append(d); \
        d.attachShadow({ mode: 'open' }).innerHTML = '<style>div{display:block;width:23px;height:23px}</style><div></div>'; }";
    let mut t = Test::scripted();
    let mut h = head("https://example.test/dir/page.html", "text/html; charset=utf-8");
    // Resumen de mentira del anfitrion de pruebas: cuatro bytes con la longitud (41).
    h.headers = vec![("Content-Security-Policy".into(), "style-src 'nonce-abc' 'sha256-KSkpKQ=='; script-src 'unsafe-inline'".into())];
    t.host.doc_url = "https://example.test/dir/page.html".into();
    t.page.load_document(&mut t.host, &h, t.script.clone());
    let first = format!("<!DOCTYPE html><html><head><script>const ID = 'h1'; {ADD}</script>");
    t.page.document_data(&mut t.host, first.as_bytes());
    for _ in 0..5 {
        t.tick(10).paint();
    }
    let width = |t: &mut Test, id: &str| t.js(&format!("getComputedStyle(document.getElementById('{id}').shadowRoot.querySelector('div')).width"));
    // El primer calculo deja el `<style>` pendiente; el documento lo juzga en la vuelta siguiente.
    width(&mut t, "h1");
    t.tick(10).paint();
    assert_eq!(width(&mut t, "h1"), "23px");
    let rest = format!(
        "<meta http-equiv=Content-Security-Policy content=\"style-src 'nonce-abc'\"></head><body><script>const ID2 = 'h2'; {}</script>",
        ADD.replace("= ID;", "= ID2;")
    );
    t.page.document_data(&mut t.host, rest.as_bytes());
    t.page.document_end(&mut t.host, false);
    t.settle();
    t.tick(0).paint();
    width(&mut t, "h2");
    t.tick(10).paint();
    assert_ne!(width(&mut t, "h2"), "23px", "{:?}", t.errors());
}

/// `<link rel=stylesheet>` en un arbol de sombra (de `attachShadow` y declarativo): la hoja vale
/// dentro de su arbol y solo ahi, avisa con `load`, se lee por `link.sheet`, no es del documento
/// y deja de aplicarse al quitar el enlace.
#[test]
fn shadow_tree_stylesheet_links() {
    for scripted in [false, true] {
        let mut t = if scripted { Test::scripted() } else { Test::new() };
        t.resource("https://example.test/dir/a.css", "text/css", "p{width:7px;height:7px}");
        t.load(
            "<!DOCTYPE html><style>p{display:block;margin:0;width:3px;height:3px}</style>\
             <div id=h><template shadowrootmode=open><style>p{display:block;margin:0}</style><link rel=stylesheet href=a.css><p id=in>x</p></template></div>\
             <p id=out>y</p>",
        );
        t.tick(10).paint();
        assert_eq!(t.urls(), ["https://example.test/dir/a.css"], "scripted {scripted}");
        assert_eq!(t.rect("out")[2..], [3.0, 3.0], "scripted {scripted}");
        if scripted {
            assert_eq!(t.js("const r = h.shadowRoot.getElementById('in').getBoundingClientRect(); r.width + ',' + r.height"), "7,7");
        }
    }
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "p{display:block;margin:0;width:7px;height:7px}");
    t.load(
        "<!DOCTYPE html><div id=h></div><div id=k></div><p id=out>y</p><script>
         const size = r => { const b = r.querySelector('p').getBoundingClientRect(); return b.width + ',' + b.height };
         for (const d of [h, k]) {
             const root = d.attachShadow({ mode: 'open' });
             root.innerHTML = '<p>x</p>';
             const l = document.createElement('link');
             l.rel = 'stylesheet';
             l.href = 'a.css';
             l.onload = () => console.log(d.id + ' ' + size(root));
             root.prepend(l);
         }
         </script>",
    );
    t.tick(10).paint();
    t.tick(10).paint();
    assert_eq!(t.logs(), ["h 7,7", "k 7,7"]);
    let link = "h.shadowRoot.querySelector('link')";
    assert_eq!(t.js(&format!("{link}.sheet.cssRules.length + ' ' + document.styleSheets.length")), "1 0");
    // Cambiar la hoja de un enlace no cambia la del otro, aunque sean el mismo archivo.
    t.js(&format!("{link}.sheet.insertRule('p{{width:9px}}', 1)"));
    assert_eq!(t.js("size(h.shadowRoot) + ';' + size(k.shadowRoot)"), "9,7;7,7");
    t.js(&format!("{link}.remove()"));
    t.tick(10).paint();
    assert_ne!(t.js("size(h.shadowRoot)"), "9,7");
    assert_eq!(t.js("size(k.shadowRoot)"), "7,7");
}

/// Una hoja cuyo `media` no vale para la pantalla se descarga y avisa con `load` sin aplicarse, y
/// cambiar su `media` la aplica sin volver a pedirla ni avisar otra vez (la carga de CSS sin
/// bloqueo `media=print onload="this.media='all'"`).
#[test]
fn stylesheets_for_other_media_load_and_switch() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "#p{width:7px}");
    t.resource("https://example.test/dir/b.css", "text/css", "#p{height:9px}");
    t.load(
        "<!DOCTYPE html><style>#p{display:block;width:3px;height:3px}</style>\
         <script>var n = 0</script>\
         <link rel=stylesheet href=a.css media=print onload=\"n++; this.media = 'all'\">\
         <link id=b rel=stylesheet href=b.css media='(min-width: 5000px)' onload=\"console.log('b')\">\
         <p id=p>x</p>",
    );
    for _ in 0..3 {
        t.tick(10).paint();
    }
    assert_eq!(t.rect("p")[2..], [7.0, 3.0]);
    assert_eq!(t.js("n + ' ' + document.styleSheets.length"), "1 3");
    assert_eq!(t.logs(), ["b"]);
    t.js("b.media = 'screen'");
    t.tick(10).paint();
    assert_eq!(t.rect("p")[2..], [7.0, 9.0]);
    assert_eq!(t.urls(), ["https://example.test/dir/a.css", "https://example.test/dir/b.css"]);
    assert_eq!(t.logs(), ["b"]);
}

/// Que retrasa `load`, medido contra Chrome en loopback: cada caso pide algo que no llega nunca, y
/// el documento queda en `interactive` si la carga lo espera.
#[test]
fn what_delays_the_window_load() {
    const FAR: &str = "<div style='height:20000px'></div>";
    const FONT: &str = "<style>@font-face{font-family:F;src:url(a.woff2)}p{font-family:F}</style>";
    let waits = [
        "<img src=a.png>",
        "<script async src=a.js></script>",
        "<script defer src=a.js></script>",
        "<script>var s = document.createElement('script'); s.src = 'a.js'; document.head.append(s)</script>",
        "<script type=module src=a.mjs></script>",
        "<iframe src=a.html></iframe>",
        "<link rel=stylesheet href=a.css>",
        "<link rel=stylesheet media=print href=a.css>",
        "<style>@import 'a.css';</style>",
        "<script>new Image().src = 'a.png'</script>",
        "<svg><image width=10 height=10 href=a.png></image></svg>",
        "<object data=a.png type=image/png></object>",
        "<input type=image src=a.png>",
        "<video poster=a.png></video>",
        "<video src=a.mp4></video>",
        "<audio preload=metadata src=a.mp4></audio>",
        "<video autoplay muted><source src=a.mp4></video>",
        "<script>new Audio('a.mp4')</script>",
        "<video src=a.mp4></video><script>document.querySelector('video').remove()</script>",
        // Como Chrome: tambien lo que hoy no se aplica o no se ve.
        "<link rel='alternate stylesheet' title=b href=a.css>",
        "<style>@import 'a.css' print;</style>",
        "<svg><use href=a.svg#s></use></svg>",
        "<svg style='display:none'><use xlink:href=a.svg#s></use></svg>",
        "<embed src=a.png type=image/png>",
        "<embed src=a.png>",
        // Lo que se pide al maquetar lo que se ve.
        "<style>@font-face{font-family:F;src:url(a.woff2)}p{font-family:F}</style><p>texto</p>",
        "<style>div{width:9px;height:9px;background:url(a.png)}</style><div></div>",
    ];
    let does_not_wait = [
        "<link rel=preload as=script href=a.js>",
        "<link rel=preload as=style href=a.css>",
        "<link rel=preload as=image href=a.png>",
        "<link rel=preload as=font crossorigin href=a.woff2>",
        "<link rel=preload as=fetch href=a.txt>",
        "<link rel=prefetch href=a.js>",
        "<link rel=modulepreload href=a.mjs>",
        "<link rel=icon href=a.png>",
        &format!("{FONT}<div>texto</div>"),
        &format!("{FONT}<p style='display:none'>texto</p>"),
        "<style>div{display:none;background:url(a.png)}</style><div></div>",
        &format!("{FAR}<img loading=lazy src=a.png>"),
        &format!("{FAR}<iframe loading=lazy src=a.html></iframe>"),
        "<img loading=lazy width=20 height=20 src=a.png>",
        "<link rel=stylesheet disabled href=a.css>",
        "<script>fetch('a.txt')</script>",
        "<script>var x = new XMLHttpRequest(); x.open('GET', 'a.txt'); x.send()</script>",
        "<script>navigator.sendBeacon('a.txt', 'x')</script>",
        "<script>import('./a.mjs')</script>",
        "<video preload=none src=a.mp4></video>",
        "<video><track default src=a.vtt></video>",
    ];
    let state = |markup: &str| {
        let mut t = Test::scripted();
        for name in ["a.js", "a.mjs", "a.css", "a.png", "a.woff2", "a.html", "a.txt", "a.mp4", "a.vtt", "a.svg"] {
            t.host.stalled.push(format!("https://example.test/dir/{name}"));
        }
        t.load_pending(&format!("<!DOCTYPE html><body>{markup}"));
        t.js("document.readyState")
    };
    for markup in waits {
        assert_eq!(state(markup), "interactive", "{markup}");
    }
    for markup in does_not_wait {
        assert_eq!(state(markup), "complete", "{markup}");
    }
}

/// `load` llega siempre: lo que se abandona se suelta ya, y lo que solo se quita del arbol o se
/// oculta (Chrome lo sigue esperando) se suelta cuando su peticion acaba, bien o mal.
#[test]
fn load_arrives_once_nothing_is_left_to_wait_for() {
    const DOC: &str = "https://example.test/dir/";
    let start = |markup: &str| {
        let mut t = Test::scripted();
        for name in ["a.js", "a.css", "a.png", "a.woff2", "a.html", "a.mp4", "a.svg"] {
            t.host.stalled.push(format!("{DOC}{name}"));
        }
        t.resource(&format!("{DOC}b.css"), "text/css", "p{color:red}");
        t.load_pending(&format!("<!DOCTYPE html><body>{markup}"));
        assert_eq!(t.js("document.readyState"), "interactive", "{markup}");
        t
    };
    let settle = |t: &mut Test| {
        for _ in 0..4 {
            t.serve();
            t.tick(1);
            t.paint();
        }
        t.js("document.readyState")
    };
    let abandoned = [
        ("<img src=a.png>", "document.querySelector('img').removeAttribute('src')"),
        ("<img src=a.png>", "document.querySelector('img').src = 'b.png'"),
        ("<script>var i = new Image(); i.src = 'a.png'</script>", "i.src = ''"),
        ("<script>var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'a.css'; document.head.append(l)</script>", "l.href = 'b.css'"),
        ("<iframe src=a.html></iframe>", "document.querySelector('iframe').remove()"),
        ("<video src=a.mp4></video>", "var v = document.querySelector('video'); v.removeAttribute('src'); v.load()"),
    ];
    for (markup, action) in abandoned {
        let mut t = start(markup);
        t.js(action);
        assert_eq!(settle(&mut t), "complete", "{markup} {action}");
    }
    let remove = "document.querySelector('#x').remove()";
    let hide = "document.querySelector('#x').style.display = 'none'";
    let kept = [
        ("<img id=x src=a.png>", remove),
        ("<img id=x src=a.png>", hide),
        ("<img src=a.png><img id=x src=a.png>", "document.querySelector('#x').src = 'b.png'"),
        ("<script>var s = document.createElement('script'); s.id = 'x'; s.src = 'a.js'; document.head.append(s)</script>", remove),
        ("<script>var l = document.createElement('link'); l.id = 'x'; l.rel = 'stylesheet'; l.href = 'a.css'; document.head.append(l)</script>", remove),
        ("<style id=x>@import 'a.css';</style>", remove),
        ("<link id=x rel='alternate stylesheet' title=b href=a.css>", remove),
        ("<object id=x data=a.png type=image/png></object>", remove),
        ("<embed id=x src=a.png type=image/png>", remove),
        ("<video id=x poster=a.png></video>", remove),
        ("<svg><image id=x width=9 height=9 href=a.png></image></svg>", remove),
        ("<svg id=x><use href=a.svg#s></use></svg>", remove),
        ("<style>@font-face{font-family:F;src:url(a.woff2)}p{font-family:F}</style><p id=x>texto</p>", remove),
        ("<style>div{width:9px;height:9px;background:url(a.png)}</style><div id=x></div>", remove),
    ];
    for (markup, action) in kept {
        let mut t = start(markup);
        t.js(action);
        assert_eq!(settle(&mut t), "interactive", "{markup} {action}");
        // La peticion acaba (aqui, mal: no hay tal recurso).
        t.unstall();
        assert_eq!(settle(&mut t), "complete", "{markup} {action}");
    }
}

/// Poner a un `<link>` el valor que ya tiene no vuelve a pedirlo ni a avisar con `load`: la receta
/// `rel=preload onload="this.rel='stylesheet'"` avisa dos veces (la precarga y la hoja) y para.
#[test]
fn a_link_given_the_same_value_does_not_load_again() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "#p{width:7px}");
    t.resource("https://example.test/dir/b.css", "text/css", "#p{height:9px}");
    t.load(
        "<!DOCTYPE html><style>#p{display:block;width:3px;height:3px}</style>\
         <script>var a = 0, b = 0</script>\
         <link rel=preload as=style href=a.css onload=\"a++; if (a < 9) this.rel = 'stylesheet'\">\
         <link rel=stylesheet media=all href=b.css \
          onload=\"b++; if (b < 9) { this.media = 'all'; this.setAttribute('href', 'b.css'); this.rel = this.rel }\">\
         <p id=p>x</p>",
    );
    for _ in 0..8 {
        t.tick(10).paint();
    }
    assert_eq!(t.rect("p")[2..], [7.0, 9.0]);
    assert_eq!(t.js("a + ' ' + b"), "2 1");
}

/// Un componente llena su arbol de sombra antes de conectarse: al conectar el anfitrion, sus
/// `<style>`, `<link>`, `<img>` y `<script>` (tambien los de sombras anidadas) se activan.
#[test]
fn shadow_trees_filled_before_connecting() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "p{height:7px}");
    t.resource("https://example.test/dir/i.png", "image/png", "no es una imagen");
    t.load(
        "<!DOCTYPE html><body><script>
         const h = document.createElement('div');
         const root = h.attachShadow({ mode: 'open' });
         root.innerHTML = '<style>p{display:block;margin:0;width:7px}</style><link rel=stylesheet href=a.css><img src=i.png><p>x</p><div></div>';
         const inner = root.querySelector('div').attachShadow({ mode: 'open' });
         inner.innerHTML = '<style>p{display:block;margin:0;width:5px;height:5px}</style><p>y</p>';
         const s = document.createElement('script');
         s.textContent = 'console.log(\"ran\")';
         inner.append(s);
         const style = root.querySelector('style');
         console.log(style.sheet === null);
         document.body.append(h);
         style.sheet.insertRule('p{color:red}', 1);
         inner.querySelector('style').sheet.insertRule('p{color:red}', 1);
         </script>",
    );
    t.tick(10).paint();
    t.tick(10).paint();
    assert_eq!(t.logs(), ["true", "ran"]);
    let mut urls = t.urls();
    urls.sort();
    assert_eq!(urls, ["https://example.test/dir/a.css", "https://example.test/dir/i.png"]);
    assert_eq!(
        t.js("const size = r => { const b = r.querySelector('p').getBoundingClientRect(); return b.width + ',' + b.height }; size(root) + ';' + size(inner)"),
        "7,7;5,5"
    );
}

/// Despues del primer pintado, lo que le pase a un `<link>` de un arbol de sombra se ve: entra y
/// carga, cambian `media`, `disabled` o `href`, se mueve a otro arbol y se quita.
#[test]
fn shadow_tree_link_changes_after_paint() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/a.css", "text/css", "p{width:7px}");
    t.resource("https://example.test/dir/b.css", "text/css", "p{width:9px}");
    t.load(
        "<!DOCTYPE html><div id=h></div><div id=k></div><script>
         const roots = [h, k].map(d => d.attachShadow({ mode: 'open' }));
         for (const r of roots) r.innerHTML = '<style>p{display:block;margin:0;width:3px}</style><div><p>x</p></div>';
         const l = document.createElement('link');
         l.rel = 'stylesheet';
         l.href = 'a.css';
         const widths = () => roots.map(r => r.querySelector('p').getBoundingClientRect().width).join(',');
         </script>",
    );
    t.tick(10).paint();
    assert_eq!(t.js("widths()"), "3,3");
    let after = |t: &mut Test, change: &str, expected: &str| {
        t.js(change);
        t.tick(10).serve();
        t.tick(10).paint();
        assert_eq!(t.js("widths()"), expected, "{change}");
    };
    after(&mut t, "roots[0].append(l)", "7,3");
    after(&mut t, "l.media = 'print'", "3,3");
    after(&mut t, "l.media = 'screen'", "7,3");
    after(&mut t, "l.disabled = true", "3,3");
    after(&mut t, "l.disabled = false", "7,3");
    after(&mut t, "l.href = 'b.css'", "9,3");
    after(&mut t, "roots[1].append(l)", "3,9");
    after(&mut t, "l.rel = 'preload'", "3,3");
    after(&mut t, "l.rel = 'stylesheet'", "3,9");
    after(&mut t, "l.remove()", "3,3");
    after(&mut t, "roots[0].querySelector('div').append(l)", "9,3");
    // Quitar lo que lo contiene tambien lo quita.
    after(&mut t, "const box = roots[0].querySelector('div'); const p = box.querySelector('p'); roots[0].append(p); box.remove()", "3,3");
}

#[test]
fn svg_images_load_like_img_elements() {
    let mut t = Test::scripted();
    for name in ["a.png", "det.png", "base.png", "x.png", "inner.png", "b.png"] {
        t.resource(&format!("https://example.test/dir/{name}"), "image/png", png(40, 20, [255, 0, 0, 255]));
    }
    t.resource("https://other.test/o.png", "image/png", png(4, 4, [9, 9, 9, 255]));
    t.load(
        "<!DOCTYPE html><body style='margin:0'><svg width=400 height=200 style='display:block'>
           <image id=a href=a.png x=10 y=10 /><image id=w href=a.png x=10 y=60 width=100 />
           <image id=c href=a.png x=200 y=0 width=100 height=100 />
           <image id=bad href=none.png x=0 y=100 width=30 height=30 /><image id=empty href='' width=5 height=5 />
           <image id=both href=a.png xlink:href=none2.png y=150 /><image id=plain width=5 height=5 />
           <image id=o href=https://other.test/o.png x=300 />
           <g style='display:none'><rect id=off width=9 height=9 /><image id=gone href=a.png /></g><defs><image id=kept href=a.png /></defs>
         </svg><div id=here></div><script>
         const log = [];
         const NS = 'http://www.w3.org/2000/svg', X = 'http://www.w3.org/1999/xlink';
         const $ = id => document.getElementById(id);
         for (const e of document.querySelectorAll('image'))
           for (const type of ['load', 'error']) e.addEventListener(type, ev => log.push(e.id + ' ' + type + ' ' + ev.bubbles));
         const make = () => document.createElementNS(NS, 'image');
         const det = make(); det.onload = () => log.push('det load'); det.setAttribute('href', 'det.png');
         const base = make(); base.onload = () => log.push('base load'); base.href.baseVal = 'base.png';
         const xl = make(); xl.onload = () => log.push('xlink load'); xl.setAttributeNS(X, 'xlink:href', 'x.png');
         </script>",
    );
    t.settle();
    let mut events: Vec<&str> = Vec::new();
    let log = t.js("log.sort().join('|')");
    events.extend(log.split('|'));
    assert_eq!(
        events,
        [
            "a load false",
            "bad error false",
            "base load",
            "both load false",
            "c load false",
            "det load",
            "empty error false",
            "gone load false",
            "kept load false",
            "o load false",
            "w load false",
            "xlink load"
        ]
    );
    assert!(!t.urls().iter().any(|u| u.ends_with("none2.png")), "{:?}", t.urls());
    let box_of = |t: &mut Test, id: &str| t.js(&format!("{{ const b = $('{id}').getBBox(); [b.x, b.y, b.width, b.height].join() }}"));
    assert_eq!(box_of(&mut t, "a"), "10,10,40,20");
    assert_eq!(box_of(&mut t, "w"), "10,60,100,50");
    assert_eq!(box_of(&mut t, "bad"), "0,100,30,30");
    assert_eq!(box_of(&mut t, "plain"), "0,0,5,5");
    // Sin caja con `display: none`; lo que solo esta definido la conserva.
    assert_eq!([box_of(&mut t, "off"), box_of(&mut t, "gone"), box_of(&mut t, "kept")], ["0,0,0,0", "0,0,0,0", "0,0,40,20"]);
    assert_eq!(t.js("{ const r = $('w').getBoundingClientRect(); [r.x, r.y, r.width, r.height].join() }"), "10,60,100,50");
    // Toda la caja recibe el puntero, tambien donde la proporcion deja hueco.
    assert_eq!(t.js("[[15, 15], [205, 10]].map(p => document.elementFromPoint(...p).id).join()"), "a,c");
    // `drawImage` la toma a su tamano natural, y la de otro origen ensucia el lienzo.
    let read = t.js("var g = document.createElement('canvas').getContext('2d'); g.drawImage($('c'), 0, 0);
             [g.getImageData(39, 19, 1, 1).data.join(), g.getImageData(60, 60, 1, 1).data.join()].join(' ')");
    // Con el ruido contra huellas, cada canal puede variar en uno.
    let values: Vec<i32> = read.split([',', ' ']).filter_map(|v| v.parse().ok()).collect();
    assert!(values.len() == 8 && values.iter().zip([255, 0, 0, 255, 0, 0, 0, 0]).all(|(a, b)| (a - b).abs() <= 1), "{read}");
    assert_eq!(t.js("try { g.drawImage($('bad'), 0, 0) } catch (e) { e.name }"), "InvalidStateError");
    assert_eq!(t.js("g.drawImage($('o'), 0, 0); try { g.getImageData(0, 0, 1, 1); 'leida' } catch (e) { e.name }"), "SecurityError");
    // Cambiarla vuelve a cargar y avisar; una insertada por marcado, tambien.
    t.js("log.length = 0; $('a').setAttribute('href', 'b.png');
         $('here').innerHTML = '<svg><image href=inner.png /></svg>';
         $('here').querySelector('image').onload = () => log.push('inner load');
         det.decode().then(() => log.push('decoded'), () => log.push('no'));");
    t.settle();
    assert_eq!(t.js("log.sort().join('|')"), "a load false|decoded|inner load");
    assert_eq!(box_of(&mut t, "a"), "10,10,40,20");
}

#[test]
fn images_take_crossorigin_and_referrerpolicy_from_their_element() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><img src=a.png referrerpolicy=no-referrer><svg><image href=b.png referrerpolicy=origin crossorigin /></svg>");
    let asked: Vec<_> = t.host.requests.iter().map(|r| (r.1.url.rsplit('/').next().unwrap(), r.1.mode, r.1.referrer_policy)).collect();
    assert_eq!(asked, [("a.png", RequestMode::NoCors, Some(ReferrerPolicy::NoReferrer)), ("b.png", RequestMode::Cors, Some(ReferrerPolicy::Origin))]);
}

#[test]
fn svg_images_obey_the_content_security_policy() {
    let mut t = Test::scripted();
    t.resource("https://other.test/o.png", "image/png", png(4, 4, [9, 9, 9, 255]));
    t.load(
        "<!DOCTYPE html><head><meta http-equiv=Content-Security-Policy content=\"img-src 'self'\"></head>
         <body><script>var log = []; addEventListener('error', e => log.push('error ' + e.target.tagName), true);
         document.addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective));</script>
         <svg><image href=https://other.test/o.png /></svg>",
    );
    t.settle();
    assert_eq!(t.js("log.sort().join()"), "error image,img-src");
    assert!(t.urls().is_empty(), "{:?}", t.urls());
}

#[test]
fn elements_inside_an_svg_have_client_rects() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><svg width=400 height=200 viewBox='0 0 200 100' style='display:block;margin:5px'>
           <defs><rect id=hid x=1 y=1 width=2 height=2 /><path id=shape d='M0 0h10v10z' /></defs>
           <rect id=r x=10 y=20 width=50 height=25 /><g id=g transform='translate(100,0)'><circle id=c cx=10 cy=10 r=5 /></g>
           <use id=u href=#shape x=20 y=60 /><rect id=none width=9 height=9 style='display:none' />
           <g id=eg></g><line id=l x1=0 y1=0 x2=0 y2=10 stroke=black stroke-width=4 />
           <rect id=rot width=10 height=10 transform='translate(150,50) rotate(45)' />
         </svg>",
    );
    t.settle();
    let rects = "['r','g','c','u','hid','none'].map(i => { const r = document.getElementById(i).getBoundingClientRect(); return [r.x, r.y, r.width, r.height].join() }).join(' ')";
    assert_eq!(t.js(rects), "25,45,100,50 215,15,20,20 215,15,20,20 45,125,20,20 0,0,0,0 0,0,0,0");
    assert_eq!(t.js("['r','eg','hid'].map(i => document.getElementById(i).getClientRects().length).join()"), "1,1,0");
    // La geometria sin el trazo, y la caja que envuelve lo girado.
    let tight = "['eg','l','rot'].map(i => { const r = document.getElementById(i).getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(v => v.toFixed(1)).join() }).join(' ')";
    assert_eq!(t.js(tight), "5.0,5.0,0.0,0.0 5.0,5.0,0.0,20.0 290.9,105.0,28.3,28.3");
    t.js(
        "var seen = []; new IntersectionObserver(es => es.forEach(e => seen.push(e.target.id + ':' + e.isIntersecting))).observe(document.getElementById('r'))",
    );
    t.tick(20).paint();
    t.tick(20).paint();
    assert_eq!(t.js("seen.join()"), "r:true");
}

/// El `<meta>` que pone un script rige lo que el motor pide y pinta desde ese momento, sin
/// retirar lo ya admitido.
#[test]
fn csp_meta_added_by_a_script_applies_to_what_the_engine_loads() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><head></head><body><div id=a></div><div id=b></div><div id=c></div><script>\
         addEventListener('securitypolicyviolation', e => console.log(e.violatedDirective));\
         b.setAttribute('style', 'width:6px;height:6px');\
         const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy';\
         m.content = \"img-src 'none'; style-src 'nonce-abc'\"; document.head.append(m);\
         new Image().src = '/nueva.png'; const i = document.createElement('img'); i.src = '/elemento.png'; document.body.append(i);\
         document.body.style.backgroundImage = 'url(/fondo.png)';\
         const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/hoja.css'; document.head.append(l);\
         const s = document.createElement('style'); s.textContent = '#c{width:9px;height:9px}'; document.head.append(s);\
         a.setAttribute('style', 'width:5px;height:5px');\
         console.log([a, b, c].map(e => getComputedStyle(e).height).join(' '));</script>",
    );
    t.tick(10).paint();
    assert!(!t.urls().iter().any(|u| u.ends_with(".png") || u.ends_with(".css")), "{:?}", t.urls());
    assert_ne!(size(&mut t, "a"), [5.0, 5.0]);
    assert_eq!(size(&mut t, "b"), [6.0, 6.0]);
    assert_ne!(size(&mut t, "c"), [9.0, 9.0]);
    let logs = t.logs();
    // Tambien a mitad del script.
    assert!(logs.contains(&"0px 6px 0px"), "{logs:?}");
    for directive in ["img-src", "style-src-elem", "style-src-attr"] {
        assert!(logs.contains(&directive), "{directive}: {logs:?}");
    }
}

/// Lo que la CSP niega del atributo `style` no se lee por `el.style`, aunque antes se hubiera
/// leido por el CSSOM en el mismo elemento.
#[test]
fn csp_blocked_style_is_not_read_through_the_cssom() {
    let mut t = Test::scripted();
    t.headers = vec![("Content-Security-Policy".into(), "style-src-attr 'none'".into())];
    t.load(
        "<!DOCTYPE html><div id=a></div><div id=b style='height: 9px'></div><script>
        const a = document.getElementById('a'), b = document.getElementById('b'), s = a.style, o = [];
        o.push(b.style.height, b.style.length);
        s.width = '1px'; o.push(s.width, s.width);
        a.setAttribute('style', 'width: 2px'); o.push(s.width, s.length, s.cssText);
        s.width = '3px'; o.push(s.width, a.getAttribute('style'));
        b.style.width = '4px'; o.push(b.style.height, b.style.width);
        console.log('leido ' + o.join('|'));</script>",
    );
    let logs = t.logs();
    assert!(logs.contains(&"leido |0|1px|1px||0||3px|width: 3px;||4px"), "{logs:?}");
}

/// Lo que la pagina dice de la urgencia llega con la peticion: `async`, `defer` y los scripts
/// insertados por otro van detras; `fetchpriority` y el `priority` de `fetch` mandan. Tambien en
/// lo que se adelanta mientras el parser espera.
#[test]
fn requests_carry_the_priority_the_page_asks_for() {
    let of = |t: &Test, name: &str| t.host.requests.iter().find(|r| r.1.url.ends_with(name)).unwrap_or_else(|| panic!("{name}: {:?}", t.urls())).1.priority;
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><head><script>fetch('/f', {priority: 'low'}); fetch('/g', {priority: 'high'}); fetch('/h');\
         var s = document.createElement('script'); s.src = 'd.js'; document.head.appendChild(s)</script>\
         <script src=a.js async></script><script src=b.js defer></script><script src=c.js fetchpriority=high async></script>\
         </head><img src=i.png><img src=j.png fetchpriority=high><img src=k.png fetchpriority=LOW><script src=block.js></script>",
    );
    for (name, want) in [
        ("/f", Priority::Low),
        ("/g", Priority::High),
        ("/h", Priority::Auto),
        ("/d.js", Priority::Low),
        ("/a.js", Priority::Low),
        ("/b.js", Priority::Low),
        ("/c.js", Priority::High),
        ("/i.png", Priority::Auto),
        ("/j.png", Priority::High),
        ("/k.png", Priority::Low),
        ("/block.js", Priority::Auto),
    ] {
        assert_eq!(of(&t, name), want, "{name}");
    }
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><head><script src=block.js></script><script src=a.js async></script></head><img src=j.png fetchpriority=high>");
    for (name, want) in [("/block.js", Priority::Auto), ("/a.js", Priority::Low), ("/j.png", Priority::High)] {
        assert_eq!(of(&t, name), want, "adelantada {name}");
    }
}
