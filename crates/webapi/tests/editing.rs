//! `document.execCommand` y `queryCommand*` sobre `contenteditable` y campos de texto.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

/// Ventana con un editable `e` y los ayudantes `sel(nodo, a, b)`, `run(orden, valor)` y
/// `limpio()`; los `input` quedan en `inputs`.
fn editor(body: &str) -> (Window, std::rc::Rc<Shared>) {
    let html = format!("<!DOCTYPE html><div id=e contenteditable>{body}</div>");
    let (mut w, sh) = window_with(&html, WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    js(
        &mut w,
        r#"var e = document.getElementById('e'), inputs = [], antes = 0;
        e.addEventListener('input', ev => inputs.push([ev.constructor.name, ev.isTrusted, ev.inputType, ev.data].join(':')));
        e.addEventListener('beforeinput', () => antes++);
        var sel = (n, a, b) => getSelection().setBaseAndExtent(n, a, n, b === undefined ? a : b);
        var run = (c, v) => document.execCommand(c, false, v);"#,
    );
    (w, sh)
}

fn click(w: &mut Window) {
    let data = MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() };
    w.dispatch_event(None, TrustedEvent::Mouse { kind: "click".into(), data });
}

#[test]
fn insertar_y_borrar_texto() {
    let (mut w, _) = editor("hola");
    check(
        &mut w,
        r#"
        sel(e.firstChild, 4);
        eq(run('insertText', ' mundo'), true); eq(e.innerHTML, 'hola mundo');
        eq(run('delete'), true); eq(e.innerHTML, 'hola mund');
        sel(e.firstChild, 0); eq(run('forwardDelete'), true); eq(e.innerHTML, 'ola mund');
        sel(e.firstChild, 0, 4); run('delete'); eq(e.innerHTML, 'mund');
        eq(getSelection().anchorOffset, 0);
        eq(inputs.join(), 'InputEvent:true:insertText: mundo,InputEvent:true:deleteContentBackward:,InputEvent:true:deleteContentForward:,InputEvent:true:deleteContentBackward:');
        eq(antes, 0, 'sin beforeinput, como Chrome');
        "#,
    );
}

#[test]
fn formato_en_linea() {
    let (mut w, _) = editor("uno dos tres");
    check(
        &mut w,
        r#"
        sel(e.firstChild, 4, 7);
        eq(document.queryCommandState('bold'), false);
        eq(run('bold'), true); eq(e.innerHTML, 'uno <b>dos</b> tres');
        eq(document.queryCommandState('bold'), true); eq(document.queryCommandValue('bold'), 'true');
        run('italic'); run('underline'); eq(document.queryCommandState('italic'), true); eq(document.queryCommandState('underline'), true);
        run('bold'); eq(document.queryCommandState('bold'), false); eq(e.querySelector('b'), null); eq(e.textContent, 'uno dos tres');
        run('removeFormat'); eq(e.innerHTML, 'uno dos tres');
        run('foreColor', '#ff0000'); eq(e.querySelector('font').getAttribute('color'), '#ff0000');
        run('styleWithCSS', 'true'); run('hiliteColor', 'rgb(0, 0, 255)'); eq(e.querySelector('span').style.backgroundColor, 'rgb(0, 0, 255)');
        eq(run('bold'), true); eq(e.querySelector('b'), null); run('styleWithCSS', 'false');
        "#,
    );
}

#[test]
fn quitar_el_formato_de_parte_de_una_negrita() {
    let (mut w, _) = editor("<b>uno dos tres</b>");
    check(&mut w, "sel(e.querySelector('b').firstChild, 4, 7); run('bold'); eq(e.innerHTML, '<b>uno </b>dos<b> tres</b>');");
}

#[test]
fn bloques_listas_y_enlaces() {
    let (mut w, _) = editor("uno");
    check(
        &mut w,
        r#"
        sel(e.firstChild, 1);
        eq(run('formatBlock', '<h2>'), true); eq(e.innerHTML, '<h2>uno</h2>'); eq(document.queryCommandValue('formatBlock'), 'h2');
        run('justifyCenter'); eq(e.firstChild.style.textAlign, 'center');
        run('insertUnorderedList'); eq(e.firstChild.localName, 'ul'); eq(e.firstChild.firstChild.localName, 'li');
        eq(document.queryCommandState('insertUnorderedList'), true);
        run('insertUnorderedList'); eq(e.querySelector('ul'), null); eq(e.textContent, 'uno');
        e.innerHTML = 'ver mas'; sel(e.firstChild, 4, 7);
        eq(run('createLink', 'https://example.test/a'), true); eq(e.innerHTML, 'ver <a href="https://example.test/a">mas</a>');
        eq(run('unlink'), true); eq(e.innerHTML, 'ver mas');
        "#,
    );
}

#[test]
fn parrafos_y_saltos_de_linea() {
    let (mut w, _) = editor("<div>unodos</div>");
    check(
        &mut w,
        r#"
        sel(e.firstChild.firstChild, 3);
        eq(run('insertParagraph'), true); eq(e.innerHTML, '<div>uno</div><div>dos</div>');
        // Borrar al principio de un bloque lo junta con el anterior.
        eq(run('delete'), true); eq(e.innerHTML, '<div>unodos</div>');
        run('insertLineBreak'); eq(e.innerHTML, '<div>uno<br>dos</div>');
        eq(run('defaultParagraphSeparator', 'p'), true); eq(document.queryCommandValue('defaultParagraphSeparator'), 'p');
        e.innerHTML = 'ab'; sel(e.firstChild, 1); run('insertParagraph'); eq(e.innerHTML, 'a<p>b</p>');
        e.innerHTML = 'x'; sel(e.firstChild, 1); run('insertHTML', '<em>y</em>z'); eq(e.innerHTML, 'x<em>y</em>z');
        run('insertHorizontalRule'); eq(e.querySelectorAll('hr').length, 1);
        run('insertImage', 'a.png'); eq(e.querySelector('img').getAttribute('src'), 'a.png');
        "#,
    );
}

#[test]
fn solo_dentro_de_un_editable() {
    let (mut w, _) =
        window_with("<p id=p>quieto</p><div id=e contenteditable>x</div>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        const p = document.getElementById('p');
        getSelection().setBaseAndExtent(p.firstChild, 0, p.firstChild, 3);
        eq(document.execCommand('insertText', false, 'z'), false); eq(document.execCommand('bold'), false); eq(p.innerHTML, 'quieto');
        eq(document.queryCommandEnabled('bold'), false); eq(document.queryCommandEnabled('selectAll'), true);
        eq(document.execCommand('paste'), false); eq(document.execCommand('undo'), false); eq(document.execCommand('noExiste'), false);
        eq(document.queryCommandSupported('paste'), false); eq(document.queryCommandSupported('BOLD'), true);
        eq(document.implementation.createHTMLDocument('x').execCommand('selectAll'), false);
        throws(() => document.execCommand(), 'TypeError');
        eq(document.execCommand('selectAll'), true); eq(getSelection().toString().includes('quieto'), true);
        "#,
    );
}

#[test]
fn en_campos_de_texto() {
    let (mut w, _) =
        window_with("<input id=i value=abc><textarea id=t></textarea>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        const i = document.getElementById('i'), t = document.getElementById('t'), visto = [];
        document.addEventListener('input', e => visto.push(e.inputType + ':' + e.data));
        i.focus(); i.setSelectionRange(1, 2);
        eq(document.execCommand('insertText', false, 'X\nY'), true); eq(i.value, 'aX Yc');
        eq(document.execCommand('delete'), true); eq(i.value, 'aX c');
        eq(document.execCommand('bold'), false); eq(document.execCommand('insertLineBreak'), false);
        document.execCommand('selectAll'); eq(i.selectionEnd - i.selectionStart, 4);
        t.focus(); document.execCommand('insertText', false, 'a\r\nb'); eq(t.value, 'a\nb');
        i.readOnly = true; i.focus(); eq(document.execCommand('insertText', false, 'no'), false); eq(i.value, 'aX c');
        eq(visto.join('|'), 'insertText:X Y|deleteContentBackward:null|insertText:a\nb');
        "#,
    );
}

#[test]
fn copiar_y_cortar_exigen_una_pulsacion() {
    let (mut w, sh) = editor("copiame");
    js(&mut w, "sel(e.firstChild, 0, 5)");
    assert_eq!(js(&mut w, "[run('copy'), run('cut'), document.queryCommandEnabled('copy'), e.innerHTML].join()"), "false,false,false,copiame");
    assert!(sh.clipboard_writes.borrow().is_empty());
    click(&mut w);
    assert_eq!(js(&mut w, "[run('copy'), document.queryCommandEnabled('copy')].join()"), "true,true");
    assert_eq!(js(&mut w, "[run('cut'), e.innerHTML, inputs.at(-1)].join()"), "true,me,InputEvent:true:deleteByCut:");
    let writes: Vec<(u32, Option<String>)> = sh.clipboard_writes.borrow().iter().map(|(r, d)| (*r, d.text.clone())).collect();
    assert_eq!(writes, [(0, Some("copia".into())), (0, Some("copia".into()))]);
}

#[test]
fn copiar_desde_un_oyente_manda_lo_que_el_ponga() {
    let (mut w, sh) = editor("x");
    click(&mut w);
    let r = js(
        &mut w,
        r#"document.addEventListener('copy', ev => { ev.clipboardData.setData('text/plain', 'propio'); ev.clipboardData.setData('text/html', '<i>propio</i>'); ev.preventDefault(); });
        [run('copy'), e.innerHTML].join()"#,
    );
    assert_eq!(r, "true,x");
    let writes = sh.clipboard_writes.borrow();
    assert_eq!(writes.len(), 1);
    assert_eq!((writes[0].1.text.as_deref(), writes[0].1.html.as_deref()), (Some("propio"), Some("<i>propio</i>")));
}

/// Lo que Chrome 159 deja con `indent`.
#[test]
fn sangrar() {
    let (mut w, _) = editor("");
    check(
        &mut w,
        r#"
        const q = h => '<blockquote style="margin: 0 0 0 40px; border: none; padding: 0px;">' + h + '</blockquote>';
        const at = (html, pick) => { e.innerHTML = html; const [n, o] = pick(); sel(n, o); eq(run('indent'), true); return e.innerHTML; };
        eq(at('abc', () => [e.firstChild, 1]), q('abc'));
        eq(getSelection().anchorNode.parentNode.localName + getSelection().anchorOffset, 'blockquote1');
        eq(at('<p>ab</p><p>cd</p>', () => [e.firstChild.firstChild, 1]), q('<p>ab</p>') + '<p>cd</p>');
        run('indent'); eq(e.innerHTML, q(q('<p>ab</p>')) + '<p>cd</p>');
        eq(at('ab<br>cd<br>ef', () => [e.childNodes[2], 1]), 'ab<br>' + q('cd') + 'ef');
        e.innerHTML = '<p>ab</p><p>cd</p><p>e</p>';
        getSelection().setBaseAndExtent(e.children[0].firstChild, 1, e.children[1].firstChild, 1);
        run('indent'); eq(e.innerHTML, q('<p>ab</p><p>cd</p>') + '<p>e</p>'); eq(String(getSelection()), 'bc');
        const li = i => () => [e.querySelectorAll('li')[i].firstChild, 1];
        eq(at('<ul><li>a</li><li>b</li><li>c</li></ul>', li(1)), '<ul><li>a</li><ul><li>b</li></ul><li>c</li></ul>');
        eq(at('<ul><li>a</li><li>b</li></ul>', li(0)), '<ul><ul><li>a</li></ul><li>b</li></ul>');
        eq(at('<ul><li>a</li><ul><li>b</li></ul><li>c</li></ul>', li(2)), '<ul><li>a</li><ul><li>b</li><li>c</li></ul></ul>');
        eq(at('', () => [e, 0]), q('<br>'));
        inputs.length = 0; at('x', () => [e.firstChild, 0]); eq(inputs.join(), 'InputEvent:true:formatIndent:'); eq(antes, 0);
        // Un cursor entre dos bloques no sangra nada.
        eq(at('<p>foo</p><p>bar</p>', () => [e, 1]), '<p>foo</p><p>bar</p>');
        // En `plaintext-only` las de formato no estan disponibles; dentro de un host con formato, si.
        e.setAttribute('contenteditable', 'plaintext-only');
        e.innerHTML = 'x'; sel(e.firstChild, 0);
        for (const c of ['indent', 'outdent', 'bold', 'formatBlock', 'insertOrderedList']) {
          eq(document.queryCommandEnabled(c), false, c); eq(run(c, 'p'), false, c);
        }
        eq(document.queryCommandEnabled('insertText'), true); eq(e.innerHTML, 'x');
        e.setAttribute('contenteditable', '');
        e.innerHTML = '<div contenteditable="plaintext-only">abc</div>';
        sel(e.firstChild.firstChild, 0, 3); eq(run('bold'), true); eq(e.firstChild.innerHTML, '<b>abc</b>');
        "#,
    );
}

/// Lo que Chrome 159 deja con `outdent`, y las ordenes que no tiene.
#[test]
fn quitar_sangria() {
    let (mut w, _) = editor("");
    check(
        &mut w,
        r#"
        const style = ' style="margin: 0 0 0 40px; border: none; padding: 0px;"';
        const at = (html, pick) => { e.innerHTML = html; const [n, o] = pick(); sel(n, o); eq(run('outdent'), true); return e.innerHTML; };
        const text = q => () => [e.querySelector(q).firstChild, 1];
        eq(at('<blockquote' + style + '><p>ab</p><p>cd</p></blockquote>', text('p')), 'ab<br><blockquote' + style + '><p>cd</p></blockquote>');
        eq(at('<blockquote' + style + '>ab</blockquote>', text('blockquote')), 'ab');
        e.innerHTML = '<blockquote><p>ab</p><p>cd</p><p>e</p></blockquote>';
        sel(e.querySelectorAll('p')[1].firstChild, 1); run('outdent');
        eq(e.innerHTML, '<blockquote><p>ab</p></blockquote>cd<br><blockquote><p>e</p></blockquote>');
        const li = i => () => [e.querySelectorAll('li')[i].firstChild, 1];
        eq(at('<ul><li>a</li><ul><li>b</li></ul></ul>', li(1)), '<ul><li>a</li><li>b</li></ul>');
        eq(at('<ul><li>a</li><li>b</li><li>c</li></ul>', li(1)), '<ul><li>a</li></ul>b<br><ul><li>c</li></ul>');
        eq(getSelection().anchorNode.data + getSelection().anchorOffset, 'b1');
        eq(at('<p>ab</p>', text('p')), '<p>ab</p>');
        eq(inputs.at(-1), 'InputEvent:true:formatOutdent:');
        for (const c of ['insertBrOnReturn', 'increaseFontSize', 'decreaseFontSize', 'heading']) {
          eq(document.queryCommandSupported(c), false, c); eq(run(c), false, c);
        }
        "#,
    );
}

#[test]
fn los_espacios_seguidos_se_siguen_viendo_al_borrar_y_al_insertar() {
    let (mut w, _) = editor("");
    check(
        &mut w,
        r#"
        // `_` es un espacio de no separacion; `[]` el cursor.
        const ver = t => t.replace(/\u00a0/g, '_');
        const caso = (texto, orden, valor) => {
          e.textContent = texto.replace('[]', '').replace(/_/g, '\u00a0');
          sel(e.firstChild, texto.indexOf('[]'));
          run(orden, valor);
          return ver(e.firstChild.data);
        };
        eq(caso('a_[]b', 'delete'), 'ab');
        eq(caso('a []_b', 'delete'), 'a b', 'uno solo entre letras es un espacio normal');
        eq(caso('a__[]', 'delete'), 'a_');
        eq(caso('a _[] _b', 'delete'), 'a_ _b', 'quedan tres, alternados');
        eq(caso('a _[] _b', 'forwardDelete'), 'a_ _b');
        eq(caso('a []b', 'insertText', ' '), 'a_ b');
        eq(caso('a[]', 'insertText', ' '), 'a_');
        eq(caso('[]a', 'insertText', ' '), '_a');
        // Junto a un espacio normal del texto de al lado, el del borde no puede serlo tambien.
        e.innerHTML = 'a<span>b</span> c';
        sel(e.querySelector('span').firstChild, 1); run('insertText', ' ');
        eq(ver(e.innerHTML), 'a<span>b&nbsp;</span> c');
        // Los espacios normales del principio y del final de la linea no se veian: siguen igual.
        eq(caso(' a[]bc', 'delete'), ' bc');
        eq(caso('ab[]c ', 'forwardDelete'), 'ab ');
        // Donde los espacios se guardan tal cual no se toca nada.
        e.innerHTML = '<pre>a  b</pre>';
        sel(e.firstChild.firstChild, 3); run('delete');
        eq(e.innerHTML, '<pre>a b</pre>');
        "#,
    );
}
