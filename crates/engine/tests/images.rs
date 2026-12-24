//! Imagenes de los `<img>` que manejan los scripts: dentro y fuera del documento.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;
use rsm_gfx::Item;

const BASE: &str = "https://example.test/dir/";

fn page(extra: &str) -> Test {
    let mut t = Test::scripted();
    for (name, w, h) in [("a.png", 20, 10), ("b.png", 30, 15), ("c.png", 40, 8)] {
        t.resource(&format!("{BASE}{name}"), "image/png", png(w, h, [200, 0, 0, 255]));
    }
    t.resource(
        &format!("{BASE}v.svg"),
        "image/svg+xml",
        "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='25'><rect width='50' height='25' fill='green'/></svg>",
    );
    t.resource(&format!("{BASE}roto.png"), "image/png", "esto no es una imagen");
    t.load(&format!("<!DOCTYPE html><body><div id=c></div>{extra}<script>
        var log = m => console.log(m);
        var ver = (n, i) => {{ i.onload = () => log(n + ' load ' + [i.naturalWidth, i.naturalHeight, i.width, i.height, i.complete]); i.onerror = () => log(n + ' error ' + [i.naturalWidth, i.complete]); return i; }};
        var fin = u => u.slice(u.lastIndexOf('/') + 1);</script>"));
    t
}

/// Ejecuta y deja que todo termine; devuelve lo nuevo de la consola.
fn run(t: &mut Test, js: &str) -> Vec<String> {
    let before = t.logs().len();
    t.js(&format!("{{ {js} }} 0"));
    t.settle();
    t.settle();
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t.logs()[before..].iter().map(|s| s.to_string()).collect()
}

#[test]
fn loose_images_load() {
    let mut t = page("");
    assert_eq!(run(&mut t, "const i = ver('A', new Image()); i.src = 'a.png'; log(i.complete + ' ' + i.naturalWidth)"), ["false 0", "A load 20,10,20,10,true"]);
    assert_eq!(run(&mut t, "const i = ver('B', new Image(7)); i.crossOrigin = 'anonymous'; i.src = 'b.png'"), ["B load 30,15,7,15,true"]);
    assert_eq!(t.host.requests.last().unwrap().1.mode, RequestMode::Cors);
    // Ya en memoria: completa en el acto, y avisa igual.
    assert_eq!(
        run(&mut t, "const i = ver('C', new Image()); i.src = 'a.png'; log(i.complete + ' ' + i.naturalWidth + ' ' + fin(i.currentSrc))"),
        ["true 20 a.png", "C load 20,10,20,10,true"]
    );
    assert_eq!(run(&mut t, "ver('S', new Image()).src = 'v.svg'"), ["S load 50,25,50,25,true"]);
    assert_eq!(run(&mut t, "ver('R', new Image()).src = 'roto.png'; ver('N', new Image()).src = 'no-existe.png'; ver('V', new Image()).src = ''; ver('I', new Image()).src = 'http://['").len(), 4);
    assert!(t.logs().iter().rev().take(4).all(|l| l.ends_with(" error 0,true")), "{:?}", t.logs());
    // Nada de esto esta en el documento ni se pinta.
    assert_eq!(images(&t.paint()), 0);
}

#[test]
fn inserted_and_parsed_images_fire_once() {
    let mut t = page("<img src=a.png onload=\"console.log('analizada')\"><img src=a.png onload=\"console.log('repetida')\">");
    assert_eq!(t.logs(), ["analizada", "repetida"]);
    assert_eq!(
        run(&mut t, "const i = ver('D', document.createElement('img')); i.src = 'b.png'; document.getElementById('c').append(i)"),
        ["D load 30,15,30,15,true"]
    );
    // Insertar la que ya se cargo suelta no repite el aviso ni la peticion.
    let asked = t.host.requests.len();
    assert_eq!(run(&mut t, "const i = new Image(); i.onload = () => { log('suelta'); document.getElementById('c').append(i); }; i.src = 'b.png'"), ["suelta"]);
    assert_eq!(t.host.requests.len(), asked);
    assert_eq!(images(&t.paint()), 4);
}

#[test]
fn changing_the_source_midway_reports_only_the_last() {
    let mut t = page("");
    assert_eq!(
        run(&mut t, "const i = ver('E', new Image()); i.src = 'a.png'; i.src = 'b.png'; i.decode().then(() => log('decodificada ' + i.naturalWidth))"),
        ["E load 30,15,30,15,true", "decodificada 30"]
    );
    // A mitad de la descarga.
    t.js("window.i = ver('F', new Image()); i.src = 'c.png'; window.d = i.decode().then(() => log('no'), e => log(e.name)); 0");
    t.tick(1);
    t.js("i.src = 'b.png'; 0");
    let before = t.logs().len() - t.logs().iter().filter(|l| **l == "EncodingError").count();
    t.settle();
    assert_eq!(t.logs()[before..], ["EncodingError", "F load 30,15,30,15,true"]);
    // Volver a poner la misma vuelve a avisar; quitarla, no.
    assert_eq!(run(&mut t, "i.src = i.src"), ["F load 30,15,30,15,true"]);
    assert_eq!(run(&mut t, "i.removeAttribute('src'); log(i.complete + ' ' + i.naturalWidth + ' [' + i.currentSrc + ']')"), ["true 0 []"]);
}

#[test]
fn the_old_picture_stays_until_the_new_one_arrives() {
    let mut t = page("<img id=x src=a.png>");
    t.js("ver('X', document.getElementById('x')).src = 'b.png'; 0");
    t.tick(1);
    assert_eq!(t.js("const x = document.getElementById('x'); x.complete + ' ' + x.naturalWidth + ' ' + fin(x.currentSrc)"), "false 20 a.png");
    assert_eq!(images(&t.paint()), 1);
    t.settle();
    assert_eq!(t.logs(), ["X load 30,15,30,15,true"]);
}

#[test]
fn data_blob_srcset_and_picture() {
    let mut t = page("");
    let data = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='6'/%3E";
    assert_eq!(run(&mut t, &format!("ver('G', new Image()).src = \"{data}\"")), ["G load 12,6,12,6,true"]);
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"3\"/>";
    assert_eq!(
        run(&mut t, &format!("ver('H', new Image()).src = URL.createObjectURL(new Blob(['{svg}'], {{ type: 'image/svg+xml' }}))")),
        ["H load 9,3,9,3,true"]
    );
    assert_eq!(
        run(&mut t, "const i = ver('J', new Image()); i.onload = () => log(i.naturalWidth + ',' + fin(i.currentSrc)); i.srcset = 'a.png 0.5x, c.png 2x'"),
        ["20,c.png"]
    );
    assert_eq!(
        run(
            &mut t,
            "const p = document.createElement('picture'); p.innerHTML = '<source srcset=b.png><img src=a.png>'; const i = p.lastChild; i.onload = () => log(fin(i.currentSrc)); window.p = p"
        ),
        ["b.png"]
    );
    assert_eq!(run(&mut t, "p.firstChild.srcset = 'c.png'"), ["c.png"]);
    // Quitar o poner un `<source>` vuelve a elegir, tambien dentro del documento.
    assert_eq!(run(&mut t, "document.body.append(p); const s = p.firstChild; s.remove(); window.s = s"), ["a.png"]);
    assert_eq!(run(&mut t, "p.prepend(s)"), ["c.png"]);
    assert_eq!(images(&t.paint()), 1);
}

#[test]
fn detached_markup_loads_but_templates_do_not() {
    let mut t = page("");
    assert_eq!(
        run(&mut t, "const d = document.createElement('div'); d.innerHTML = \"<p><img src=b.png onload='log(1)'>\"; d.firstChild.firstChild.cloneNode()"),
        ["1", "1"]
    );
    let asked = t.host.requests.len();
    assert!(run(&mut t, "const x = document.createElement('template'); x.innerHTML = \"<img src=c.png onload='log(2)'>\"; window.x = x; new DOMParser().parseFromString('<img src=c.png>', 'text/html')").is_empty());
    assert_eq!(t.host.requests.len(), asked);
    assert_eq!(run(&mut t, "document.body.append(x.content.cloneNode(true))"), ["2"]);
}

#[test]
fn decode_settles() {
    let mut t = page("");
    assert_eq!(
        run(&mut t, "for (const s of ['a.png', 'v.svg', 'roto.png', '']) { const i = new Image(); i.src = s; i.decode().then(() => log(s + ' ' + i.naturalWidth), e => log(s + ' ' + e.name)); }").len(),
        4
    );
    let mut got: Vec<&str> = t.logs();
    got.sort_unstable();
    assert_eq!(got, [" EncodingError", "a.png 20", "roto.png EncodingError", "v.svg 50"]);
    assert_eq!(run(&mut t, "const i = new Image(); i.src = 'a.png'; i.decode().then(() => log('ya'))"), ["ya"]);
}

#[test]
fn lazy_images_wait_for_the_document() {
    let mut t = page("<div style='height:9000px'></div><div id=f></div>");
    assert!(
        run(&mut t, "const i = ver('L', new Image()); i.loading = 'lazy'; i.src = 'a.png'; window.i = i; document.getElementById('f').append(i)").is_empty()
    );
    assert_eq!(run(&mut t, "document.getElementById('c').append(i)"), ["L load 20,10,20,10,true"]);
}

#[test]
fn loose_images_survive_while_loading_and_are_freed_after() {
    let mut t = page("");
    t.js("(() => { ver('K', new Image()).src = 'a.png'; })(); 0");
    // Nadie la referencia, pero su carga esta en curso.
    t.page.collect_garbage();
    t.settle();
    assert_eq!(t.logs(), ["K load 20,10,20,10,true"]);
    let count = |t: &Test| t.page.image_count();
    assert_eq!(count(&t), 1);
    t.page.collect_garbage();
    t.tick(1);
    assert_eq!(count(&t), 0, "una imagen suelta abandonada no se queda en memoria");
    // Con referencia, o en un estilo, si.
    run(&mut t, "window.k = new Image(); k.src = 'b.png'; document.body.style.backgroundImage = 'url(c.png)'");
    t.page.collect_garbage();
    t.tick(1);
    assert_eq!(count(&t), 2);
    assert_eq!(t.js("k.naturalWidth + ''"), "30");
    t.js("k = null; 0");
    t.page.collect_garbage();
    t.tick(1);
    assert_eq!(count(&t), 1);
}

/// `<object>` sin complementos ni documentos anidados: si `data` es una imagen (por `type`, por
/// el tipo de una URL `data:` o por la extension) se muestra como un `<img>`; si no, o si falla,
/// su contenido alternativo. Es lo que necesitan los ojos de Acid2.
#[test]
fn object_shows_an_image_or_its_fallback() {
    let mut t = Test::new();
    t.resource(&format!("{BASE}a.png"), "image/png", png(20, 10, [200, 0, 0, 255]));
    t.resource(&format!("{BASE}roto.png"), "image/png", "esto no es una imagen");
    t.load(
        "<!DOCTYPE html><body style='margin:0;font:10px/10px sans-serif'>\
         <object id=u data='data:application/x-unknown,ERROR'><span id=fu>alt</span></object>\
         <object id=h data='a.png' type='text/html'><span id=fh>alt</span></object>\
         <object id=b data='roto.png' type='image/png'><span id=fb>alt</span></object>\
         <object id=i data='a.png' style='display:block'><span id=fi>alt</span></object>\
         <object id=t data='a.png' type='image/png' style='display:block;padding:3px'>alt</object>\
         <object id=d data=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='8' height='4'/>\" style='display:block'>alt</object>",
    );
    for f in ["fu", "fh", "fb"] {
        assert!(t.rect(f)[2] > 0.0, "{f}: se ve el contenido alternativo");
    }
    assert_eq!(t.rect("i")[2..], [20.0, 10.0]);
    let fi = t.id("fi");
    assert!(t.page.node_rect(fi).is_none(), "con imagen, el contenido no se muestra");
    assert_eq!(t.rect("t")[2..], [26.0, 16.0]);
    assert_eq!(t.rect("d")[2..], [8.0, 4.0]);
    assert!(images(&t.paint()) >= 2);
}

/// Regresion (logotipo de BBC News): un `<svg>` sin tamano natural, con `width: auto` y
/// `height: 100%`, dentro de una rejilla de alto fijo toma el alto de su zona y el ancho de su
/// proporcion, como en Chrome; antes ocupaba todo el ancho y desbordaba la fila.
#[test]
fn grid_svg_with_percentage_height_takes_its_area_height() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><body style='margin:0'>\
         <h1 style='display:grid;place-items:center;height:26px;width:300px;margin:0'><svg id=a viewBox='0 0 104 27' style='display:block;width:auto;height:100%'></svg></h1>\
         <div style='display:grid;height:26px;width:300px'><svg id=b viewBox='0 0 104 27' style='display:block;width:auto;height:100%'></svg></div>\
         <div id=c style='display:grid;width:300px'><svg viewBox='0 0 104 27' style='display:block;width:50px;height:100%'></svg></div>",
    );
    for id in ["a", "b"] {
        let r = t.rect(id);
        assert!((r[2] - 100.15).abs() < 0.6 && (r[3] - 26.0).abs() < 0.01, "{id}: {r:?}");
    }
    assert!((t.rect("a")[0] - 99.93).abs() < 0.3, "centrado en su zona de 300px: {:?}", t.rect("a"));
    // Con el alto del contenedor automatico el porcentaje no se resuelve: manda el ancho.
    assert!((t.rect("c")[3] - 13.0).abs() < 0.6, "{:?}", t.rect("c"));
}

/// `max-height` porcentual en una rejilla, como Chrome: un `<svg>` de alto automatico es
/// comprimible (la fila no crece por el y el porcentaje se resuelve contra la zona), pero un
/// `<img>` aporta su alto natural y la fila crece hasta el aunque se salga del contenedor.
#[test]
fn grid_percentage_max_height_compresses_svg_but_not_images() {
    let mut t = Test::new();
    t.resource(&format!("{BASE}a.png"), "image/png", png(80, 40, [200, 0, 0, 255]));
    t.load_as(
        &format!("{BASE}p.html"),
        "text/html; charset=utf-8",
        b"<!DOCTYPE html><body style='margin:0'>\
          <div style='display:grid;height:30px;width:300px'><svg id=s viewBox='0 0 80 40' style='display:block;max-height:50%'></svg></div>\
          <div style='display:grid;height:30px;width:300px'><svg id=w viewBox='0 0 80 40' style='display:block;width:80px;max-height:50%'></svg></div>\
          <div style='display:grid;height:30px;width:300px'><svg id=h viewBox='0 0 80 40' style='display:block;height:40px;max-height:50%'></svg></div>\
          <div style='display:grid;height:30px;width:300px'><svg id=t width=80 height=40 style='display:block;max-height:50%'></svg></div>\
          <div style='display:grid;height:30px;width:300px'><img id=a src=a.png style='max-height:50%'></div>\
          <div style='display:grid;width:300px'><img id=b src=a.png style='max-height:50%'></div>\
          <div style='display:grid;height:30px;width:300px'><img id=f src=a.png style='height:100%'></div>",
    );
    assert_eq!(&t.rect("s")[2..], [30.0, 15.0]);
    assert_eq!(&t.rect("w")[2..], [80.0, 15.0], "ancho fijo: la fila sigue siendo la del contenedor");
    // Con alto fijo (tambien el de los atributos) no es comprimible: fila de 40, la mitad.
    assert_eq!(&t.rect("h")[2..], [40.0, 20.0]);
    assert_eq!(&t.rect("t")[2..], [80.0, 20.0]);
    assert_eq!(&t.rect("a")[2..], [40.0, 20.0], "fila de 40 (alto natural), la mitad");
    assert_eq!(&t.rect("b")[2..], [40.0, 20.0], "rejilla de alto automatico");
    assert_eq!(&t.rect("f")[2..], [80.0, 40.0], "un <img> con alto porcentual tampoco se comprime");
}

/// `width` y `height` de `<svg>` son atributos de presentacion (SVG 2): el CSS que solo cambia
/// el alto deja el ancho del atributo, como en Chrome (iconos con `width=24 height=24` y
/// `height: 1em`). Lo que no es una longitud valida no cuenta.
#[test]
fn svg_size_attributes_are_presentation_hints() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><body style='margin:0;font-size:10px'>\
         <svg id=a width=80 height=40 style='display:block;height:30px'></svg>\
         <svg id=b width=2em height=50% viewBox='0 0 1 1' style='display:block'></svg>\
         <svg id=c width=auto height=-5 viewBox='0 0 2 1' style='display:block;width:60px'></svg>",
    );
    assert_eq!(&t.rect("a")[2..], [80.0, 30.0]);
    assert_eq!(t.rect("b")[2], 20.0);
    assert_eq!(&t.rect("c")[2..], [60.0, 30.0]);
}

/// Una imagen que se ve a dos tamanos a la vez se decodifica para el grande, en cualquier orden,
/// y se queda quieta: antes cada fotograma deshacia la copia del anterior.
#[test]
fn an_image_shown_at_two_sizes_is_sharp_in_both() {
    let big = "<img src=w.png style='width:520px;height:260px;display:block'>";
    let small = "<img src=w.png style='width:64px;height:32px;display:block'>";
    for body in [format!("{big}{small}"), format!("{small}{big}")] {
        let mut t = Test::new();
        t.resource(&format!("{BASE}w.png"), "image/png", png(800, 400, [200, 0, 0, 255]));
        t.load(&format!("<!DOCTYPE html>{body}"));
        t.settle();
        t.settle();
        let list = t.paint();
        let widths: Vec<u32> = list
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Image { image, .. } => Some(list.images[image.0 as usize].width),
                _ => None,
            })
            .collect();
        assert_eq!(widths, [520, 520], "{body}");
        assert!(t.page.idle(), "no queda nada decodificandose: {body}");
    }
}

/// Un SVG que solo dice su proporcion (`viewBox`) llena el sitio que le dejan, pero no aporta
/// ancho a quien se ajusta a su contenido: en un bloque en linea o una celda queda en nada.
/// Medidas de Chrome, con `<img>` y con `<svg>` en la pagina.
#[test]
fn an_svg_with_only_a_ratio_gives_no_width_to_what_fits_its_content() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0;width:300px'><div id=out></div>");
    t.js(r#"const vb = 'viewBox="0 0 200 100"';
        const data = a => 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" ' + a + '/>');
        const img = (a, attrs) => `<img ${attrs} src='${data(a)}'>`;
        const svg = attrs => `<svg ${attrs} ${vb}><rect width="200" height="100"/></svg>`;
        // En bloque, flexible, bloque en linea, celda, columna flexible y rejilla.
        const wraps = [h => h, h => `<div style="display:flex">${h}</div>`, h => `<div style="display:inline-block">${h}</div>`,
            h => `<table style="border-spacing:0"><tr><td style="padding:0">${h}</table>`,
            h => `<div style="display:flex;flex-direction:column;align-items:flex-start">${h}</div>`, h => `<div style="display:grid">${h}</div>`];
        window.boxes = [];
        window.lay = html => wraps.map(w => { const d = document.createElement('div'); d.style.display = 'flow-root';
            d.innerHTML = w(html); out.append(d); return d.querySelector('img, svg'); });
        window.cases = {
            vb: img(vb, ''), 'vb-block': img(vb, 'style="display:block"'), 'vb-full': img('width="100%" height="100%" ' + vb, ''),
            'vb-max-height': img(vb, 'style="max-height:40px"'), 'vb-width': img(vb, 'width=100'), 'vb-height': img(vb, 'style="height:30px"'),
            'vb-percent': img(vb, 'style="width:50%"'), svg: svg(''), 'svg-max-height': svg('style="max-height:40px"'),
            'svg-width': svg('width=100'), 'svg-percent': svg('style="width:50%"'), 'svg-full': svg('width="100%" height="100%"'),
            none: img('', ''), sized: img('width="40" height="20"', ''),
        };
        for (const n in cases) boxes.push([n, lay(cases[n])]);
        0"#);
    t.settle();
    t.settle();
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    let measure = "(b => { const r = b.getBoundingClientRect(); return Math.round(r.width) + 'x' + Math.round(r.height) })";
    let sizes = t.js(&format!("boxes.map(([n, list]) => n + ' ' + list.map({measure}).join(' ')).join('\\n')"));
    let all = |s: &str| [s; 6].join(" ");
    let fit = |s: &str| format!("{s} {s} 0x0 0x0 {s} {s}");
    let expected = [
        ("vb", fit("300x150")),
        ("vb-block", fit("300x150")),
        ("vb-full", fit("300x150")),
        ("vb-max-height", fit("80x40")),
        ("vb-width", all("100x50")),
        ("vb-height", all("60x30")),
        ("vb-percent", all("150x75")),
        ("svg", fit("300x150")),
        ("svg-max-height", fit("80x40")),
        ("svg-width", all("100x50")),
        ("svg-percent", all("150x75")),
        ("svg-full", all("300x150")),
        ("none", all("300x150")),
        ("sized", all("40x20")),
    ];
    for ((name, sizes_expected), line) in expected.iter().zip(sizes.lines()) {
        assert_eq!(line, format!("{name} {sizes_expected}"));
    }
    assert_eq!(sizes.lines().count(), expected.len());
    // Donde hay sitio por otra cosa, lo llena; y suelto o posicionado sigue la misma regla.
    t.js("window.more = ['<table style=\"border-spacing:0;width:100px\"><tr><td style=\"padding:0\">' + cases.vb + '</table>',
          '<div style=\"float:left\">' + cases.vb + '</div>', '<div style=\"position:relative;height:200px\"><div style=\"position:absolute\">' + cases.vb + '</div></div>',
          '<div style=\"width:max-content\">' + cases.svg + '</div>', cases.vb.replace('<img ', '<img align=left '),
          '<div style=\"position:relative;height:200px\">' + cases.vb.replace('<img ', '<img style=\"position:absolute\" ') + '</div>']
          .map(h => { const d = document.createElement('div'); d.style.display = 'flow-root'; d.innerHTML = h; out.append(d); return d.querySelector('img, svg'); }); 0");
    t.settle();
    t.settle();
    assert_eq!(t.js(&format!("more.map({measure}).join(' ')")), "100x50 0x0 0x0 0x0 300x150 300x150");
}
