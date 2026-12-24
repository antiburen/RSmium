//! `getComputedStyle` de lo que no tiene caja. Los valores esperados son los de Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn page() -> Test {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body { margin: 0; font: 16px Arial }
         #h { display: none; font-size: 20px; --v: 5px; --c: green }
         #a { width: 50%; height: auto; margin: auto; margin-left: 10%; padding-top: 2em; line-height: 1.5; color: var(--c, red); transform: translate(50%, 2em) }
         #a::before { content: 'x'; width: 25% }
         #abs { position: absolute; left: 10%; width: calc(50% - 1em); height: 3rem }
         .big li { font-size: 30px }
         </style>
         <body><div id=h><div id=a><span id=s style='font-size: 150%; width: 10px'>s</span></div><div id=abs></div>
         <ul><li id=li>l</li></ul><span id=float style='float: left'>f</span><div style='display: flex'><span id=hiddenitem>i</span></div></div>
         <select><option id=op>o</option></select><div id=host><i id=unslotted>u</i></div><p id=plain>p</p>
         <script>var $ = id => document.getElementById(id);
         var cs = (e, p, ...names) => { const s = getComputedStyle(typeof e === 'string' ? $(e) : e, p); return names.map(n => s.getPropertyValue(n)).join('|') };
         $('host').attachShadow({ mode: 'open' }).innerHTML = '<b>sombra</b>';</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t
}

#[test]
fn elements_inside_display_none_have_computed_values() {
    let mut t = page();
    assert_eq!(
        t.js("cs('a', null, 'display', 'width', 'height', 'margin-left', 'margin-top', 'padding-top', 'line-height', 'font-size', 'color', '--v', 'transform', 'min-width')"),
        "block|50%|auto|10%|auto|40px|30px|20px|rgb(0, 128, 0)|5px|none|0px"
    );
    assert_eq!(t.js("cs('s', null, 'display', 'width', 'font-size', 'line-height')"), "inline|10px|30px|45px");
    assert_eq!(t.js("cs('abs', null, 'width', 'height', 'left')"), "calc(50% - 20px)|48px|10%");
    assert_eq!(
        t.js("cs('li', null, 'display', 'font-size') + ' ' + cs('float', null, 'display') + ' ' + cs('hiddenitem', null, 'display', 'min-width')"),
        "list-item|20px block block|0px"
    );
    assert_eq!(t.js("cs('op', null, 'display')"), "block");
    assert_eq!(t.js("cs(document.querySelector('style'), null, 'display') + cs(document.head, null, 'display')"), "nonenone");
    assert_eq!(t.js("getComputedStyle($('a')).length > 0"), "true");
}

#[test]
fn out_of_the_rendered_tree_there_is_no_style() {
    let mut t = page();
    assert_eq!(t.js("cs('unslotted', null, 'display', 'width')"), "|");
    assert_eq!(t.js("const d = document.createElement('div'); d.style.width = '5px'; cs(d, null, 'display', 'width') + getComputedStyle(d).length"), "|0");
    // La sombra interna de `<audio>` no tiene ranuras.
    assert_eq!(
        t.js("const a = document.body.appendChild(document.createElement('audio')); cs(a.appendChild(document.createElement('span')), null, 'display') + '.'"),
        "."
    );
    // Lo demas sigue sabiendo que no se pinta.
    assert_eq!(t.js("[$('a').checkVisibility(), $('a').innerText, $('a').offsetWidth].join()"), "false,s,0");
}

#[test]
fn a_hidden_style_is_computed_again_after_a_change() {
    let mut t = page();
    assert_eq!(
        t.js("var s = getComputedStyle($('a')); var seen = [s.width, s.width]; $('a').style.width = '30%'; seen.push(s.width); seen.join()"),
        "50%,50%,30%"
    );
    assert_eq!(t.js("$('h').style.fontSize = '10px'; s.paddingTop + ' ' + cs('s', null, 'font-size')"), "20px 15px");
    // Con caja es el valor usado, y al volver a ocultarlo, el computado.
    assert_eq!(t.js("$('h').style.display = 'block'; var w = s.width; $('h').style.display = ''; w.endsWith('px') + ' ' + s.width"), "true 30%");
    assert_eq!(t.js("$('a').remove(); [s.width, s.length].join()"), ",0");
}

#[test]
fn pseudo_elements_without_rules_inherit_and_generate_nothing() {
    let mut t = page();
    assert_eq!(t.js("cs('plain', '::before', 'display', 'content', 'width', 'font-size')"), "inline|none|auto|16px");
    assert_eq!(t.js("cs('plain', ':after', 'content') + cs('plain', '::selection', 'display') + '[' + cs('plain', '::foo', 'display') + ']'"), "noneinline[]");
    assert_eq!(t.js("'[' + cs('plain', ':::selection', 'display') + cs('plain', ':::before', 'display') + ']'"), "[]");
}

#[test]
fn hidden_pseudo_elements_take_their_rules() {
    let mut t = page();
    assert_eq!(t.js("cs('a', '::before', 'content', 'width', 'font-size')"), "\"x\"|25%|20px");
    assert_eq!(t.js("cs('s', '::before', 'content', 'display') + ' ' + cs('li', '::marker', 'font-size')"), "none|inline 20px");
}

#[test]
fn what_was_computed_for_siblings_is_dropped_on_any_change() {
    let mut t = page();
    let size = "cs('li', null, 'font-size')";
    assert_eq!(t.js(size), "20px");
    // Una clase en un antepasado.
    assert_eq!(t.js("$('h').className = 'big'; cs('li', null, 'font-size')"), "30px");
    // Una regla nueva en la hoja, sin tocar el documento.
    assert_eq!(t.js("document.styleSheets[0].insertRule('#h li { font-size: 12px !important }'); cs('li', null, 'font-size')"), "12px");
    assert_eq!(t.js("document.styleSheets[0].deleteRule(0); cs('li', null, 'font-size')"), "30px");
    // Mover el elemento a otro sitio oculto.
    assert_eq!(t.js("var li = $('li'); $('s').append(li); cs('li', null, 'font-size', 'color')"), "30px|rgb(0, 128, 0)");
}

/// Lo que cambia sin tocar el arbol (el estado de los campos) tambien vale para lo oculto.
#[test]
fn hidden_fields_follow_their_state() {
    let mut t = page();
    t.js("const st = document.head.appendChild(document.createElement('style')); st.textContent = \
          '#h :checked { width: 1px } #h :checked + b { width: 2px } #h :indeterminate { width: 3px } #h :placeholder-shown { width: 4px } #h :invalid { height: 5px } \
           #plain:focus ~ #late i { width: 6px } #late { display: none }'; \
          $('h').insertAdjacentHTML('beforeend', '<input type=checkbox id=c><b id=b></b><input id=f placeholder=p required value=v><select><option id=o1><option id=o2></select>'); \
          document.body.insertAdjacentHTML('beforeend', '<div id=late><i id=i></i></div>'); $('plain').tabIndex = 0; 0");
    let all = "[cs('c', null, 'width'), cs('b', null, 'width'), cs('f', null, 'width', 'height'), cs('o2', null, 'width'), cs('i', null, 'width')].join(' ')";
    assert_eq!(t.js(all), "auto auto auto|auto auto auto");
    assert_eq!(t.js(&format!("$('c').checked = true; {all}")), "1px 2px auto|auto auto auto");
    assert_eq!(t.js(&format!("$('c').checked = false; $('c').indeterminate = true; {all}")), "3px auto auto|auto auto auto");
    assert_eq!(t.js(&format!("$('c').indeterminate = false; $('f').value = ''; {all}")), "auto auto 4px|5px auto auto");
    assert_eq!(t.js(&format!("$('f').value = 'x'; $('f').setCustomValidity('no'); {all}")), "auto auto auto|5px auto auto");
    assert_eq!(t.js(&format!("$('f').setCustomValidity(''); $('o2').selected = true; {all}")), "auto auto auto|auto 1px auto");
    assert_eq!(t.js(&format!("$('o1').selected = true; $('plain').focus(); {all}")), "auto auto auto|auto auto 6px");
    assert_eq!(t.js(&format!("$('plain').blur(); {all}")), "auto auto auto|auto auto auto");
}
