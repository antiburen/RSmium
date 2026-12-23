//! Formularios nativos: edicion, casillas, listas, validacion y envio.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;
use rsm_gfx::Color;

const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false, meta: false };
const SHIFT: Modifiers = Modifiers { ctrl: false, shift: true, alt: false, meta: false };

#[test]
fn typing_editing_and_undo() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><input id=i value='hola' maxlength=12><p>x</p>");
    t.click_on("i");
    assert_eq!(t.host.text_input.last(), Some(&true));
    t.key(Key::End).text(" mundo").text("\u{8}");
    assert_eq!(t.value("i"), "hola mundo");
    t.text(" y mucho mas");
    assert_eq!(t.value("i"), "hola mundo y", "maxlength");
    t.key(Key::Backspace).key_with(Key::Backspace, CTRL);
    assert_eq!(t.value("i"), "hola ");
    t.key(Key::Home).key_with(Key::Right, SHIFT).key_with(Key::Right, SHIFT).text("HO");
    assert_eq!(t.value("i"), "HOla ");
    t.page.edit(&mut t.host, EditCommand::Undo, 1, None);
    assert_eq!(t.value("i"), "hola ");
    t.page.edit(&mut t.host, EditCommand::Redo, 2, None);
    assert_eq!(t.value("i"), "HOla ");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 3, None);
    t.page.edit(&mut t.host, EditCommand::Cut, 4, None);
    assert_eq!((t.value("i").as_str(), t.host.clipboard.last().map(String::as_str)), ("", Some("HOla ")));
    let pasted = Clipboard { text: Some("pega\ndo".into()), ..Clipboard::default() };
    t.page.edit(&mut t.host, EditCommand::Paste, 5, Some(&pasted));
    assert_eq!(t.value("i"), "pega do");
    // Al salir del campo, el anfitrion deja de ofrecer el IME.
    t.click(700, 500);
    assert_eq!(t.host.text_input.last(), Some(&false));
    t.text("no va a ningun sitio");
    assert_eq!(t.value("i"), "pega do");
}

#[test]
fn ime_composition() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><input id=i>");
    t.click_on("i");
    t.input(InputEvent::ImePreedit { text: "ni".into(), cursor: Some(2) });
    t.input(InputEvent::ImePreedit { text: "に".into(), cursor: None });
    assert_eq!(t.value("i"), "に");
    t.input(InputEvent::ImeCommit("日".into()));
    t.input(InputEvent::ImeEnd);
    assert_eq!(t.value("i"), "日");
    t.input(InputEvent::ImePreedit { text: "x".into(), cursor: None });
    t.input(InputEvent::ImeEnd);
    assert_eq!(t.value("i"), "日");
}

#[test]
fn textarea_lines_and_password() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><textarea id=a rows=3 cols=20>uno\ndos</textarea><input id=p type=password value=secreto>");
    t.click_on("a");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
    t.key(Key::Right).key(Key::Enter).text("tres").key(Key::Up).key(Key::Home).text(">");
    assert_eq!(t.value("a"), "uno\n>dos\ntres");
    // Una contrasena no se copia ni aparece en el menu contextual.
    t.click_on("p");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 2, None);
    t.page.edit(&mut t.host, EditCommand::Copy, 3, None);
    assert!(t.host.clipboard.is_empty());
    let list = t.paint();
    assert!(glyph_runs(&list) >= 4);
}

#[test]
fn checkboxes_radios_labels_and_checked_styles() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><style>:checked+span{color:red}</style>
         <label id=l><input id=c type=checkbox><span id=cs>casilla</span></label>
         <input id=r1 type=radio name=g checked><span id=s1>a</span><input id=r2 type=radio name=g><span id=s2>b</span>
         <label id=l2 for=r1>etiqueta de a</label><input id=d type=checkbox disabled>",
    );
    assert_eq!(t.style("cs", "color"), "rgb(0, 0, 0)");
    t.click_on("cs");
    assert_eq!(t.style("cs", "color"), "rgb(255, 0, 0)");
    t.click_on("c");
    assert_eq!(t.style("cs", "color"), "rgb(0, 0, 0)");
    t.click_on("r2");
    assert_eq!((t.style("s1", "color").as_str(), t.style("s2", "color").as_str()), ("rgb(0, 0, 0)", "rgb(255, 0, 0)"));
    t.click_on("l2");
    assert_eq!(t.style("s1", "color"), "rgb(255, 0, 0)");
    // Con el teclado: espacio marca y las flechas recorren el grupo.
    t.click_on("c").key(Key::Space);
    assert_eq!(t.style("cs", "color"), "rgb(0, 0, 0)");
    t.click_on("r1").key(Key::Right);
    assert_eq!(t.style("s2", "color"), "rgb(255, 0, 0)");
    t.click_on("d");
    assert!(t.host.navigations.is_empty());
}

#[test]
fn select_popup_and_keyboard() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0'><form action=/s><select id=s name=s><option value=1>uno<option value=2>dos<option value=3 disabled>tres<option value=4>cuatro</select><button id=b>ir</button></form>");
    let before = t.paint().items.len();
    t.click_on("s");
    assert!(t.paint().items.len() > before + 4, "la lista se dibuja");
    let r = t.rect("s");
    // Segunda fila de la lista desplegada bajo el control.
    let row = (r[1] + r[3] + 1.0 + 28.0) as i32;
    t.move_to(10, row).click(10, row);
    assert_eq!(t.paint().items.len(), before);
    t.click_on("b");
    assert_eq!(t.host.navigations.last().unwrap().url, "https://example.test/s?s=2");
    // Las flechas saltan la opcion desactivada.
    t.click_on("s").key(Key::Escape).key(Key::Down);
    t.click_on("b");
    assert_eq!(t.host.navigations.last().unwrap().url, "https://example.test/s?s=4");
}

#[test]
fn submission_get_post_and_implicit() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><form id=f action='/buscar?viejo=1'><input id=q name=q value='a b'><input type=hidden name=h value='x&y'></form>
         <form method=post action=/post enctype=multipart/form-data target=_blank><input name=n value=v><input id=p type=submit name=go value=Enviar formnovalidate></form>
         <form method=post action=/url><textarea name=t>l1\nl2</textarea><button id=u name=b value=1>ok</button></form>",
    );
    // Intro en el unico campo de texto envia el formulario.
    t.click_on("q").key(Key::Enter);
    let n = t.host.navigations.last().unwrap();
    assert_eq!(
        (n.url.as_str(), n.method, n.body.is_none(), n.disposition),
        ("https://example.test/buscar?q=a+b&h=x%26y", "GET", true, Disposition::CurrentTab)
    );
    t.click_on("p");
    let n = t.host.navigations.last().unwrap();
    let body = String::from_utf8(n.body.clone().unwrap()).unwrap();
    let ct = n.content_type.clone().unwrap();
    let boundary = ct.strip_prefix("multipart/form-data; boundary=").unwrap();
    assert!(boundary.len() > 30 && body.ends_with(&format!("--{boundary}--\r\n")));
    assert!(body.contains("name=\"n\"\r\n\r\nv\r\n") && body.contains("name=\"go\"\r\n\r\nEnviar\r\n"));
    assert_eq!((n.method, n.disposition, n.url.as_str()), ("POST", Disposition::ForegroundTab, "https://example.test/post"));
    t.click_on("u");
    let n = t.host.navigations.last().unwrap();
    assert_eq!(n.body.as_deref(), Some(&b"t=l1%0D%0Al2&b=1"[..]));
    assert_eq!(n.content_type.as_deref(), Some("application/x-www-form-urlencoded"));
}

#[test]
fn validation_blocks_submission_and_styles_follow() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>:invalid{color:red} input:valid{color:green}</style><form action=/ok><input id=a name=a required><input id=e name=e type=email value=mal><button id=b>ir</button></form>");
    assert_eq!(t.style("a", "color"), "rgb(255, 0, 0)");
    let before = t.paint().items.len();
    t.click_on("b");
    assert!(t.host.navigations.is_empty());
    // El primer campo invalido recibe el foco y un aviso.
    assert!(t.paint().items.len() > before);
    t.text("algo");
    assert_eq!(t.style("a", "color"), "rgb(0, 128, 0)");
    t.click_on("b");
    assert!(t.host.navigations.is_empty());
    t.text("a@b.es");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
    t.text("a@b.es");
    t.click_on("b");
    assert_eq!(t.host.navigations.last().unwrap().url, "https://example.test/ok?a=algo&e=a%40b.es");
}

#[test]
fn reset_and_details() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><form><input id=i value=uno><input id=c type=checkbox checked><input id=r type=reset></form><details id=d><summary id=s>mas</summary><p id=p>oculto</p></details>");
    t.click_on("i").text("X").click_on("c");
    assert_eq!(t.value("i"), "unoX");
    t.click_on("r");
    assert_eq!(t.value("i"), "uno");
    assert!(t.page.node_rect(t.id("p")).is_none());
    t.click_on("s");
    assert!(t.rect("p")[3] > 0.0);
    t.key(Key::Enter);
    assert!(t.page.node_rect(t.id("p")).is_none());
}

/// Como Chrome: en una cuadricula los campos ocupan su celda (no su tamano propio, que se
/// saldria de ella); una imagen lo conserva.
#[test]
fn fields_fill_their_grid_area() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><style>body{margin:0}.g{display:grid;width:300px;grid-template-rows:100px}input{min-width:50px}</style>\
         <div class=g><input id=a></div><div class=g><select id=b><option>x</option></select></div>\
         <div class=g><textarea id=c></textarea></div><div class=g><input id=d type=number></div>\
         <div class=g><input id=e type=image width=20 height=20></div><div class=g><input id=f style='justify-self:start'></div>\
         <div style='display:grid;width:264px;grid-template-columns:1fr 1fr;gap:4px'><input id=g><input id=h type=number></div>",
    );
    let size = |t: &mut Test, id: &str| (t.rect(id)[2], t.rect(id)[3]);
    for id in ["a", "b", "c", "d"] {
        assert_eq!(size(&mut t, id), (300.0, 100.0), "{id}");
    }
    assert_eq!(size(&mut t, "e"), (50.0, 20.0), "con su min-width");
    assert!(t.rect("f")[2] < 300.0, "con justify-self: start, su tamano");
    assert_eq!((size(&mut t, "g").0, size(&mut t, "h").0, t.rect("h")[0]), (130.0, 130.0, 134.0));
}

/// Como Chrome: el ancho propio de `meter` es la mitad que el de `progress`.
#[test]
fn meter_and_progress_natural_sizes() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>body{font-size:16px}meter,progress{font-size:20px}</style><meter id=m></meter><progress id=p></progress>");
    let (m, p) = (t.rect("m"), t.rect("p"));
    assert_eq!(([m[2], m[3]], [p[2], p[3]]), ([100.0, 20.0], [200.0, 20.0]));
}

/// Como Chrome: la casilla y el boton de radio sin aspecto nativo son cajas corrientes, con sus
/// `::before` y `::after`, apoyadas en la linea por su borde de abajo, y sin contenido no miden
/// nada.
#[test]
fn unstyled_toggles_have_pseudo_elements() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body{margin:0;font:16px/20px Arial}div{height:50px}\
         .n{appearance:none;border:1px solid #000;width:44px;height:24px;margin:0;position:relative}\
         .n::before{content:'';position:absolute;left:22px;top:2px;width:20px;height:20px;background:#0a0}\
         .r::before{display:none}.r::after{content:'';display:block;width:10px;height:10px;background:#00c}</style>\
         <div>a <input type=checkbox id=c class=n> b</div><div>a <input type=radio id=r class='n r'> b</div>\
         <div>a <input type=checkbox id=e style='appearance:none;width:auto;height:auto;margin:0;border:1px solid'> b</div>\
         <div>a <input type=checkbox id=k> b</div>",
    );
    assert_eq!(t.rect("c")[1..], [0.0, 44.0, 24.0]);
    assert_eq!(t.rect("r")[1..], [50.0, 44.0, 24.0]);
    assert_eq!(t.rect("e")[2..], [2.0, 2.0]);
    assert_eq!(t.rect("k")[2..], [13.0, 13.0]);
    let list = t.paint();
    assert_eq!(fills(&list, Color::rgb(0, 170, 0)).len(), 1, "el ::before de la casilla");
    assert_eq!(fills(&list, Color::rgb(0, 0, 204)).len(), 1, "el ::after del boton de radio");
    // Marcada o no, sigue igual de viva.
    t.click_on("c");
    assert_eq!(t.js("c.checked"), "true");
    assert_eq!(fills(&t.paint(), Color::rgb(0, 170, 0)).len(), 1);
}

/// Como Chrome: un desplegable sin aspecto nativo no lleva flecha ni su hueco.
#[test]
fn unstyled_select_has_no_arrow() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><style>body{margin:0}select{display:block;margin:0}.n{appearance:none}\
         .p{padding:6px 20px 6px 8px;border:1px solid #000}.h{line-height:30px}</style>\
         <select id=a><option>uno<option>el segundo</select><select id=n class=n><option>uno<option>el segundo</select>\
         <select id=p class='p'><option>uno<option>el segundo</select><select id=q class='n p'><option>uno<option>el segundo</select>\
         <select id=h class=h><option>uno<option>el segundo</select><select id=i class='n h'><option>uno<option>el segundo</select>\
         <select id=w class='n p' style='width:240px;background:#fff'><option>uno</select>",
    );
    let size = |t: &mut Test, id: &str| (t.rect(id)[2], t.rect(id)[3]);
    let (aw, ah) = size(&mut t, "a");
    assert_eq!(size(&mut t, "n"), (aw - 20.0, ah - 2.0));
    assert_eq!(size(&mut t, "p"), (aw + 28.0, ah + 12.0));
    assert_eq!(size(&mut t, "q"), (aw + 8.0, ah + 10.0));
    // La altura de linea solo manda sin aspecto nativo.
    assert_eq!((size(&mut t, "h").1, size(&mut t, "i").1), (ah, 32.0));
    let [x, y, w, h] = t.rect("w");
    let px = raster(&t.paint(), 300, (y + h) as u32);
    let ink = (y as u32 + 2..(y + h) as u32 - 2)
        .flat_map(|y| ((x + w) as u32 - 30..(x + w) as u32 - 2).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&px, 300, x, y) != (255, 255, 255))
        .count();
    assert_eq!(ink, 0, "no hay flecha");
}

/// Como Chrome: los campos de texto miden su contenido con `width`, y el de busqueda (y todos en
/// modo quirks) su caja de borde.
#[test]
fn text_fields_are_content_boxes() {
    let body = "<style>body{margin:0}input,textarea{display:block;width:200px;padding:10px}</style>\
                <input id=a><input id=t type=text><input id=e type=email><input id=p type=password><input id=n type=number>\
                <input id=s type=search><textarea id=m></textarea><input id=b type=submit><input id=c type=checkbox>";
    // El area de texto lleva 1 px de borde y los campos 2.
    for (doctype, field, area) in [("<!DOCTYPE html>", 224.0, 222.0), ("", 200.0, 200.0)] {
        let mut t = Test::new();
        t.load(&format!("{doctype}{body}"));
        assert_eq!(t.rect("m")[2], area, "{doctype}");
        for id in ["a", "t", "e", "p", "n"] {
            assert_eq!(t.rect(id)[2], field, "{id} {doctype}");
        }
        for id in ["s", "b", "c"] {
            assert_eq!(t.rect(id)[2], 200.0, "{id} {doctype}");
        }
    }
}

/// Como Chrome: cerrado, un `<details>` tampoco muestra el texto suelto.
#[test]
fn closed_details_hide_bare_text() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0;font:16px/20px Arial'>\
         <details id=a><summary>s</summary>texto</details><details id=b>antes<summary>s</summary>y <b>despues</b></details>",
    );
    assert_eq!((t.rect("a")[3], t.rect("b")[3]), (20.0, 20.0));
    assert_eq!(t.js("a.innerText + '|' + b.innerText + '|' + a.textContent"), "s|s|stexto");
    // Abrir y volver a cerrar los muestra y los oculta.
    t.js("a.open = true");
    assert_eq!(t.rect("a")[3], 40.0);
    t.js("a.open = false");
    assert_eq!(t.rect("a")[3], 20.0);
}

/// Como Chrome: un campo de texto mide veinte veces lo que avanza la `x` de su letra (redondeado en
/// las fuentes con anchos por pixel) mas lo que le saca su caracter mas ancho; el area de texto
/// lleva un borde de 1 px.
#[test]
fn text_field_default_sizes() {
    let mut t = Test::new();
    t.load(
        "<!DOCTYPE html><style>input{padding:0;border:0;display:block}</style>\
         <input id=a style='font:10px Arial'><input id=b style='font:16px Arial'><input id=c style='font:32px Arial'>\
         <input id=d><textarea id=m></textarea>",
    );
    let widths: Vec<f32> = ["a", "b", "c"].iter().map(|id| t.rect(id)[2]).collect();
    assert_eq!(widths, [122.0, 195.0, 389.0]);
    assert_eq!((t.rect("d")[2], &t.rect("m")[2..]), (169.0, &[168.0, 36.0][..]));
    // El texto de al lado queda a la altura del borde de abajo del area.
    t.load("<!DOCTYPE html><body style='margin:0;font:16px/20px Arial'><span id=l>x</span><textarea></textarea>");
    assert!(t.rect("l")[1] > 18.0, "{:?}", t.rect("l"));
}

/// Como Chrome: un boton `<input>` sin texto conserva su linea, y sin `value` los de envio y
/// restablecimiento ponen el suyo en el idioma del navegador.
#[test]
fn input_button_labels() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><input type=button id=a><input type=submit id=b><input type=reset id=c><input type=submit value='' id=d>");
    // Como los da Chrome, en pixeles enteros.
    let size = |t: &mut Test, id: &str| (t.rect(id)[2].round(), t.rect(id)[3]);
    assert_eq!([size(&mut t, "a"), size(&mut t, "d")], [(16.0, 21.0); 2]);
    assert_eq!([size(&mut t, "b"), size(&mut t, "c")], [(54.0, 21.0), (87.0, 21.0)], "Enviar y Restablecer");
}

/// Como Chrome: un `<details>` sin `<summary>` lleva el del navegador, que lo abre y lo cierra, y el
/// de la pagina va arriba aunque no sea su primer hijo.
#[test]
fn details_summary_is_always_there_and_first() {
    for scripted in [false, true] {
        let mut t = if scripted { Test::scripted() } else { Test::new() };
        t.load(
            "<!DOCTYPE html><body style='margin:0;font:16px/20px Arial'><details id=a>solo texto</details>\
             <details id=b open>antes<summary id=s>s</summary>despues</details>",
        );
        assert_eq!((t.rect("a")[3], t.rect("s")[1], t.rect("b")[3]), (20.0, 20.0, 40.0), "{scripted}");
        t.click(20, 10);
        assert_eq!(t.rect("a")[3], 40.0, "se abre: {scripted}");
        // El texto ya a la vista no es el `<summary>`: no cierra.
        t.click(20, 30);
        assert_eq!(t.rect("a")[3], 40.0, "{scripted}");
        t.click(20, 10);
        assert_eq!(t.rect("a")[3], 20.0, "se cierra: {scripted}");
    }
}

/// Sin scripts tambien: un formulario GET sin campos navega a la URL con `?`, como Chrome 159.
#[test]
fn a_get_form_without_fields_keeps_the_question_mark() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0'><form action='/destino?a=1'><button id=b>ir</button></form>");
    t.click_on("b");
    assert_eq!(t.host.navigations.last().unwrap().url, "https://example.test/destino?");
}

/// El `<summary>` del navegador se alcanza con Tab (o con un clic) y se abre y cierra con Intro y
/// Espacio.
#[test]
fn default_summary_works_with_the_keyboard() {
    for scripted in [false, true] {
        let mut t = if scripted { Test::scripted() } else { Test::new() };
        t.load(
            "<!DOCTYPE html><body style='margin:0;font:16px/20px Arial'><a href=#x>x</a>\
             <details id=a style='margin-top:10px'>texto<br>mas</details><a href=#y id=y>y</a>",
        );
        let h = |t: &mut Test| t.rect("a")[3];
        t.key(Key::Tab).key(Key::Tab).key(Key::Enter);
        assert_eq!(h(&mut t), 60.0, "Intro abre: {scripted}");
        t.key(Key::Space);
        assert_eq!(h(&mut t), 20.0, "Espacio cierra: {scripted}");
        // El contenido no se enfoca: detras del `<summary>` va el enlace, y antes de este, el.
        t.key(Key::Enter).key(Key::Tab).key_with(Key::Tab, SHIFT).key(Key::Enter);
        assert_eq!(h(&mut t), 20.0, "{scripted}");
        // Un clic lo enfoca; uno en el contenido, no.
        t.click(20, 40);
        t.key(Key::Enter);
        assert_eq!(h(&mut t), 20.0, "{scripted}");
        t.key(Key::Enter).click(20, 75);
        t.key(Key::Enter);
        assert_eq!(h(&mut t), 60.0, "{scripted}");
    }
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><details id=a>texto</details><script>\
         a.onclick = e => { console.log(e.target.id, document.activeElement.id); e.preventDefault(); };</script>",
    );
    t.key(Key::Tab).key(Key::Enter);
    assert_eq!(t.js("a.open"), "false");
    assert_eq!(t.logs(), ["a a"]);
}
