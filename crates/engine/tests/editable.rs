//! Escribir en `contenteditable` y `designMode`, con teclas y raton de verdad. Lo que se espera
//! (HTML que queda, eventos y su `inputType`) es lo que hace Chrome 159 con las mismas teclas.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;

const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false, meta: false };
const SHIFT: Modifiers = Modifiers { ctrl: false, shift: true, alt: false, meta: false };
const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, shift: true, alt: false, meta: false };

/// Apunta los eventos en `L`; `S()` describe la seleccion.
const LOG: &str = "<script>var L = [];
const P = n => { const out = []; let x = n; while (x && x.id !== 'h') { const p = x.parentNode; if (!p) return '?'; out.unshift(x.nodeType === 3 ? '#' + [...p.childNodes].indexOf(x) : x.localName + [...p.childNodes].indexOf(x)); x = p; } return out.join('/') || 'h'; };
const R = r => P(r.startContainer) + ':' + r.startOffset + '-' + P(r.endContainer) + ':' + r.endOffset;
for (const t of ['beforeinput', 'input']) addEventListener(t, e => L.push((t === 'beforeinput' ? 'bi ' : 'in ') + e.inputType + (e.data === null ? '' : ' ' + e.data) + (t === 'beforeinput' ? ' [' + e.getTargetRanges().map(R) + ']' : '')), true);
function S() { const s = getSelection(); return s.rangeCount ? P(s.anchorNode) + ':' + s.anchorOffset + ' ' + P(s.focusNode) + ':' + s.focusOffset : 'none'; }
</script>";

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!(
        "<!DOCTYPE html><meta charset=utf-8><style>body{{margin:0;font:16px/20px monospace}}p,div,ul{{margin:0}}#h{{width:400px}}</style>{LOG}{body}"
    ));
    t
}

/// Un editable `#h` con `inner`, el foco y el cursor donde diga `at` (JS con `h`).
fn editor(inner: &str, at: &str) -> Test {
    let mut t = page(&format!("<div id=h contenteditable>{inner}</div><button>fuera</button>"));
    t.js(&format!("h.focus(); {at}; L.length = 0; ''"));
    t
}

fn html(t: &mut Test) -> String {
    t.js("h.innerHTML")
}

fn log(t: &mut Test) -> String {
    t.js("L.splice(0).join('|')")
}

fn ctrl(t: &mut Test, letter: u8) {
    t.input(InputEvent::KeyDown { key: Key::Other, vk: u16::from(letter), mods: CTRL });
}

fn edit(t: &mut Test, c: EditCommand) {
    t.page.edit(&mut t.host, c, 1, None);
}

#[test]
fn escribir_tiene_sus_eventos_y_la_seleccion_los_sigue() {
    let mut t = editor("ab", "getSelection().collapse(h.firstChild, 1)");
    t.text("x");
    assert_eq!(html(&mut t), "axb");
    assert_eq!(t.js("S()"), "#0:2 #0:2");
    assert_eq!(log(&mut t), "bi insertText x [#0:1-#0:1]|in insertText x");
    t.text("y");
    assert_eq!(html(&mut t), "axyb");
}

#[test]
fn un_clic_pone_el_cursor_y_se_escribe_ahi() {
    let mut t = page("<div id=h contenteditable><div>uno <b>dos</b></div><div>tres</div></div>");
    // Letras de 8 px aprox.: despues de la segunda de `tres`.
    let w: f32 = t.js("(() => { const r = document.createRange(); r.setStart(h.lastChild.firstChild, 0); r.setEnd(h.lastChild.firstChild, 1); return r.getBoundingClientRect().width })()").parse().unwrap();
    t.click((w * 2.0).round() as i32, 30);
    assert_eq!(t.js("document.activeElement.id"), "h");
    assert_eq!(t.js("S()"), "div1/#0:2 div1/#0:2");
    t.text("Z");
    assert_eq!(html(&mut t), "<div>uno <b>dos</b></div><div>trZes</div>");
    // Doble clic: la palabra con su espacio. Triple: la linea.
    let at = |t: &mut Test, clicks: u8| {
        t.input(InputEvent::MouseDown { button: MouseButton::Left, x: (w * 1.5) as i32, y: 10, clicks, mods: Modifiers::default() });
        t.input(InputEvent::MouseUp { button: MouseButton::Left, x: (w * 1.5) as i32, y: 10, mods: Modifiers::default() });
        t.js("String(getSelection())")
    };
    assert_eq!(at(&mut t, 2), "uno ");
    assert_eq!(at(&mut t, 3), "uno dos");
}

#[test]
fn arrastrar_selecciona_dentro_del_editable() {
    let mut t = page("<div id=h contenteditable>abcdef</div><p>fuera</p>");
    let w: f32 = t
        .js("(() => { const r = document.createRange(); r.setStart(h.firstChild, 0); r.setEnd(h.firstChild, 1); return r.getBoundingClientRect().width })()")
        .parse()
        .unwrap();
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: w as i32 + 1, y: 10, clicks: 1, mods: Modifiers::default() });
    t.input(InputEvent::MouseMove { x: (w * 4.0) as i32 + 1, y: 30, left: true, mods: Modifiers::default() });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: (w * 4.0) as i32 + 1, y: 30, mods: Modifiers::default() });
    assert_eq!(t.js("String(getSelection())"), "bcd");
    t.text("-");
    assert_eq!(html(&mut t), "a-ef");
}

#[test]
fn las_flechas_recorren_lineas_bloques_e_imagenes() {
    let mut t = editor("<p>uno dos</p><p>tres <b>cua</b>tro</p><p>a<img width=10 height=10>b</p>", "getSelection().collapse(h.firstChild.firstChild, 0)");
    let go = |t: &mut Test, key: Key, mods: Modifiers| {
        t.key_with(key, mods);
        t.js("S()")
    };
    let none = Modifiers::default();
    assert_eq!(go(&mut t, Key::End, none), "p0/#0:7 p0/#0:7");
    // La columna se conserva al bajar, y se vuelve a ella.
    assert_eq!(go(&mut t, Key::Down, none), "p1/b1/#0:2 p1/b1/#0:2");
    assert_eq!(go(&mut t, Key::Up, none), "p0/#0:7 p0/#0:7");
    assert_eq!(go(&mut t, Key::Home, none), "p0/#0:0 p0/#0:0");
    // Por el borde de un bloque se pasa al de al lado.
    assert_eq!(go(&mut t, Key::Down, none), "p1/#0:0 p1/#0:0");
    assert_eq!(go(&mut t, Key::Left, none), "p0/#0:7 p0/#0:7");
    assert_eq!(go(&mut t, Key::Right, none), "p1/#0:0 p1/#0:0");
    // Ctrl+flechas: principio de la palabra siguiente o de la anterior.
    assert_eq!(go(&mut t, Key::Right, CTRL), "p1/#0:5 p1/#0:5");
    assert_eq!(go(&mut t, Key::Left, CTRL), "p1/#0:0 p1/#0:0");
    assert_eq!(go(&mut t, Key::Left, CTRL), "p0/#0:4 p0/#0:4");
    // Mayus extiende desde el anclaje.
    assert_eq!(go(&mut t, Key::Right, SHIFT), "p0/#0:4 p0/#0:5");
    assert_eq!(go(&mut t, Key::Down, SHIFT), "p0/#0:4 p1/#0:5");
    assert_eq!(go(&mut t, Key::Left, none), "p0/#0:4 p0/#0:4");
    assert_eq!(go(&mut t, Key::End, CTRL), "p2/#2:1 p2/#2:1");
    // Una imagen se salta de una vez.
    assert_eq!(go(&mut t, Key::Left, none), "p2/#2:0 p2/#2:0");
    assert_eq!(go(&mut t, Key::Left, none), "p2/#0:1 p2/#0:1");
    assert_eq!(go(&mut t, Key::Home, CTRL_SHIFT), "p2/#0:1 p0/#0:0");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn intro_parte_como_chrome() {
    for (inner, at, want) in [
        ("hello", "getSelection().collapse(h.firstChild, 2)", "he<div>llo</div>"),
        ("one", "getSelection().collapse(h.firstChild, 3)", "one<div><br></div>"),
        ("ab", "getSelection().collapse(h.firstChild, 0)", "<div><br></div>ab"),
        ("", "getSelection().collapse(h, 0)", "<div><br></div><div><br></div>"),
        ("<div>abcd</div>", "getSelection().collapse(h.firstChild.firstChild, 2)", "<div>ab</div><div>cd</div>"),
        ("<p>abcd</p>", "getSelection().collapse(h.firstChild.firstChild, 4)", "<p>abcd</p><p><br></p>"),
        ("<h1>abc</h1>", "getSelection().collapse(h.firstChild.firstChild, 3)", "<h1>abc</h1><div><br></div>"),
        ("<ul><li>a</li></ul>", "getSelection().collapse(h.firstChild.firstChild.firstChild, 1)", "<ul><li>a</li><li><br></li></ul>"),
        ("abcd", "getSelection().setBaseAndExtent(h.firstChild, 1, h.firstChild, 3)", "a<div>d</div>"),
    ] {
        let mut t = editor(inner, at);
        t.key(Key::Enter);
        assert_eq!(html(&mut t), want, "{inner}");
        assert!(log(&mut t).starts_with("bi insertParagraph ["), "{inner}");
        // Lo que se escribe despues cae en la linea nueva, sin el `<br>` que la sostenia.
        t.text("Z");
        assert!(!html(&mut t).contains("Z<br>") && !html(&mut t).contains("<br>Z"), "{}", html(&mut t));
    }
}

#[test]
fn mayus_intro_mete_un_salto() {
    let mut t = editor("ab", "getSelection().collapse(h.firstChild, 2)");
    t.key_with(Key::Enter, SHIFT);
    assert_eq!(html(&mut t), "ab<br><br>");
    t.key_with(Key::Enter, SHIFT);
    assert_eq!(html(&mut t), "ab<br><br><br>");
    t.text("c");
    assert_eq!(html(&mut t), "ab<br><br>c");
    assert_eq!(
        log(&mut t),
        "bi insertLineBreak [#0:2-#0:2]|in insertLineBreak|bi insertLineBreak [h:2-h:2]|in insertLineBreak|bi insertText c [h:3-h:3]|in insertText c"
    );
}

#[test]
fn retroceso_y_suprimir_como_chrome() {
    // (contenido, cursor, teclas, html, rango que dice `beforeinput`)
    let two = "<div>ab</div><div>cd</div>";
    for (inner, at, key, mods, want, range) in [
        (two, "getSelection().collapse(h.lastChild.firstChild, 0)", Key::Backspace, Modifiers::default(), "<div>abcd</div>", "div0/#0:2-div1/#0:0"),
        (two, "getSelection().collapse(h.firstChild.firstChild, 2)", Key::Delete, Modifiers::default(), "<div>abcd</div>", "div0/#0:2-div1/#0:0"),
        ("<div>ab</div><div><br></div>", "getSelection().collapse(h.lastChild, 0)", Key::Backspace, Modifiers::default(), "<div>ab</div>", "div0/#0:2-div1:0"),
        ("a<img width=10 height=10>b", "getSelection().collapse(h, 2)", Key::Backspace, Modifiers::default(), "ab", "h:1-h:2"),
        ("a<b>bc</b>d", "getSelection().collapse(h.lastChild, 0)", Key::Backspace, Modifiers::default(), "a<b>b</b>d", "b1/#0:1-b1/#0:2"),
        ("uno dos tres", "getSelection().collapse(h.firstChild, 12)", Key::Backspace, CTRL, "uno dos&nbsp;", "#0:8-#0:12"),
        ("uno dos tres", "getSelection().collapse(h.firstChild, 0)", Key::Delete, CTRL, "dos tres", "#0:0-#0:4"),
        ("<div>a</div>", "getSelection().collapse(h.firstChild.firstChild, 1)", Key::Backspace, Modifiers::default(), "<br>", "div0/#0:0-div0/#0:1"),
        (
            "<div>abcd</div><div>efgh</div>",
            "getSelection().setBaseAndExtent(h.firstChild.firstChild, 2, h.lastChild.firstChild, 2)",
            Key::Delete,
            Modifiers::default(),
            "<div>abgh</div>",
            "div0/#0:2-div1/#0:2",
        ),
    ] {
        let mut t = editor(inner, at);
        t.key_with(key, mods);
        assert_eq!(html(&mut t), want, "{inner} {key:?}");
        let kind = match (key, mods.ctrl) {
            (Key::Backspace, false) => "deleteContentBackward",
            (Key::Backspace, true) => "deleteWordBackward",
            (_, false) => "deleteContentForward",
            (_, true) => "deleteWordForward",
        };
        assert_eq!(log(&mut t), format!("bi {kind} [{range}]|in {kind}"), "{inner}");
    }
}

#[test]
fn los_espacios_se_ven() {
    let mut t = editor("a", "getSelection().collapse(h.firstChild, 1)");
    t.text(" ");
    assert_eq!(html(&mut t), "a&nbsp;");
    t.text(" ");
    assert_eq!(html(&mut t), "a&nbsp;&nbsp;");
    t.text("b");
    assert_eq!(html(&mut t), "a&nbsp; b");
}

#[test]
fn deshacer_y_rehacer() {
    let mut t = editor("a", "getSelection().collapse(h.firstChild, 1)");
    for c in ["b", "c", "d"] {
        t.text(c);
    }
    log(&mut t);
    edit(&mut t, EditCommand::Undo);
    assert_eq!((html(&mut t).as_str(), t.js("S()").as_str()), ("a", "#0:1 #0:1"));
    assert_eq!(log(&mut t), "bi historyUndo []|in historyUndo");
    edit(&mut t, EditCommand::Redo);
    assert_eq!((html(&mut t).as_str(), t.js("S()").as_str()), ("abcd", "#0:4 #0:4"));
    // Lo escrito tras mover el cursor es otro paso, y `execCommand` tambien deshace.
    t.key(Key::Home);
    t.text("z");
    assert_eq!(t.js("document.queryCommandEnabled('undo')"), "true");
    t.js("document.execCommand('undo')");
    assert_eq!(html(&mut t), "abcd");
    t.js("document.execCommand('bold'); getSelection().selectAllChildren(h); document.execCommand('bold'); ''");
    assert_eq!(html(&mut t), "<b>abcd</b>");
    t.js("document.execCommand('undo')");
    assert_eq!(html(&mut t), "abcd");
    // Cancelar `beforeinput` deja todo como esta.
    t.js("h.addEventListener('beforeinput', e => e.preventDefault()); ''");
    edit(&mut t, EditCommand::Redo);
    assert_eq!(html(&mut t), "abcd");
}

#[test]
fn el_formato_pedido_con_el_cursor_vale_para_lo_siguiente() {
    let mut t = editor("a", "getSelection().collapse(h.firstChild, 1)");
    ctrl(&mut t, b'B');
    assert_eq!((t.js("document.queryCommandState('bold')"), html(&mut t)), ("true".into(), "a".into()));
    assert_eq!(log(&mut t), "bi formatBold [#0:1-#0:1]");
    t.text("x");
    t.text("y");
    assert_eq!(html(&mut t), "a<b>xy</b>");
    ctrl(&mut t, b'B');
    assert_eq!(t.js("document.queryCommandState('bold')"), "false");
    t.text("z");
    assert_eq!(html(&mut t), "a<b>xy</b>z");
    // Con seleccion se aplica ya.
    t.js("getSelection().selectAllChildren(h); L.length = 0; ''");
    ctrl(&mut t, b'I');
    assert!(html(&mut t).starts_with("<i>a"), "{}", html(&mut t));
    assert_eq!(t.js("String(getSelection())"), "axyz", "lo seleccionado sigue seleccionado");
    assert!(log(&mut t).ends_with("in formatItalic"));
}

#[test]
fn solo_texto() {
    let mut t = page("<div id=h contenteditable=plaintext-only>ab</div>");
    t.js("h.focus(); getSelection().collapse(h.firstChild, 2); L.length = 0; ''");
    assert_eq!(t.style("h", "white-space-collapse"), "preserve");
    t.key(Key::Enter);
    assert_eq!(t.js("JSON.stringify(h.textContent)"), "\"ab\\n\\n\"");
    assert_eq!(log(&mut t), "bi insertLineBreak []|in insertLineBreak");
    t.text("c");
    assert_eq!(t.js("JSON.stringify(h.textContent)"), "\"ab\\nc\"");
    ctrl(&mut t, b'B');
    t.text("d");
    assert_eq!(t.js("JSON.stringify(h.innerHTML)"), "\"ab\\ncd\"");
    // Se pega sin formato.
    let data = Clipboard { text: Some("1\n2".into()), html: Some("<b>12</b>".into()), image: None };
    t.page.edit(&mut t.host, EditCommand::Paste, 1, Some(&data));
    assert_eq!(t.js("JSON.stringify(h.innerHTML)"), "\"ab\\ncd1\\n2\"");
}

#[test]
fn design_mode_edita_el_documento() {
    let mut t = page("<p id=h>ab</p>");
    assert_eq!(t.js("document.designMode"), "off");
    t.js("document.designMode = 'on'; ''");
    assert_eq!((t.js("document.designMode").as_str(), t.js("String(document.body.isContentEditable)").as_str()), ("on", "true"));
    assert_eq!(t.js("String(h.matches(':read-write'))"), "true");
    t.js("getSelection().collapse(h.firstChild, 1); ''");
    t.text("x");
    assert_eq!(html(&mut t), "axb");
    t.key(Key::Enter);
    assert_eq!(t.js("document.body.querySelectorAll('p').length"), "2");
}

#[test]
fn componer_con_ime() {
    let mut t = editor("ab", "getSelection().collapse(h.firstChild, 1)");
    t.js("for (const k of ['compositionstart', 'compositionupdate', 'compositionend']) addEventListener(k, e => L.push(k + ' ' + e.data), true); ''");
    for text in ["k", "ka"] {
        t.input(InputEvent::ImePreedit { text: text.into(), cursor: None });
    }
    assert_eq!(html(&mut t), "akab");
    t.input(InputEvent::ImeCommit("\u{304b}".into()));
    t.input(InputEvent::ImeEnd);
    assert_eq!(html(&mut t), "a\u{304b}b");
    assert_eq!(
        log(&mut t),
        "compositionstart |compositionupdate k|bi insertCompositionText k [#0:1-#0:1]|in insertCompositionText k|compositionupdate ka|bi insertCompositionText ka [#0:1-#0:2]|in insertCompositionText ka|compositionupdate \u{304b}|bi insertCompositionText \u{304b} [#0:1-#0:3]|in insertCompositionText \u{304b}|compositionend \u{304b}"
    );
    // La composicion entera se deshace de una vez.
    edit(&mut t, EditCommand::Undo);
    assert_eq!(html(&mut t), "ab");
}

#[test]
fn pegar_y_cortar_en_un_editable() {
    let mut t = editor("ab", "getSelection().collapse(h.firstChild, 1)");
    t.js("h.addEventListener('beforeinput', e => { if (e.dataTransfer) L.push('dt ' + e.dataTransfer.getData('text/html').length) }); ''");
    let rich = "<b onclick=\"alert(1)\">x</b><script>window.mal = 1</script><a href=\"javascript:alert(1)\">y</a><img src=no onerror=\"window.mal = 2\">";
    let data = Clipboard { text: Some("xy".into()), html: Some(rich.into()), image: None };
    t.page.edit(&mut t.host, EditCommand::Paste, 1, Some(&data));
    t.settle();
    assert_eq!(html(&mut t), "a<b>x</b><a>y</a><img src=\"no\">b");
    assert_eq!(t.js("String(window.mal)"), "undefined");
    assert!(log(&mut t).contains("bi insertFromPaste [#0:1-#0:1]"));
    t.js("getSelection().setBaseAndExtent(h.firstChild, 0, h.firstChild, 1); L.length = 0; ''");
    edit(&mut t, EditCommand::Cut);
    assert_eq!(t.host.clipboard_writes.last().and_then(|w| w.2.text.clone()).as_deref(), Some("a"));
    assert!(html(&mut t).starts_with("<b>x</b>"));
    assert_eq!(log(&mut t).split('|').next(), Some("bi deleteByCut [#0:0-#0:1]"));
}

/// Un editor que cancela `beforeinput` y escribe el solo en el DOM.
#[test]
fn editor_que_reescribe_en_cada_beforeinput() {
    let mut t = page("<div id=h contenteditable></div>");
    t.js("var model = '';
        const draw = () => { h.innerHTML = '<span>' + model + '</span>'; getSelection().collapse(h.firstChild.firstChild || h.firstChild, model.length); };
        h.addEventListener('beforeinput', e => {
            e.preventDefault();
            if (e.inputType === 'insertText') model += e.data;
            else if (e.inputType === 'deleteContentBackward') model = model.slice(0, -1);
            else if (e.inputType === 'insertParagraph') model += '/';
            draw();
        });
        h.focus(); ''");
    for c in ["h", "o", "l", "a"] {
        t.text(c);
    }
    t.key(Key::Backspace);
    t.key(Key::Enter);
    t.text("!");
    assert_eq!(html(&mut t), "<span>hol/!</span>");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

/// Un editor que deja hacer al navegador y lee el DOM en `input` y con un `MutationObserver`.
#[test]
fn editor_que_lee_el_dom() {
    let mut t = page("<div id=h contenteditable><p><br></p></div>");
    t.js("var seen = [], muts = 0;
        new MutationObserver(list => muts += list.length).observe(h, { subtree: true, childList: true, characterData: true });
        h.addEventListener('input', () => seen.push(h.textContent + '@' + getSelection().anchorOffset));
        h.focus(); ''");
    for c in ["a", "b"] {
        t.text(c);
    }
    t.key(Key::Enter);
    t.text("c");
    assert_eq!(t.js("seen.join()"), "a@1,ab@2,ab@0,abc@1");
    assert_eq!(html(&mut t), "<p>ab</p><p>c</p>");
    assert_eq!(t.js("String(muts > 0)"), "true");
}

/// Un editor con su modelo que manda en la seleccion: la mueve con scripts y sigue lo que hace
/// el usuario con `selectionchange`.
#[test]
fn editor_que_controla_la_seleccion() {
    let mut t = page("<button id=b>negrita</button><div id=h contenteditable>hola mundo</div>");
    t.js("var at = [];
        document.addEventListener('selectionchange', () => { const s = getSelection(); if (s.rangeCount && h.contains(s.anchorNode)) at.push(s.anchorOffset + '-' + s.focusOffset); });
        ''");
    // Sin foco, poner la seleccion dentro lo da, como en Chrome.
    t.js("getSelection().setBaseAndExtent(h.firstChild, 5, h.firstChild, 10); ''");
    assert_eq!(t.js("document.activeElement.id"), "h");
    t.settle();
    t.text("chrome");
    assert_eq!(html(&mut t), "hola chrome");
    t.key(Key::Home);
    t.settle();
    assert_eq!(t.js("at.slice(0, 1) + ' ' + at.slice(-1)"), "5-10 0-0");
    t.key_with(Key::Right, CTRL_SHIFT);
    t.settle();
    assert_eq!(t.js("String(getSelection())"), "hola ");
}

#[test]
fn selectstart_se_puede_cancelar() {
    let mut t = page("<p id=p>uno dos</p><script>var n = 0; addEventListener('selectstart', e => { n++; e.preventDefault(); });</script>");
    t.click_on("p");
    assert_eq!(t.js("n + ' ' + getSelection().rangeCount"), "1 0");
    edit(&mut t, EditCommand::SelectAll);
    assert_eq!(t.js("n + ' ' + getSelection().rangeCount"), "2 0");
}

#[test]
fn la_seleccion_de_la_pagina_es_la_de_los_scripts() {
    let mut t = page("<p id=p>uno dos</p>");
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 1, y: 10, clicks: 2, mods: Modifiers::default() });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 1, y: 10, mods: Modifiers::default() });
    assert_eq!(t.js("String(getSelection())"), "uno");
    t.key_with(Key::Right, SHIFT);
    t.key_with(Key::Right, SHIFT);
    assert_eq!(t.js("String(getSelection())"), "uno d");
    t.js("getSelection().setBaseAndExtent(p.firstChild, 4, p.firstChild, 7); ''");
    edit(&mut t, EditCommand::Copy);
    assert_eq!(t.host.clipboard.last().map(String::as_str), Some("dos"));
    t.js("getSelection().removeAllRanges(); ''");
    let before = t.host.clipboard.len();
    edit(&mut t, EditCommand::Copy);
    assert_eq!(t.host.clipboard.len(), before);
}

#[test]
fn foco_tabulador_y_teclado() {
    let mut t = page("<div id=h contenteditable><a href=/x id=a>enlace</a></div><button id=b>b</button>");
    t.key(Key::Tab);
    assert_eq!(t.js("document.activeElement.id + ' ' + S()"), "h a0/#0:0 a0/#0:0");
    t.key(Key::Tab);
    assert_eq!(t.js("document.activeElement.id"), "b");
    t.key_with(Key::Tab, SHIFT);
    assert_eq!(t.js("document.activeElement.id"), "h");
    // Un enlace dentro de lo editable no se sigue: se pone el cursor.
    t.click_on("a");
    assert!(t.host.navigations.is_empty());
    assert_eq!(t.js("document.activeElement.id"), "h");
    // El espacio no desplaza y `keydown` puede impedir que se escriba.
    t.js("h.addEventListener('keydown', e => { if (e.key === 'Enter') e.preventDefault(); }); ''");
    let before = html(&mut t);
    t.key(Key::Enter);
    assert_eq!(html(&mut t), before);
    // El anfitrion sabe que se puede escribir (para el IME).
    t.tick(16);
    assert_eq!(t.host.text_input.last(), Some(&true));
}

#[test]
fn el_cursor_se_pinta_y_parpadea() {
    let mut t = editor("ab<div><br></div>", "getSelection().collapse(h.lastChild, 0)");
    t.tick(16);
    let bars = |t: &mut Test| {
        let list = t.paint();
        fills(&list, rsm_gfx::Color::BLACK).into_iter().filter(|r| r.w <= 2.0 && r.h > 10.0).map(|r| (r.x as i32, r.y as i32)).collect::<Vec<_>>()
    };
    assert_eq!(bars(&mut t), [(0, 20)], "en la linea vacia");
    t.tick(600);
    assert!(bars(&mut t).is_empty(), "apagado");
    t.js("h.blur(); ''");
    t.tick(600);
    assert!(bars(&mut t).is_empty(), "sin foco no hay cursor");
}

#[test]
fn la_seleccion_de_un_campo_va_al_paso_de_selection_start_y_end() {
    let mut t = page(
        "<input id=i value=abcdef><script>var v = []; i.addEventListener('selectionchange', e => v.push(i.selectionStart + '-' + i.selectionEnd)); i.addEventListener('select', () => v.push('select'));</script>",
    );
    let at = |t: &mut Test| t.js("i.selectionStart + ' ' + i.selectionEnd + ' ' + i.selectionDirection");
    t.click_on("i");
    t.key(Key::Home);
    assert_eq!(at(&mut t), "0 0 forward");
    t.settle();
    t.js("v.length = 0; ''");
    t.key(Key::Right).settle();
    t.key_with(Key::Right, SHIFT).settle();
    t.key_with(Key::Right, SHIFT).settle();
    assert_eq!(at(&mut t), "1 3 forward");
    assert_eq!(t.js("v.join()"), "1-1,1-2,select,1-3,select");
    // Escribir en medio: el oyente de `input` ve el cursor donde esta, no al final.
    t.js("var seen = []; i.addEventListener('input', () => seen.push(i.selectionStart)); ''");
    t.text("X");
    assert_eq!((t.value("i"), t.js("seen.join()"), at(&mut t)), ("aXdef".into(), "2".into(), "2 2 forward".into()));
    // Lo que fija un script es donde escribe el usuario.
    t.js("i.setSelectionRange(3, 5, 'backward'); ''");
    assert_eq!(at(&mut t), "3 5 backward");
    t.key_with(Key::Left, SHIFT);
    assert_eq!(at(&mut t), "2 5 backward");
    t.js("i.setSelectionRange(1, 1); ''");
    t.text("Y");
    assert_eq!(t.value("i"), "aYXdef");
    // La seleccion del documento, mientras, queda delante del campo.
    assert_eq!(t.js("getSelection().anchorNode.nodeName + ' ' + String(getSelection())"), "BODY ");
}

#[test]
fn un_campo_dentro_de_un_editable_tiene_su_teclado() {
    let mut t = page("<div id=h contenteditable>ab<input id=i value=cd></div>");
    t.click_on("i");
    t.key(Key::Home);
    t.text("x");
    t.key(Key::Right);
    t.key(Key::Backspace);
    assert_eq!((t.value("i"), t.js("h.firstChild.data")), ("xd".into(), "ab".into()));
}

#[test]
fn copiar_de_la_pagina_lleva_tambien_html() {
    let mut t = page(
        "<p id=p onclick=x()>uno <b>dos <a href='/ruta' onmouseover=x()>tres</a></b> <a href='javascript:alert(1)'>&lt;4&gt;</a>\
         <span style='display:none'>oculto</span><script>var s = 1;</script> <img src='i.png' alt='\"f\"'> fin</p>\
         <ul><li>cero</li><li>uno</li></ul><input id=i value=campo>",
    );
    t.js("getSelection().selectAllChildren(p)");
    edit(&mut t, EditCommand::Copy);
    let (text, html) = last_copy(&t);
    assert_eq!(text, "uno dos tres <4> fin");
    assert_eq!(
        html,
        "uno <b>dos <a href=\"https://example.test/ruta\">tres</a></b> <a>&lt;4&gt;</a> <img src=\"https://example.test/dir/i.png\" alt=\"&quot;f&quot;\"> fin"
    );
    // Parte de un texto lleva el formato que la rodea.
    t.js("const x = p.querySelector('a').firstChild; getSelection().setBaseAndExtent(x, 1, x, 3)");
    edit(&mut t, EditCommand::Copy);
    assert_eq!(last_copy(&t), ("re".into(), "<b><a href=\"https://example.test/ruta\">re</a></b>".into()));
    // Dos elementos de una lista llevan la lista.
    t.js("const l = document.querySelectorAll('li'); getSelection().setBaseAndExtent(l[0].firstChild, 0, l[1].firstChild, 3)");
    edit(&mut t, EditCommand::Copy);
    assert_eq!(last_copy(&t).1, "<ul><li>cero</li><li>uno</li></ul>");
    // De un campo sale solo texto.
    t.click_on("i");
    edit(&mut t, EditCommand::SelectAll);
    edit(&mut t, EditCommand::Copy);
    assert_eq!(last_copy(&t), ("campo".into(), String::new()));
}

fn last_copy(t: &Test) -> (String, String) {
    let c = t.host.clipboard_writes.last().map(|w| w.2.clone()).unwrap_or_default();
    (c.text.unwrap_or_default(), c.html.unwrap_or_default())
}

#[test]
fn cancelar_la_tecla_deja_la_orden_sin_hacer() {
    let mut t = editor("hola", "addEventListener('keydown', e => { L.push('k ' + e.key); e.preventDefault(); }); getSelection().collapse(h.firstChild, 1)");
    ctrl(&mut t, b'A');
    edit(&mut t, EditCommand::SelectAll);
    assert_eq!((t.js("S()"), log(&mut t)), ("#0:1 #0:1".into(), "k a".into()));
    // La misma orden sin tecla (un menu) si se hace.
    edit(&mut t, EditCommand::SelectAll);
    assert_eq!(t.js("String(getSelection())"), "hola");
}

/// Lo que Chrome 159 deja al borrar desde el principio de una linea.
#[test]
fn borrar_desde_el_principio_de_una_linea() {
    for (to, want) in
        [("h.lastChild.firstChild, 2", "<div>ndo</div>"), ("h.lastChild.firstChild, 0", "<div>mundo</div>"), ("h.lastChild.firstChild, 5", "<br>")]
    {
        let mut t = editor("hola<div>mundo</div>", &format!("getSelection().setBaseAndExtent(h.firstChild, 0, {to})"));
        t.key(Key::Delete);
        assert_eq!(html(&mut t), want, "{to}");
    }
}

/// Donde se pintan las lineas de un pixel de ancho: el cursor.
fn carets(t: &mut Test) -> Vec<(f32, f32)> {
    let number = |s: &str, key: &str| s.split_once(key).and_then(|(_, r)| r.split([',', ' ']).next()?.parse::<f32>().ok());
    t.paint()
        .items
        .iter()
        .map(|i| format!("{i:?}"))
        .filter(|s| s.starts_with("Rect {") && s.contains("w: 1.0,"))
        .filter_map(|s| number(&s, "x: ").zip(number(&s, "y: ")))
        .collect()
}

/// Un editor dentro de un componente con sombra, como lo usan los que miran `shadowRoot.getSelection`.
fn shadow_editor(inner: &str) -> Test {
    page(&format!(
        "<div id=host></div><script>var sr = host.attachShadow({{mode: 'open'}}); sr.innerHTML = '<style>div{{font:16px/20px monospace;margin:0}}</style><div id=h contenteditable>{inner}</div>';\
         var h = sr.getElementById('h'); var St = () => {{ const s = sr.getSelection(); return (s.anchorNode.data ?? s.anchorNode.localName) + ':' + s.anchorOffset + ' ' + String(s); }};</script>"
    ))
}

#[test]
fn escribir_dentro_de_una_sombra() {
    let mut t = shadow_editor("abc<br>def");
    t.click(400, 10);
    assert_eq!(t.js("[St(), document.activeElement.id, sr.activeElement.id].join()"), "abc:3 ,host,h");
    t.text("x");
    t.key(Key::Down);
    t.text("y");
    t.key(Key::Enter);
    t.key(Key::Backspace);
    t.key(Key::Left);
    t.text("w");
    assert_eq!(t.js("h.innerHTML"), "abcx<br>defwy");
    t.key_with(Key::Left, SHIFT);
    ctrl(&mut t, b'B');
    assert_eq!(t.js("h.innerHTML + ' ' + St()"), "abcx<br>def<b>w</b>y w:0 w");
    edit(&mut t, EditCommand::SelectAll);
    edit(&mut t, EditCommand::Copy);
    assert_eq!(last_copy(&t).0, "abcx\ndefwy");
    edit(&mut t, EditCommand::Cut);
    assert_eq!(t.js("h.innerHTML"), "<br>");
    edit(&mut t, EditCommand::Undo);
    assert_eq!(t.js("h.textContent"), "abcxdefwy");
}

#[test]
fn el_cursor_en_una_sombra_se_pinta_y_design_mode_no_entra() {
    let mut t = shadow_editor("ab");
    t.click(400, 10);
    assert_eq!(carets(&mut t).len(), 1);
    t.js("document.designMode = 'on'; const p = document.createElement('p'); p.textContent = 'sombra'; sr.append(p); window.q = p; ''");
    assert_eq!(t.js("q.isContentEditable"), "false");
}

#[test]
fn un_componente_sin_hijos_es_una_pieza_para_el_cursor() {
    let mut t = editor(
        "ab<x-chip></x-chip>cd",
        "const c = h.querySelector('x-chip'); c.attachShadow({mode: 'open'}).innerHTML = '@ana'; getSelection().collapse(h.firstChild, 2)",
    );
    t.key(Key::Right);
    assert_eq!(t.js("S()"), "#2:0 #2:0");
    t.key(Key::Right);
    assert_eq!(t.js("S()"), "#2:1 #2:1");
}

#[test]
fn el_cursor_y_la_pulsacion_siguen_las_transformaciones() {
    // `monospace` de 20 px: 12 px por letra antes de escalar.
    let mut t = page(
        "<style>body{margin:0}#c{transform:translate(100px,40px) scale(2);transform-origin:0 0;width:200px}#h{font:20px/20px monospace;width:200px}</style>\
         <div id=c><div id=h contenteditable>abcdef</div></div><script>var h = document.getElementById('h'); h.focus();</script>",
    );
    // La frontera entre la `c` y la `d` queda en 100 + 3 * 12 * 2.
    t.click(172, 60);
    t.text("X");
    assert_eq!(t.js("h.textContent"), "abcXdef");
    let at = carets(&mut t);
    assert!(at.len() == 1 && at[0].0 > 172.0 && at[0].1 > 30.0, "{at:?}");
}

/// Un editor en una sombra cerrada y una pagina que mira por todas las salidas.
const CLOSED: &str = r#"<style>body{margin:0;font:16px/20px monospace}p{margin:0;height:20px}</style><p>antes</p><div id=host></div><p id=after>despues</p><input id=out><script>
var sr = host.attachShadow({mode: 'closed'});
sr.innerHTML = '<style>div{margin:0;width:300px}</style><div id=h contenteditable>abc<br>def</div><button id=b>b</button>';
var h = sr.getElementById('h'), inner = [], outer = [], saved = [], leaks = [], seen = 0;
// Un nodo de dentro de la sombra, lo entregue quien lo entregue.
const dentro = n => n instanceof Node && n !== host && n.getRootNode() !== document;
const mira = (de, ...nodes) => { for (const n of nodes) { seen++; if (dentro(n)) leaks.push(de + ' ' + (n.data ?? n.localName)); } };
const rangos = (de, list) => { for (const r of list) mira(de, r.startContainer, r.endContainer); };
window.mirar = de => {
  const s = getSelection();
  mira(de + ' seleccion', s.anchorNode, s.focusNode);
  if (s.rangeCount) { const r = s.getRangeAt(0); mira(de + ' rango', r.startContainer, r.endContainer, r.commonAncestorContainer); }
  rangos(de + ' compuesto', s.getComposedRanges());
  rangos(de + ' compuesto sin raices', s.getComposedRanges({shadowRoots: []}));
  mira(de + ' activo', document.activeElement, document.elementFromPoint(10, 30), ...document.elementsFromPoint(10, 30));
};
for (const t of ['selectionchange', 'selectstart', 'beforeinput', 'input', 'keydown', 'keyup', 'focus', 'blur', 'focusin', 'focusout', 'mouseover', 'mouseout', 'pointerover', 'mousedown', 'click', 'copy']) {
  document.addEventListener(t, e => {
    saved.push(e);
    mira(t, e.target, e.srcElement, e.relatedTarget, e.currentTarget, ...e.composedPath());
    if (e.getTargetRanges) rangos(t + ' getTargetRanges', e.getTargetRanges());
    mirar(t);
  }, true);
}
h.addEventListener('beforeinput', e => { rangos('dentro', []); inner.push(e.getTargetRanges().map(r => r.startContainer.data).join()); });
host.addEventListener('beforeinput', e => outer.push(e.getTargetRanges().length));
window.guardados = () => { for (const e of saved) { mira('despues ' + e.type, e.target, e.relatedTarget, ...e.composedPath()); if (e.getTargetRanges) rangos('despues', e.getTargetRanges()); } };
</script>"#;

#[test]
fn nada_de_una_sombra_cerrada_sale_a_la_pagina() {
    let mut t = page(CLOSED);
    t.click(100, 30);
    t.text("x");
    t.key_with(Key::Left, SHIFT);
    t.key_with(Key::Left, SHIFT);
    t.js("mirar('seleccionado'); ''");
    ctrl(&mut t, b'A');
    edit(&mut t, EditCommand::SelectAll);
    edit(&mut t, EditCommand::Copy);
    ctrl(&mut t, b'B');
    // Salir a la pagina y volver.
    t.click(100, 90);
    t.click(100, 30);
    // El foco pasa de dentro a un campo de fuera: su `relatedTarget` es el anfitrion.
    t.js("out.focus(); ''");
    // `selectionchange` va en la cola de tareas.
    t.tick(20);
    t.js("mirar('al final'); guardados(); ''");
    assert_eq!(t.js("leaks.slice(0, 8).join('; ')"), "");
    // La prueba sabe reconocer un nodo de dentro.
    assert_eq!(t.js("[dentro(h), dentro(h.firstChild), dentro(host)].join()"), "true,true,false");
    assert_eq!(t.js("String(saved.some(e => e.type === 'focusin' && e.target === out && e.relatedTarget === host))"), "true");
    // La prueba ha visto de verdad cada clase de evento.
    assert_eq!(t.js("String(seen > 200) + ' ' + ['selectionchange','beforeinput','input','keydown','focusin','focusout','mouseover','click','copy'].filter(t => !saved.some(e => e.type === t)).join()"), "true ");
    // Dentro si se ve; desde el anfitrion, ningun rango.
    assert_eq!(t.js("inner[0] + ' ' + outer[0]"), "abc 0");
}

#[test]
fn la_seleccion_de_fuera_apunta_al_anfitrion_y_la_de_la_raiz_ve_dentro() {
    let mut t = page(CLOSED);
    t.click(100, 30);
    t.key_with(Key::Left, SHIFT);
    let outer = "(() => { const s = getSelection(), r = s.getRangeAt(0), n = x => x.id || x.data || x.localName; return [n(s.anchorNode) + s.anchorOffset, n(s.focusNode) + s.focusOffset, s.rangeCount, s.type, s.isCollapsed, String(s), r.startOffset, r.endOffset, r === s.getRangeAt(0)].join(); })()";
    // Como Chrome: el punto del anfitrion, pero con el texto y el tipo de verdad.
    assert_eq!(t.js(outer), "body1,body1,1,Range,true,c,1,1,true");
    let composed = "(() => { const n = x => x.data || x.localName, s = getSelection(); const f = r => n(r.startContainer) + r.startOffset + ' ' + n(r.endContainer) + r.endOffset; return f(s.getComposedRanges()[0]) + ' | ' + f(s.getComposedRanges({shadowRoots: [sr]})[0]); })()";
    assert_eq!(t.js(composed), "body1 body2 | abc2 abc3");
    assert_eq!(t.js("(() => { const s = sr.getSelection(); return [s === sr.getSelection(), s === getSelection(), s.anchorNode.data, s.anchorOffset, s.focusOffset, s.rangeCount, s.isCollapsed, s.getRangeAt(0).startContainer.data].join(); })()"), "true,false,abc,3,2,1,false,abc");
    // Quitar el rango que se dio quita la seleccion.
    assert_eq!(t.js("const s = getSelection(); s.removeRange(s.getRangeAt(0)); [s.rangeCount, sr.getSelection().rangeCount, sr.getSelection().anchorNode, sr.getSelection().type].join()"), "0,0,,None");
    // Fuera de la raiz, la suya no ve nada.
    t.js("getSelection().selectAllChildren(after); ''");
    assert_eq!(t.js("[sr.getSelection().rangeCount, sr.getSelection().anchorNode, getSelection().anchorNode.id].join()"), "0,,after");
    // Con sombra abierta, igual.
    t.js("const d = document.createElement('div'); document.body.append(d); window.open_ = d.attachShadow({mode: 'open'}); open_.innerHTML = '<p>zz</p>'; open_.getSelection().setBaseAndExtent(open_.firstChild.firstChild, 0, open_.firstChild.firstChild, 1); ''");
    assert_eq!(t.js("[getSelection().anchorNode === document.body, open_.getSelection().anchorNode.data].join()"), "true,zz");
}

/// Los saltos de linea de lo copiado, medidos en Chrome 159 con `Selection.toString()`.
#[test]
fn los_br_de_lo_copiado_como_chrome() {
    let cases = [
        ("abc<br>def", "abc\ndef"),
        ("abc<br>", "abc"),
        ("<div>abc<br></div><div>def</div>", "abc\ndef"),
        ("<div><br></div>", ""),
        ("hola<div><br></div>mundo", "hola\n\nmundo"),
        ("abc<br><br>def", "abc\n\ndef"),
        ("abc<br><br>", "abc\n"),
        ("<div>a</div><div><br></div><div>b</div>", "a\n\nb"),
        ("a<span><br></span>", "a"),
        ("<b>a<br></b>b", "a\nb"),
        ("<span>a</span><br>", "a"),
        ("a<br> <div>b</div>", "a\nb"),
        ("<div>a</div><br><div>b</div>", "a\n\nb"),
        ("<br>abc", "\nabc"),
        ("a<br><span></span>", "a"),
        ("<div>a<br> </div>b", "a\nb"),
        ("a<br style=display:none>b", "ab"),
        ("<ul><li>a<br></li><li>b</li></ul>", "a\nb"),
    ];
    for (html, want) in cases {
        let mut t = editor(html, "getSelection().selectAllChildren(h)");
        edit(&mut t, EditCommand::Copy);
        let got = last_copy(&t).0;
        assert_eq!(got, want, "{html}");
    }
    // Acabando detras de un `<br>` con mas linea despues, el salto si sale.
    let mut t = editor("abc<br>def", "getSelection().setBaseAndExtent(h, 0, h, 2)");
    edit(&mut t, EditCommand::Copy);
    assert_eq!(last_copy(&t).0, "abc\n");
}

#[test]
fn los_scripts_internos_no_llaman_a_nada_de_la_pagina() {
    // Sin el registro de los demas casos, que es codigo de la pagina.
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><meta charset=utf-8><style>body{margin:0;font:16px/20px monospace}p{margin:0}</style><div id=w></div><button>fuera</button>");
    t.js(common::TRAPS);
    // El editable vive en una sombra cerrada: nada de la pagina alcanza sus nodos.
    t.js("var root = w.attachShadow({ mode: 'closed' }); root.innerHTML = '<div id=h contenteditable><p>ab</p><p>cd</p></div>';
        var h = root.firstChild, D = document, exec = D.execCommand, qs = D.queryCommandState, qv = D.queryCommandValue, qe = D.queryCommandEnabled;
        var sel = getSelection(), collapse = sel.collapse, run = (c, v) => Ap(exec, D, [c, false, v]);
        var seenBefore = [], ranges = InputEvent.prototype.getTargetRanges, IE = InputEvent, SR = StaticRange, view = gopd(UIEvent.prototype, 'view').get, W = window;
        h.addEventListener('beforeinput', e => { const r = Ap(ranges, e, []); dp(seenBefore, seenBefore.length, { __proto__: null, value: [e instanceof IE, Ap(view, e, []) === W, r.length === 0 || r[0] instanceof SR], writable: true }); });
        h.focus(); Ap(collapse, sel, [h.firstChild.firstChild, 1]); spy(); ''");
    // Lo que escribe y pide el usuario.
    t.text("x");
    t.key(Key::Enter);
    t.key(Key::Backspace);
    t.key(Key::Delete);
    ctrl(&mut t, b'B');
    t.text("y");
    t.key_with(Key::Enter, SHIFT);
    t.input(InputEvent::ImePreedit { text: "k".into(), cursor: None });
    t.input(InputEvent::ImeCommit("\u{304b}".into()));
    t.input(InputEvent::ImeEnd);
    ctrl(&mut t, b'A');
    edit(&mut t, EditCommand::Copy);
    edit(&mut t, EditCommand::Cut);
    let data = Clipboard { text: Some("uno\ndos".into()), html: Some("<b onclick=x>uno</b><p>dos</p>".into()), image: None };
    t.page.edit(&mut t.host, EditCommand::Paste, 1, Some(&data));
    edit(&mut t, EditCommand::Undo);
    edit(&mut t, EditCommand::Redo);
    t.settle();
    // Lo que piden los scripts.
    for command in [
        "selectAll",
        "bold",
        "italic",
        "underline",
        "strikeThrough",
        "superscript",
        "subscript",
        "removeFormat",
        "justifyCenter",
        "justifyLeft",
        "insertUnorderedList",
        "insertOrderedList",
        "indent",
        "outdent",
        "formatBlock",
        "insertParagraph",
        "insertLineBreak",
        "insertHorizontalRule",
        "delete",
        "forwardDelete",
        "undo",
        "redo",
        "copy",
        "cut",
        "unlink",
    ] {
        t.js(&format!("run('selectAll'); run('{command}', 'h2'); ''"));
    }
    t.js("run('selectAll'); run('fontName', 'serif'); run('fontSize', '5'); run('foreColor', '#f00'); run('backColor', '#0f0');
        run('createLink', 'https://a.test/'); run('insertImage', 'x.png'); run('insertText', 'hola'); run('insertHTML', '<p onclick=x>p</p><i>i</i>');
        run('defaultParagraphSeparator', 'p'); run('styleWithCSS', 'true'); run('selectAll'); run('bold'); run('foreColor', '#00f');
        const all = ['bold', 'italic', 'justifyLeft', 'fontName', 'fontSize', 'foreColor', 'backColor', 'formatBlock', 'insertUnorderedList'];
        for (let i = 0; i < all.length; i++) {
            const c = all[i];
            Ap(qs, D, [c]); Ap(qv, D, [c]); Ap(qe, D, [c]);
        }
        try { run('noExiste'); } catch (e) {} ''");
    t.settle();
    let seen = t.js("on = false; seen.join(' ')");
    assert_eq!(seen, "");
    assert_eq!(t.js("String(seenBefore.length > 5 && seenBefore.every(x => x[0] && x[1] && x[2]))"), "true");
    assert!(t.js("h.innerHTML").contains("hola"), "{}", t.js("h.innerHTML"));
}

#[test]
fn los_parrafos_de_lo_copiado_como_chrome() {
    // Lo que da Chrome: tras cada `<p>` que se deja atras, una linea en blanco.
    let cases = [
        ("<p>a</p><p>b</p>", "a\n\nb"),
        ("a<p>b</p>c", "a\nb\n\nc"),
        ("<p>a</p>", "a"),
        ("<p>a</p><p></p><p>b</p>", "a\n\nb"),
        ("<p>a</p><p><br></p><p>b</p>", "a\n\n\n\nb"),
        ("<h1>T</h1><p>a</p>", "T\na"),
        ("<div><p>a</p></div><div>b</div>", "a\n\nb"),
        ("<p>a<br></p><p>b</p>", "a\n\nb"),
        ("<p>a</p>b", "a\n\nb"),
        ("<p>a</p><br>b", "a\n\n\nb"),
        ("<ul><li><p>a</p></li><li>b</li></ul>", "a\n\nb"),
        ("<p>a </p> <p> b</p>", "a\n\nb"),
        ("<p style=display:inline>a</p><p>b</p>", "a\nb"),
        ("<ul><li>a</li></ul><p>b</p>", "a\nb"),
        ("<p>a</p><ul><li>b</li></ul>", "a\n\nb"),
        ("<p>a<span style=display:block>s</span></p><p>b</p>", "a\ns\n\nb"),
        ("<p><span style=display:none>x</span></p><p>b</p>", "b"),
        ("<div>a</div><br>", "a\n"),
        ("<p>a</p><p style=user-select:none>no</p>", "a"),
        ("<p>a</p><div style=display:none>x</div>", "a"),
        ("<p>a</p><div style=visibility:hidden>x</div>", "a"),
        ("<p>a</p><div></div><script>1</script><!-- c -->", "a"),
        ("<p>a</p><br>", "a\n\n"),
        ("<p>a</p><input>", "a\n\n"),
    ];
    for (html, want) in cases {
        let mut t = editor(html, "getSelection().selectAllChildren(h)");
        edit(&mut t, EditCommand::Copy);
        assert_eq!(last_copy(&t).0, want, "{html}");
    }
    // Acabando detras de un bloque, o justo al empezar el siguiente, su salto sale.
    let cases = [
        ("<p>a</p><p>b</p>", "h, 0, h, 1", "a\n\n"),
        ("<p>a</p><p>b</p>", "h, 1, h, 2", "b"),
        ("<p>a</p><p>b</p>", "h, 0, h.lastChild, 0", "a\n\n"),
        ("<div>abc<br></div><div>def</div>", "h, 0, h, 1", "abc\n"),
        ("<div>abc</div><div>def</div>", "h, 0, h, 1", "abc\n"),
        ("<div>abc</div><div>def</div>", "h.firstChild.firstChild, 1, h.firstChild.firstChild, 3", "bc"),
        ("a<p>b</p>c", "h, 0, h, 2", "a\nb\n\n"),
    ];
    for (html, at, want) in cases {
        let mut t = editor(html, &format!("getSelection().setBaseAndExtent({at})"));
        edit(&mut t, EditCommand::Copy);
        assert_eq!(last_copy(&t).0, want, "{html} {at}");
    }
}

#[test]
fn el_texto_de_la_seleccion_cuenta_los_br() {
    let mut t = editor("abc<br>def<br>", "getSelection().selectAllChildren(h)");
    assert_eq!(t.js("JSON.stringify(String(getSelection()))"), "\"abc\\ndef\"");
    // El de un `Range` es el texto del DOM, como en Chrome.
    assert_eq!(t.js("String(getSelection().getRangeAt(0))"), "abcdef");
    t.js("getSelection().setBaseAndExtent(h, 0, h, 2); ''");
    assert_eq!(t.js("JSON.stringify(String(getSelection()))"), "\"abc\\n\"");
}

#[test]
fn las_tablas_de_lo_copiado_como_chrome() {
    // Lo que da Chrome 141: un tabulador entre celdas, un salto entre filas.
    let cases = [
        ("<table><tr><td>a</td><td>b</td></tr></table>", "a\tb"),
        ("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>", "a\tb\nc\td"),
        ("x<table><tr><td>a</td><td>b</td></tr></table>y", "x\na\tb\ny"),
        ("<p>p</p><table><tr><th>h1</th><th>h2</th></tr><tr><td>1</td><td>2</td></tr></table><p>q</p>", "p\n\nh1\th2\n1\t2\nq"),
        ("<table><tr><td></td><td>b</td></tr><tr><td>c</td><td></td></tr></table>", "b\nc\t"),
        ("<table><tr><td>a</td><td></td><td>c</td></tr></table>", "a\t\tc"),
        ("<table><tr></tr><tr><td>a</td></tr></table>", "a"),
        ("<table><tr><td>a</td><td>b</td></tr><tr><td></td><td>d</td></tr></table>", "a\tb\nd"),
        ("<table><thead><tr><td>h</td></tr></thead><tbody><tr><td>b</td></tr></tbody><tfoot><tr><td>f</td></tr></tfoot></table>", "h\nb\nf"),
        ("<table><caption>cap</caption><tr><td>a</td><td>b</td></tr></table>", "cap\na\tb"),
        ("<table>\n  <tr>\n    <td> a </td>\n    <td> b </td>\n  </tr>\n  <tr>\n    <td>c</td>\n    <td>d</td>\n  </tr>\n</table>", "a\tb\nc\td"),
        ("<table><tr><td><p>a</p></td><td><p>b</p></td></tr><tr><td><div>c</div></td><td>d<br>e</td></tr></table>", "a\n\nb\n\nc\nd\ne"),
        ("<table><tr><td>a</td><td style='display:none'>x</td><td>b</td></tr><tr style='display:none'><td>y</td></tr><tr><td>c</td></tr></table>", "a\tb\nc"),
        ("<table><tr><td><table><tr><td>i</td><td>j</td></tr></table></td><td>b</td></tr></table>", "i\tj\nb"),
        (
            "<div style='display:table'><div style='display:table-row'><div style='display:table-cell'>a</div><div style='display:table-cell'>b</div></div><div style='display:table-row'><div style='display:table-cell'>c</div></div></div>",
            "a\tb\nc",
        ),
        ("<span style='display:table-cell'>a</span><span style='display:table-cell'>b</span>", "a\tb"),
        ("<table style='display:block'><tr style='display:block'><td style='display:inline'>a</td><td style='display:inline'>b</td></tr></table>", "ab"),
        ("<table><tr><td colspan=2>ab</td></tr><tr><td>c</td><td>d</td></tr></table>", "ab\nc\td"),
        ("<table><tr><td rowspan=2>r</td><td>b</td></tr><tr><td>c</td></tr></table>", "r\tb\nc"),
        ("<table><tr><td>a</td><td> </td></tr></table>y", "a\t\ny"),
        ("<table><tr><td>a</td><td><div>c</div></td></tr></table>", "a\t\nc"),
        ("<table><tr><td style='visibility:hidden'>h</td><td>b</td></tr></table>", "b"),
        ("a<table></table>b", "a\nb"),
    ];
    for (html, want) in cases {
        let mut t = editor(html, "getSelection().selectAllChildren(h)");
        edit(&mut t, EditCommand::Copy);
        assert_eq!(last_copy(&t).0, want, "{html}");
    }
    // Seleccionando de una celda a otra.
    let two = "<table><tr><td>ab</td><td>cd</td></tr><tr><td>ef</td><td>gh</td></tr></table>";
    let cases = [
        (two, "h.querySelectorAll('td')[0].firstChild, 1, h.querySelectorAll('td')[3].firstChild, 1", "b\tcd\nef\tg"),
        (two, "h.querySelectorAll('td')[0].firstChild, 2, h.querySelectorAll('td')[1].firstChild, 0", "\t"),
    ];
    for (html, at, want) in cases {
        let mut t = editor(html, &format!("getSelection().setBaseAndExtent({at})"));
        edit(&mut t, EditCommand::Copy);
        assert_eq!(last_copy(&t).0, want, "{html} {at}");
    }
}

/// El blanco entre las filas de una tabla escrita con sangrado no esta en ninguna linea:
/// seleccionarla pintaba fuera de la lista de cajas y tiraba la pagina.
#[test]
fn seleccionar_una_tabla_escrita_con_sangrado_la_pinta() {
    let mut t = editor("<table>\n  <tr>\n    <td>a</td>\n  </tr>\n</table>", "getSelection().selectAllChildren(h)");
    t.settle();
    assert_eq!(t.js("String(getSelection().rangeCount)"), "1");
}

#[test]
fn donde_los_espacios_se_guardan_tal_cual_no_se_convierten() {
    // Lo dicen las hojas de estilo (`<pre>`, `plaintext-only`, `white-space`), no el atributo.
    for (inner, host) in [("<pre>a   b</pre>", "true"), ("<div style=white-space:pre-wrap>a   b</div>", "true"), ("<p>a   b</p>", "plaintext-only")] {
        let mut t = page(&format!("<div id=h contenteditable={host}>{inner}</div>"));
        t.js("h.focus(); getSelection().collapse(h.firstChild.firstChild, 3); document.execCommand('delete'); ''");
        assert_eq!(t.js("h.firstChild.textContent"), "a  b", "{inner}");
        t.js("document.execCommand('insertText', false, '  '); ''");
        assert_eq!(t.js("h.firstChild.textContent"), "a    b", "{inner}");
    }
    // Y donde se juntan, al borrar siguen viendose.
    let mut t = page("<div id=h contenteditable><p>a&nbsp; b</p></div>");
    t.js("h.focus(); getSelection().collapse(h.firstChild.firstChild, 4); document.execCommand('delete'); ''");
    assert_eq!(t.js("h.firstChild.textContent.replace(/\\u00a0/g, '_')"), "a__");
}

/// Coloca el cursor (o la seleccion) en el nodo de `path` y ejecuta `ops`. Devuelve el HTML que
/// queda, con `_` por espacio y `~` por espacio de no separacion, y donde queda el cursor. Lo que
/// se espera en las tablas de abajo es lo que da Chrome 159.
const CASE: &str = "<script>
function run(html, path, a, b, ops) {
  const at = p => { let n = h; for (const i of p) n = n.childNodes[i]; return n; };
  h.innerHTML = html; h.focus();
  getSelection().setBaseAndExtent(at(path), a, at(path), b === null ? a : b);
  for (const [c, v] of ops) document.execCommand(c, false, v);
  return shown();
}
function shown() {
  const s = getSelection(), p = [];
  for (let n = s.anchorNode; n && n !== h; n = n.parentNode) p.unshift([...n.parentNode.childNodes].indexOf(n));
  return h.innerHTML.replace(/ /g, '_').replace(/&nbsp;/g, '~').replace(/\\t/g, '\\\\t') + ' [' + p + ']:' + s.anchorOffset;
}
</script>";

/// Cada caso es `(argumentos de run, resultado)`.
fn cases(list: &[(&str, &str)]) {
    let mut t = page(&format!("{CASE}<div id=h contenteditable></div>"));
    let mut wrong = Vec::new();
    for (args, want) in list {
        let got = t.js(&format!("run({args})"));
        if got != *want {
            wrong.push(format!("{args}\n   sale {got}\n   y es {want}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn al_borde_de_un_elemento_se_escribe_donde_chrome() {
    cases(&[
        ("'ab<b>cd</b>', [1, 0], 0, null, [['insertText', 'z']]", "abz<b>cd</b> [0]:3"),
        ("'<b>ab</b>cd', [1], 0, null, [['insertText', 'z']]", "<b>abz</b>cd [0,0]:3"),
        ("'<b>ab</b><i>cd</i>', [1, 0], 0, null, [['insertText', ' ']]", "<b>ab~</b><i>cd</i> [0,0]:3"),
        ("'ab <span>cd</span>', [1, 0], 0, null, [['insertText', ' ']]", "ab~~<span>cd</span> [0]:4"),
        ("'ab<span style=\"white-space:pre\">  </span>cd', [2], 0, null, [['insertText', ' ']]", "ab<span_style=\"white-space:pre\">___</span>cd [1,0]:3"),
        // Nunca al final de un enlace, ni dentro de lo que no se edita.
        ("'<a href=\"h\">ab</a>cd', [0, 0], 2, null, [['insertText', 'z']]", "<a_href=\"h\">ab</a>zcd [1]:1"),
        ("'ab<a href=\"h\">cd</a>', [1, 0], 0, null, [['insertText', 'z']]", "abz<a_href=\"h\">cd</a> [0]:3"),
        ("'<div>ab</div><b>cd</b>', [1, 0], 0, null, [['insertText', 'z']]", "<div>ab</div><b>zcd</b> [1,0]:1"),
        // Lo que sustituye a una seleccion se queda donde estaba.
        ("'ab<b>cd</b>', [1, 0], 0, 1, [['insertText', 'z']]", "ab<b>zd</b> [1,0]:1"),
    ]);
}

#[test]
fn los_espacios_al_borde_de_un_texto_se_ven() {
    cases(&[
        ("'ab<img>', [0], 2, null, [['insertText', ' ']]", "ab~<img> [0]:3"),
        ("'<img>cd', [1], 0, null, [['insertText', ' ']]", "<img>~cd [1]:1"),
        // Al partir la linea, los de los dos lados del corte.
        ("'ab  cd', [0], 2, null, [['insertLineBreak']]", "ab<br>~cd [2]:0"),
        ("'ab cd', [0], 2, null, [['insertParagraph'], ['insertText', 'x']]", "ab<div>x_cd</div> [1,0]:1"),
    ]);
}

#[test]
fn el_tabulador_va_en_un_span_que_lo_conserva() {
    let span = "<span_style=\"white-space:pre\">";
    let tab = |args: &str, want: &str| cases(&[(args, &want.replace("<S>", span))]);
    tab("'abcd', [0], 2, null, [['insertText', '\\t']]", "ab<S>\\t</span>cd [1,0]:1");
    tab("'ab', [0], 2, null, [['insertText', '\\t'], ['insertText', '\\t']]", "ab<S>\\t\\t</span> [1,0]:2");
    tab("'ab', [0], 2, null, [['insertText', '\\t'], ['insertText', 'c']]", "ab<S>\\t</span>c [2]:1");
    tab("'ab', [0], 2, null, [['insertText', '\\t'], ['insertText', ' ']]", "ab<S>\\t</span>~ [2]:1");
    tab("'<pre>ab</pre>', [0, 0], 2, null, [['insertText', '\\t']]", "<pre>ab<S>\\t</span></pre> [0,1,0]:1");
}

#[test]
fn al_borrar_se_van_los_elementos_que_quedan_vacios() {
    cases(&[
        ("'ab<b>x</b>cd', [1, 0], 0, 1, [['delete']]", "abcd [0]:2"),
        ("'ab <b>x</b> cd', [2], 0, null, [['delete']]", "ab_~cd [0]:3"),
        ("'ab <b>x</b> cd', [0], 3, null, [['forwardDelete']]", "ab_~cd [0]:3"),
        ("'a<span class=\"k\">x</span>b', [1, 0], 0, 1, [['delete']]", "ab [0]:1"),
        ("'a<a href=\"h\">x</a>b', [1, 0], 0, 1, [['delete']]", "ab [0]:1"),
        ("'ab <b>x</b> cd', [1, 0], 0, 1, [['delete'], ['delete']]", "ab~cd [0]:2"),
        ("'ab <b>x</b> cd', [1, 0], 0, 1, [['delete'], ['insertText', 'z']]", "ab_<b>z</b>~cd [1,0]:1"),
    ]);
    // Borrando de un elemento a otro.
    let mut t = page(&format!("{CASE}<div id=h contenteditable></div>"));
    let mut over = |html: &str, from: &str, a: u8, to: &str, b: u8, op: &str| {
        t.js(&format!(
            "(() => {{ const at = p => p.reduce((n, i) => n.childNodes[i], h);
            h.innerHTML = '{html}'; h.focus(); getSelection().setBaseAndExtent(at({from}), {a}, at({to}), {b});
            document.execCommand({op}); return shown(); }})()"
        ))
    };
    let delete = "'delete'";
    assert_eq!(over("ab <b>cd</b> ef <i>gh</i> ij", "[1, 0]", 0, "[3, 0]", 2, delete), "ab_~ij [0]:3");
    assert_eq!(over("ab <b>cd ef</b> gh", "[0]", 2, "[1, 0]", 2, delete), "ab<b>~ef</b>_gh [0]:2");
    assert_eq!(over("<p>ab cd</p><p>ef gh</p>", "[0, 0]", 3, "[1, 0]", 3, delete), "<p>ab_gh</p> [0,0]:3");
    assert_eq!(over("<p>ab </p><p> cd</p>", "[0, 0]", 2, "[1, 0]", 1, delete), "<p>abcd</p> [0,0]:2");
    assert_eq!(over("<p>ab</p><p>cd</p>", "[0, 0]", 1, "[1, 0]", 1, "'insertText', false, 'z'"), "<p>azd</p> [0,0]:2");
}

#[test]
fn juntar_bloques_como_chrome() {
    let back = |html: &str, path: &str, a: u8, want: &str| cases(&[(&format!("'{html}', {path}, {a}, null, [['delete']]"), want)]);
    let fwd = |html: &str, path: &str, a: u8, want: &str| cases(&[(&format!("'{html}', {path}, {a}, null, [['forwardDelete']]"), want)]);
    back("<p>ab</p><p>cd</p>", "[1, 0]", 0, "<p>abcd</p> [0,0]:2");
    // Los espacios de los extremos, que no se veian, se van.
    back("<p>ab </p><p> cd</p>", "[1, 0]", 0, "<p>abcd</p> [0,0]:2");
    back("ab<div>cd</div>", "[1, 0]", 0, "abcd [0]:2");
    back("<div>ab</div>cd", "[1]", 0, "<div>abcd</div> [0,0]:2");
    back("<p>ab<b>x</b></p><p><i>y</i>cd</p>", "[1, 0, 0]", 0, "<p>ab<b>x</b><i>y</i>cd</p> [0,1,0]:1");
    back("<ul><li>ab</li></ul><p>cd</p>", "[1, 0]", 0, "<ul><li>abcd</li></ul> [0,0,0]:2");
    back("<p>ab</p><p><br></p>", "[1]", 0, "<p>ab</p> [0,0]:2");
    back("<p>ab</p><blockquote><p>cd</p></blockquote>", "[1, 0, 0]", 0, "<p>abcd</p> [0,0]:2");
    back("ab<br><br>cd", "[3]", 0, "ab<br>cd [2]:0");
    back("<p>ab</p><hr><p>cd</p>", "[2, 0]", 0, "<p>ab</p><p>cd</p> [1,0]:0");
    back(
        "<table><tbody><tr><td>ab</td><td>cd</td></tr></tbody></table>",
        "[0, 0, 0, 1, 0]",
        0,
        "<table><tbody><tr><td>ab</td><td>cd</td></tr></tbody></table> [0,0,0,1,0]:0",
    );
    back("<p>ab</p> <p>cd</p>", "[2, 0]", 0, "<p>abcd</p> [0,0]:2");
    back("<p>ab <b>x </b></p><p> <i> y</i></p>", "[1, 0]", 0, "<p>ab_<b>x</b><i>y</i></p> [0,1,0]:1");
    back("<pre>ab </pre><pre> cd</pre>", "[1, 0]", 0, "<pre>ab__cd</pre> [0,0]:3");
    back("<ul><li>ab</li><li><br></li></ul>", "[0, 1]", 0, "<ul><li>ab</li></ul> [0,0,0]:2");
    fwd("<p>ab</p><p>cd</p>", "[0, 0]", 2, "<p>abcd</p> [0,0]:2");
    fwd("ab<div>cd</div>", "[0]", 2, "abcd [0]:2");
    fwd("<ul><li>ab</li><li>cd</li></ul>", "[0, 0, 0]", 2, "<ul><li>abcd</li></ul> [0,0,0]:2");
}

#[test]
fn el_salto_de_linea_deja_el_cursor_en_el_texto_de_despues() {
    cases(&[
        ("'ab', [0], 0, null, [['insertLineBreak']]", "<br>ab [1]:0"),
        ("'ab', [0], 1, null, [['insertLineBreak']]", "a<br>b [2]:0"),
        ("'<pre>ab</pre>', [0, 0], 1, null, [['insertLineBreak']]", "<pre>a<br>b</pre> [0,2]:0"),
        ("'ab', [0], 2, null, [['insertLineBreak'], ['insertText', 'c']]", "ab<br>c [2]:1"),
    ]);
}

#[test]
fn el_formato_pedido_o_borrado_sigue_donde_chrome() {
    cases(&[
        // Sigue al partir la linea; lo olvidan las demas ordenes.
        ("'ab', [0], 2, null, [['bold'], ['insertParagraph'], ['insertText', 'x']]", "ab<div><b>x</b></div> [1,0,0]:1"),
        ("'abc', [0], 1, null, [['bold'], ['forwardDelete'], ['insertText', 'x']]", "axc [0]:2"),
        ("'ab', [0], 2, null, [['bold'], ['justifyCenter'], ['insertText', 'x']]", "<div_style=\"text-align:_center;\">abx</div> [0,0]:3"),
        ("'ab', [0], 2, null, [['superscript'], ['subscript'], ['insertText', 'x']]", "ab<sub>x</sub> [1,0]:1"),
        // Lo que se escribe tras borrar un texto lleva el estilo que tenia.
        ("'a<sub>b</sub>c', [1, 0], 0, 1, [['delete'], ['insertText', 'x']]", "a<sub>x</sub>c [1,0]:1"),
        (
            "'a<span style=\"background-color: rgb(255, 0, 0);\">b</span>c', [1, 0], 0, 1, [['delete'], ['insertText', 'x']]",
            "a<span_style=\"background-color:_rgb(255,_0,_0);\">x</span>c [1,0]:1",
        ),
    ]);
}

#[test]
fn casos_de_borde_de_borrar_e_insertar_como_chrome() {
    cases(&[
        // Si de lo que daba el estilo a lo borrado queda algo, se escribe sin el.
        ("'abc<b><i>def</i></b>ghi', [0], 3, null, [['forwardDelete'], ['forwardDelete'], ['insertText', 'x']]", "abcx<b><i>f</i></b>ghi [0]:4"),
        // El cursor no se mete en lo que no se edita.
        (
            "'<b><span contenteditable=\"false\">abc</span>X</b>', [0, 1], 1, null, [['delete'], ['insertText', 'Y']]",
            "<b><span_contenteditable=\"false\">abc</span>Y</b> [0,1]:1",
        ),
        // Un enlace sin `href` no es un enlace.
        ("'<a>ab</a>cd', [1], 0, null, [['insertText', 'z']]", "<a>abz</a>cd [0,0]:3"),
        // Al quitar una imagen, los espacios de detras se vuelven a escribir.
        ("'a<img>&nbsp;&nbsp;&nbsp;b', [2], 0, null, [['delete']]", "a~_~b [0]:1"),
        ("'a&nbsp;&nbsp;&nbsp;<img>b', [0], 4, null, [['forwardDelete']]", "a~~~b [0]:4"),
        // Junto a un bloque sin nada.
        ("'<p><br></p><p><br></p>', [1], 0, null, [['delete']]", "<p><br></p> [0]:0"),
        ("'<p>x<br></p><p><br></p>', [1], 0, null, [['delete']]", "<p>x</p> [0,0]:1"),
        ("'<p><br><br></p><p><br></p>', [1], 0, null, [['delete']]", "<p><br><br></p> [0]:1"),
        ("'<ol><li>ab</li></ol><br>', [0, 0, 0], 2, null, [['forwardDelete']]", "<ol><li>ab</li></ol> [0,0,0]:2"),
        // Partiendo al principio de la linea, lo que sigue no cambia.
        ("'<div> ab</div>', [0, 0], 0, null, [['insertParagraph']]", "<div><br></div><div>_ab</div> [1,0]:0"),
        ("'<div>a&nbsp;&nbsp;&nbsp;b</div>', [0, 0], 2, null, [['insertParagraph']]", "<div>a~</div><div>~~b</div> [1,0]:0"),
    ]);
    // Borrando de un elemento de lista a otro no se va la lista entera (antes lanzaba).
    let mut t = page(&format!("{CASE}<div id=h contenteditable></div>"));
    let got = t.js("(() => { h.innerHTML = '<ul><li>abc</li><li>def</li></ul>'; h.focus();
        const ul = h.firstChild; getSelection().setBaseAndExtent(ul.firstChild.firstChild, 0, ul.lastChild.firstChild, 3);
        return document.execCommand('delete') + ' ' + shown(); })()");
    assert_eq!(got, "true <ul><li><br></li></ul> [0,0]:0");
}

/// Un editable en linea conserva su ultimo salto, y vacio no necesita ninguno.
#[test]
fn un_editable_en_linea_conserva_su_salto_final() {
    let mut t = page("<span id=h contenteditable style=white-space:pre></span>");
    for (html, want) in [("<br>", "abc<br>"), ("\\n", "abc\\n"), ("", "abc")] {
        let got = t.js(&format!(
            "h.innerHTML = '{html}'; h.focus(); getSelection().collapse(h, 0);
            for (const c of 'abc') document.execCommand('insertText', false, c); h.innerHTML.replace(/\\n/g, '\\\\n')"
        ));
        assert_eq!(got, want, "{html:?}");
    }
    let got = t.js("h.innerHTML = 'ab'; getSelection().selectAllChildren(h); document.execCommand('delete'); '[' + h.innerHTML + ']'");
    assert_eq!(got, "[]");
}
