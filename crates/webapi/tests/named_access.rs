//! `document[nombre]` (formularios, imagenes, objetos, `<embed>` y marcos) como en Chrome 159.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn document_names_forms_images_objects_embeds_and_frames() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const set = h => { document.body.innerHTML = h; };
        const ids = c => Array.from(c, e => e.id).join();
        set('<form name=f id=fid></form><img name=i id=iid><img id=soloid><img id=vacio name=""><embed name=em id=emid><object id=ob></object>'
            + '<iframe name=fr id=frid></iframe><input name=inp id=inpid><a name=an></a><div name=dv id=dvid></div>');
        eq([document.f, document.i, document.iid, document.em, document.ob].map(e => e.id).join(), 'fid,iid,iid,emid,ob');
        eq(document.fr, document.getElementById('frid').contentWindow);
        for (const n of ['fid', 'soloid', 'vacio', 'emid', 'frid', 'inp', 'inpid', 'an', 'dv', 'dvid', '']) eq(document[n], undefined, n);
        eq('f' in document, true);
        eq(document.hasOwnProperty('f'), true);
        const d = Object.getOwnPropertyDescriptor(document, 'f');
        eq([d.value === document.f, d.writable, d.enumerable, d.configurable].join(), 'true,true,true,true');
        // Como en Chrome, de un elemento va antes su `id` que su `name`.
        eq(Object.keys(document).join(), 'f,iid,i,em,ob,fr');
        // Varios: una coleccion viva, la misma en cada acceso.
        set('<form name=d id=d1></form><img name=d id=d2><div id=d></div>');
        const c = document.d;
        eq(Object.prototype.toString.call(c), '[object HTMLCollection]');
        eq([ids(c), c === document.d].join(), 'd1,d2,true');
        document.body.insertAdjacentHTML('afterbegin', '<form name=d id=d0></form>');
        eq(ids(c), 'd0,d1,d2');
        // Lo que se pone, cambia de nombre o se quita.
        set('');
        const img = document.createElement('img');
        img.name = 'din';
        eq(document.din, undefined);
        document.body.append(img);
        eq(document.din, img);
        img.name = 'otro';
        eq([document.din, document.otro === img].join(), ',true');
        img.id = 'porid';
        eq(document.porid, img);
        img.remove();
        eq([document.otro, document.porid, 'otro' in document].join(), ',,false');
        // Ni en una sombra ni en una plantilla.
        set('<div id=h></div><template><form name=plantilla></form></template>');
        document.getElementById('h').attachShadow({ mode: 'open' }).innerHTML = '<form name=sombra></form>';
        eq([document.plantilla, document.sombra].join(), ',');
        // Los documentos sin ventana no nombran nada.
        const otro = document.implementation.createHTMLDocument('');
        otro.body.innerHTML = '<form name=q></form>';
        eq([otro.q, new DOMParser().parseFromString('<form name=q></form>', 'text/html').q, document.q].join(), ',,');
        // Escribir, redefinir o borrar no cambia lo que se lee, y no deja nada debajo.
        set('<form name=w id=wid></form>');
        const w = document.w;
        document.w = 1;
        (function () { 'use strict'; document.w = 2; })();
        Object.defineProperty(document, 'w', { value: 3, configurable: true });
        eq([document.w === w, delete document.w, document.w === w].join(), 'true,true,true');
        set('');
        eq(document.w, undefined);
        // Tener nombres no impide congelarlo.
        Object.freeze(document);
        eq(Object.isFrozen(document), true);
        "#,
    );
}

/// Un nombre tapa lo que `document` hereda (`[LegacyOverrideBuiltIns]`), tambien donde ya se habia
/// leido; `location` no. Lo que se lee por el prototipo sigue siendo lo de verdad.
#[test]
fn a_name_covers_what_document_inherits_also_where_it_was_already_read() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><html><head><title>t</title></head><body><img name=referrer id=ya><p>uno</p></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/p".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        // El que estaba en la pagina antes de cualquier guion.
        eq(document.referrer.id, 'ya');
        const real = name => Object.getOwnPropertyDescriptor(Document.prototype, name).get.call(document);
        const body = real('body');
        const readers = {
            body: () => document.body, title: () => document.title, cookie: () => document.cookie,
            defaultView: () => document.defaultView, createElement: () => document.createElement,
            getElementById: () => document.getElementById, hasOwnProperty: () => document.hasOwnProperty,
        };
        for (const [name, read] of Object.entries(readers)) {
            let before;
            for (let i = 0; i < 100; i++) before = read();
            const form = Document.prototype.createElement.call(document, 'form');
            form.name = name;
            body.append(form);
            for (let i = 0; i < 3; i++) eq(read(), form, name);
            form.remove();
            eq(read(), before, name + ' despues');
            body.append(form);
            eq(read(), form, name + ' otra vez');
            form.remove();
        }
        // Lo que se habia leido sin estar, y el nombre aparece despues.
        const miss = () => document.luego;
        for (let i = 0; i < 100; i++) eq(miss(), undefined);
        body.insertAdjacentHTML('beforeend', '<form name=luego id=fl></form>');
        eq(miss().id, 'fl');
        // Escribir en un nombre tapado no llama al escritor heredado.
        body.insertAdjacentHTML('beforeend', '<img name=title id=it>');
        document.title = 'nuevo';
        eq(real('title'), 't');
        eq(document.title.id, 'it');
        // Lo que la pagina habia puesto en `document` tambien se tapa mientras el elemento esta, y
        // uno suelto no toca nada. (Chrome ademas lo borra al poner el elemento.)
        document.mio = 'antes';
        for (let i = 0; i < 100; i++) eq(document.mio, 'antes');
        Document.prototype.createElement.call(document, 'form').name = 'mio';
        for (let i = 0; i < 3; i++) eq(document.mio, 'antes', 'suelto');
        body.insertAdjacentHTML('beforeend', '<form name=mio id=fm></form>');
        for (let i = 0; i < 3; i++) eq(document.mio.id, 'fm');
        document.getElementById('fm').remove();
        eq(document.mio, 'antes');
        const url = document.location.href;
        body.insertAdjacentHTML('beforeend', '<img name=location><form name=location></form>');
        eq(document.location.href, url);
        "#,
    );
}

/// Una pagina que no para de estrenar nombres no los acumula: pasados unos miles, los de elementos
/// que ya se recogieron (o que se renombraron) se olvidan.
#[test]
fn names_of_elements_long_gone_do_not_pile_up() {
    let (mut w, _) = window();
    js(&mut w, "document.body.innerHTML = '<form name=queda id=q></form>'; var suelto = document.createElement('img'); suelto.name = 'suelto'; var n = 0;");
    let names = |w: &mut rsm_webapi::Window| {
        js(w, "0");
        let rt = w.runtime();
        let global = rt.global_object();
        let document = rt.get_property(global, "document").unwrap();
        rt.named_len(document)
    };
    let nodes = w.node_count();
    for _ in 0..20 {
        check(
            &mut w,
            "for (let i = 0; i < 5000; i++, n++) { const f = document.createElement('img'); f.name = 'u' + n; document.body.append(f); f.remove(); }",
        );
        w.collect_garbage();
    }
    assert!(w.node_count() < nodes + 100, "sin recoger: {}", w.node_count());
    let left = names(&mut w);
    assert!(left <= 4200, "quedan {left} de 100000 recogidos");
    check(&mut w, "const r = document.createElement('img'); for (let i = 0; i < 100000; i++) r.name = 'r' + i;");
    let left = names(&mut w);
    assert!(left <= 4200, "quedan {left} tras renombrar");
    // Los que siguen teniendo elemento, tambien suelto, y los que vuelven.
    check(
        &mut w,
        r#"
        eq(document.queda.id, 'q');
        document.body.append(suelto);
        eq(document.suelto, suelto);
        for (const name of ['u0', 'u99999', 'r5']) {
            eq(document[name], undefined, name);
            const f = document.createElement('img');
            f.name = name;
            document.body.append(f);
            eq(document[name], f, name);
        }
        "#,
    );
}

/// Los guiones internos no leen `document.x` por los nombres: seleccionar todo coge el `<body>`
/// de verdad aunque la pagina tenga un `<img name=body>`.
#[test]
fn select_all_takes_the_real_body_despite_an_image_named_body() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<p>texto</p><img name=body><img name=documentElement>';
        const real = Object.getOwnPropertyDescriptor(Document.prototype, 'body').get.call(document);
        document.execCommand('selectAll');
        eq([getSelection().anchorNode === real, getSelection().toString()].join(), 'true,texto');
        "#,
    );
}
