//! El portapapeles en el motor: Copiar, Cortar y Pegar del usuario con sus eventos, lo que piden
//! los scripts y las imagenes (PNG para la pagina, BGRA para el anfitrion). Todo contra el
//! anfitrion de las pruebas, nunca el portapapeles del usuario.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body style='margin:0;font:20px/30px monospace'>{body}"));
    t
}

fn text(s: &str) -> Clipboard {
    Clipboard { text: Some(s.into()), ..Clipboard::default() }
}

/// Imagen 2x1: un pixel rojo opaco y uno azul a medias (BGRA sin premultiplicar).
fn image() -> ClipboardImage {
    ClipboardImage { width: 2, height: 1, bgra: vec![0, 0, 255, 255, 255, 0, 0, 255] }
}

#[test]
fn copiar_con_un_oyente_escribe_sus_datos() {
    let mut t = page(
        "<p id=p>alfa</p><script>addEventListener('copy', e => { e.clipboardData.setData('text/plain', 'mio'); e.clipboardData.setData('text/html', '<b>mio</b>'); e.preventDefault(); });</script>",
    );
    t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
    t.page.edit(&mut t.host, EditCommand::Copy, 2, None);
    let want = Clipboard { text: Some("mio".into()), html: Some("<b>mio</b>".into()), image: None };
    assert_eq!(t.host.clipboard_writes, [(2, 0, want)]);
}

#[test]
fn copiar_sin_seleccion_tambien_avisa_a_la_pagina() {
    let mut t = page("<p>alfa</p><script>var n = 0; addEventListener('copy', () => n++);</script>");
    t.page.edit(&mut t.host, EditCommand::Copy, 2, None);
    assert_eq!(t.js("n"), "1");
    assert!(t.host.clipboard_writes.is_empty(), "nada que copiar");
}

#[test]
fn cortar_y_pegar_en_un_campo_con_sus_eventos() {
    let mut t = page(
        "<input id=i value=abc><script>var v = []; for (const k of ['cut', 'paste', 'beforeinput', 'input']) i.addEventListener(k, e => v.push(k + ':' + (e.inputType || e.clipboardData.getData('text'))));</script>",
    );
    t.click_on("i");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
    t.page.edit(&mut t.host, EditCommand::Cut, 2, None);
    assert_eq!(t.value("i"), "");
    assert_eq!(t.host.clipboard_writes, [(2, 0, text("abc"))]);
    t.page.edit(&mut t.host, EditCommand::Paste, 3, Some(&text("xy")));
    assert_eq!(t.value("i"), "xy");
    assert_eq!(t.js("v.join()"), "cut:,input:deleteByCut,paste:xy,beforeinput:insertFromPaste,input:insertFromPaste");
}

#[test]
fn un_pegado_cancelado_no_escribe_en_el_campo() {
    let mut t = page(
        "<input id=i><script>var got = []; i.addEventListener('paste', e => { e.preventDefault(); const f = e.clipboardData.files[0]; got = [[...e.clipboardData.types].join(' '), e.clipboardData.getData('text/html'), f.type, f.size > 0]; });</script>",
    );
    t.click_on("i");
    let data = Clipboard { text: Some("t".into()), html: Some("<i>t</i>".into()), image: Some(image()) };
    t.page.edit(&mut t.host, EditCommand::Paste, 1, Some(&data));
    assert_eq!(t.value("i"), "");
    assert_eq!(t.js("got.join('|')"), "text/plain text/html Files|<i>t</i>|image/png|true");
}

#[test]
fn leer_y_volver_a_escribir_una_imagen_conserva_sus_pixeles() {
    let mut t = page(
        "<button id=b>copiar</button><script>var out = ''; b.onclick = async () => { const [item] = await navigator.clipboard.read(); const png = await item.getType('image/png'); out = png.type; await navigator.clipboard.write([new ClipboardItem({'image/png': png})]); out += ' ok'; };</script>",
    );
    t.click_on("b");
    let [(request, true)] = t.host.clipboard_reads[..] else { panic!("{:?}", t.host.clipboard_reads) };
    let read = Clipboard { image: Some(image()), ..Clipboard::default() };
    t.page.clipboard_reply(&mut t.host, request, &ClipboardOutcome::Ok(read.clone()));
    let [(0, write, ref data)] = t.host.clipboard_writes[..] else { panic!("{:?}", t.host.clipboard_writes) };
    assert_eq!(data, &read);
    t.page.clipboard_reply(&mut t.host, write, &ClipboardOutcome::Ok(Clipboard::default()));
    assert_eq!(t.js("out"), "image/png ok");
}

#[test]
fn una_imagen_que_no_es_png_no_se_escribe() {
    let mut t = page(
        "<button id=b>x</button><script>var out = ''; b.onclick = () => navigator.clipboard.write([new ClipboardItem({'image/png': new Blob(['no es png'], {type: 'image/png'})})]).then(() => out = 'ok', e => out = e.name);</script>",
    );
    t.click_on("b");
    assert!(t.host.clipboard_writes.is_empty());
    assert_eq!(t.js("out"), "DataError");
}

#[test]
fn exec_command_copy_desde_una_pulsacion() {
    let mut t = page(
        "<button id=b>copiar</button><div id=d>contenido</div><script>var ok; b.onclick = () => { getSelection().selectAllChildren(d); ok = document.execCommand('copy'); };</script>",
    );
    t.click_on("b");
    assert_eq!(t.js("ok"), "true");
    assert_eq!(t.host.clipboard_writes, [(0, 0, text("contenido"))]);
}

#[test]
fn el_estado_del_formato_sale_del_estilo_calculado() {
    let mut t = page("<div id=e contenteditable><h1 id=h>titulo</h1></div><script></script>");
    let r = t.js(
        "getSelection().setBaseAndExtent(h.firstChild, 0, h.firstChild, 6);
         var a = [document.queryCommandState('bold'), document.queryCommandValue('fontSize')];
         document.execCommand('bold'); a.push(document.queryCommandState('bold'), getComputedStyle(h.querySelector('span')).fontWeight);
         getSelection().setBaseAndExtent(h, 0, h, 0); document.execCommand('justifyRight'); a.push(document.queryCommandState('justifyRight'), document.queryCommandState('justifyLeft'));
         a.join()",
    );
    assert_eq!(r, "true,6,false,400,true,false");
}

/// Seleccionar una tabla escrita con sangrado: los espacios entre sus filas tienen caja pero no
/// llegan a ninguna linea, y no hay nada que resaltar en ellos.
#[test]
fn selecting_an_indented_table_paints() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><p>a</p><table>
           <tr>
             <td id=c>uno</td>
             <td>dos</td>
           </tr>
         </table><p>b</p>",
    );
    t.tick(10).paint();
    t.js("getSelection().selectAllChildren(document.body); ''");
    t.tick(10).paint();
    let gap = "const r = document.createRange(), s = c.parentNode.firstChild; r.setStart(s, 0); r.setEnd(s, 1); r.getClientRects().length + ',' + getSelection().toString().includes('uno')";
    assert_eq!(t.js(gap), "0,true");
}

/// Con `require-trusted-types-for`, sanear el `text/html` del portapapeles no es un sumidero de la
/// pagina: se lee igual.
#[test]
fn con_trusted_types_se_lee_el_html_del_portapapeles() {
    let mut t = page(
        "<meta http-equiv=Content-Security-Policy content=\"require-trusted-types-for 'script'\"><button id=b>leer</button><script>var out = ''; b.onclick = async () => { const [item] = await navigator.clipboard.read(); out = await (await item.getType('text/html')).text(); };</script>",
    );
    t.click_on("b");
    let [(request, true)] = t.host.clipboard_reads[..] else { panic!("{:?}", t.host.clipboard_reads) };
    let read = Clipboard { html: Some("<i onclick=x()>t</i>".into()), ..Clipboard::default() };
    t.page.clipboard_reply(&mut t.host, request, &ClipboardOutcome::Ok(read));
    t.settle();
    let out = t.js("out");
    assert!(out.contains("<i>t</i>"), "{out}");
}
