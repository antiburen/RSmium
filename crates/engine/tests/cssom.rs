//! CSSOM visto por los scripts: clases de las reglas, identidad y listas vivas, `insertRule` y
//! `deleteRule`, `@keyframes`, `@font-face`, `@import`, `CSS` y lo que enumeran los estilos.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Pagina con la hoja `css` y `$`, la hoja para los scripts.
fn page(css: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!(
        "<!DOCTYPE html><style id=s>{css}</style><body style='margin:0'><div id=a></div>
         <script>var $ = document.getElementById('s').sheet; var a = document.getElementById('a');
         function err(f) {{ try {{ f(); return 'no' }} catch (e) {{ return e.name }} }}
         function names(o) {{ const out = []; for (let p = Object.getPrototypeOf(o); p !== Object.prototype; p = Object.getPrototypeOf(p)) out.push(p[Symbol.toStringTag]); return out.join(' ') }}</script>"
    ));
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t
}

#[test]
fn every_applied_at_rule_has_its_interface() {
    let mut t = page(
        "@namespace svg url(http://www.w3.org/2000/svg); @layer x, y; @media screen { p {} } @supports (display: grid) { p {} }
         @container c (min-width: 1px) { p {} } @layer base.sub { p {} } @font-face { font-family: f; src: url(f.woff2) }
         @keyframes k { from { top: 0 } } p { color: red; & b {} top: 0 } @unknown;",
    );
    let got = t.js("[...$.cssRules].map(r => r.constructor.name + ':' + r.type).join(' ')");
    assert_eq!(
        got,
        "CSSNamespaceRule:10 CSSLayerStatementRule:0 CSSMediaRule:4 CSSSupportsRule:12 CSSContainerRule:0 CSSLayerBlockRule:0 CSSFontFaceRule:5 CSSKeyframesRule:7 CSSStyleRule:1"
    );
    assert_eq!(t.js("names($.cssRules[2])"), "CSSMediaRule CSSConditionRule CSSGroupingRule CSSRule");
    assert_eq!(t.js("names($.cssRules[5])"), "CSSLayerBlockRule CSSGroupingRule CSSRule");
    assert_eq!(t.js("names($.cssRules[8])"), "CSSStyleRule CSSRule");
    assert_eq!(t.js("names($.cssRules[8].cssRules[1])"), "CSSNestedDeclarations CSSRule");
    assert_eq!(
        t.js("const r = $.cssRules; [r[0].prefix, r[0].namespaceURI, r[1].nameList, Object.isFrozen(r[1].nameList), r[2].conditionText, r[2].media.mediaText, r[3].conditionText, r[4].containerName, r[4].containerQuery, r[5].name, r[7].name].join('|')"),
        "svg|http://www.w3.org/2000/svg|x,y|true|screen|screen|(display: grid)|c|(min-width: 1px)|base.sub|k"
    );
}

#[test]
fn rule_objects_keep_their_identity_and_lists_are_live() {
    let mut t = page("@media screen { #a { height: 5px } } #a { width: 1px }");
    assert_eq!(
        t.js("var m = $.cssRules[0], c = m.cssRules[0], l = m.cssRules, top = $.cssRules;
              [$.cssRules === top, m === top[0], m.cssRules === l, c === l[0], c.parentRule === m, c.parentStyleSheet === $, c.style === c.style, c.style.parentRule === c].join()"),
        "true,true,true,true,true,true,true,true"
    );
    // Las listas ya entregadas ven las inserciones, y los objetos siguen apuntando a su regla.
    assert_eq!(
        t.js("$.insertRule('#a { margin-top: 1px }'); [top.length, top[1] === m, m.cssText.startsWith('@media'), top.item(2).cssText].join()"),
        "3,true,true,#a { width: 1px; }"
    );
    assert_eq!(
        t.js("m.insertRule('#a { left: 3px }', 0); [l.length, l[1] === c, c.cssText, l[0].cssText].join()"),
        "2,true,#a { height: 5px; },#a { left: 3px; }"
    );
    // La quitada deja de pertenecer a la hoja, y sus hijas conservan a su madre.
    assert_eq!(
        t.js("$.deleteRule(1); [m.parentStyleSheet, m.parentRule, c.parentRule === m, c.parentStyleSheet, l.length, top.length].map(String).join()"),
        "null,null,true,null,2,2"
    );
    assert_eq!(t.js("c.style.height = '9px'; c.cssText + ' ' + getComputedStyle(a).height"), "#a { height: 9px; } 0px");
    assert_eq!(t.js("m.cssRules[1] === c && m.cssText.includes('9px')"), "true");
}

#[test]
fn insert_and_delete_change_what_is_painted() {
    let mut t = page("@media screen { } #a { & { width: 10px } } @layer l {}");
    t.js("$.cssRules[0].insertRule('#a { height: 7px }')");
    assert_eq!(&t.rect("a")[2..], [10.0, 7.0]);
    t.js("$.cssRules[0].deleteRule(0)");
    assert_eq!(t.rect("a")[3], 0.0);
    // Anidadas: declaraciones sueltas, reglas relativas y grupos.
    assert_eq!(t.js("$.cssRules[1].insertRule('height: 8px', 1)"), "1");
    assert_eq!(t.rect("a")[3], 8.0);
    assert_eq!(
        t.js("$.cssRules[1].insertRule('@media screen { min-height: 20px }', 2); $.cssRules[1].cssRules[2].cssRules[0].constructor.name"),
        "CSSNestedDeclarations"
    );
    assert_eq!(t.rect("a")[3], 20.0);
    // Cambiar el selector de fuera arrastra a las anidadas.
    t.js("$.cssRules[1].selectorText = '#nadie'");
    assert_eq!(&t.rect("a")[2..], [1024.0f32.min(t.rect("a")[2]), 0.0]);
    assert!(t.rect("a")[2] > 10.0);
    assert_eq!(t.js("$.cssRules[2].insertRule('#a { height: 3px }'); $.cssRules[2].cssRules.length"), "1");
    assert_eq!(t.rect("a")[3], 3.0);
}

#[test]
fn insert_rule_errors() {
    let mut t = page("@import url(data:text/css,); a { top: 1px } @media screen {}");
    let got = t.js(
        "var m = $.cssRules[2], s = $.cssRules[1];
         [err(() => $.insertRule('z{}', 0)), err(() => $.insertRule('@import url(x.css);', 2)), err(() => $.insertRule('@namespace url(x);', 1)),
          err(() => $.insertRule('z{}', 9)), err(() => $.insertRule('z{} y{}')), err(() => $.insertRule('@frob;', 1)), err(() => $.deleteRule(9)),
          err(() => m.insertRule('@import url(x.css);')), err(() => m.insertRule('color: red')), err(() => s.insertRule('@font-face {}')),
          err(() => new CSSStyleSheet().insertRule('@import url(x.css);')), err(() => m.insertRule('@font-face {}')), err(() => $.insertRule('a{}', 1))].join()",
    );
    assert_eq!(
        got,
        "HierarchyRequestError,HierarchyRequestError,InvalidStateError,IndexSizeError,SyntaxError,SyntaxError,IndexSizeError,HierarchyRequestError,SyntaxError,HierarchyRequestError,SyntaxError,no,no"
    );
    // La profundidad esta acotada: sin error, recorrer la hoja desbordaria la pila.
    let deep = t.js("var n = $.cssRules[3], i = 0; var e = err(() => { for (; i < 2000; i++) { n.insertRule('@media screen {}'); n = n.cssRules[0] } }); e + ' ' + (i < 2000 && $.cssRules[3].cssText.length > 0)");
    assert_eq!(deep, "HierarchyRequestError true");
}

#[test]
fn keyframes_rules() {
    let mut t = page("@keyframes k { from { width: 1px } 50%, to { width: 2px } } #a { width: 100px; animation: k 10s steps(1, end) infinite paused }");
    assert_eq!(
        t.js("var k = $.cssRules[0]; [k.length, k[0].keyText, k[1].keyText, k.cssRules[1] === k[1], k[0].parentRule === k].join('|')"),
        "2|0%|50%, 100%|true|true"
    );
    assert_eq!(t.rect("a")[2], 1.0);
    t.js("k[0].style.width = '30px'");
    assert_eq!(t.rect("a")[2], 30.0);
    assert_eq!(
        t.js("k.appendRule('25% { width: 4px }'); k.appendRule('nada'); [k.length, k.findRule('25%').style.width, k.findRule('from') === k[0], k.findRule('50%'), k.findRule('50%, to') === k[1]].map(String).join()"),
        "3,4px,true,null,true"
    );
    assert_eq!(
        t.js("var gone = k[2]; k.deleteRule('25%'); [k.length, k[2], gone.parentStyleSheet, gone.cssText].map(String).join('|')"),
        "2|undefined|null|25% { width: 4px; }"
    );
    assert_eq!(t.js("k[0].keyText = 'to'; [k[0].keyText, err(() => k[0].keyText = 'x')].join()"), "100%,SyntaxError");
    // Con otro nombre, la animacion deja de encontrarla.
    t.js("k.name = 'otra'");
    assert_eq!(t.rect("a")[2], 100.0);
}

#[test]
fn font_face_and_media_list() {
    let mut t = page("@font-face {} @media screen { }");
    assert_eq!(
        t.js("var f = $.cssRules[0].style; f.fontFamily = 'X'; f.setProperty('src', 'url(x.woff2)'); f.fontWeight = 'banana'; [f.length, f[0], f.getPropertyValue('font-family'), f.fontWeight, $.cssRules[0].cssText].join('|')"),
        "2|font-family|X||@font-face { font-family: X; src: url(x.woff2); }"
    );
    assert_eq!(
        t.js("var m = $.cssRules[1], l = m.media; l.appendMedium('print'); [l.length, l[1], l.item(0), l.mediaText, m.conditionText, [...l].length, String(l), l === m.media].join('|')"),
        "2|print|screen|screen, print|screen, print|2|screen, print|true"
    );
    assert_eq!(t.js("l.deleteMedium('screen'); [m.cssText.split(' {')[0], err(() => l.deleteMedium('tv'))].join()"), "@media print,NotFoundError");
    // Los medios de la hoja tambien se escriben, y cuentan.
    t.js("$.insertRule('#a { height: 4px }', 2); $.media.mediaText = 'print'");
    assert_eq!(t.rect("a")[3], 0.0);
    t.js("$.media = 'screen'");
    assert_eq!(t.rect("a")[3], 4.0);
}

#[test]
fn import_rules_and_their_sheets() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/i.css", "text/css", "#a { height: 6px }");
    t.load(
        "<!DOCTYPE html><style id=s>@import url(i.css) layer(x.y) supports(display: grid) screen;</style><body><div id=a></div>
         <script>onload = () => { const $ = document.getElementById('s').sheet, r = $.cssRules[0], i = r.styleSheet;
           console.log([r.constructor.name, r.href.endsWith('i.css'), r.layerName, r.supportsText, r.media.mediaText, i.ownerRule === r, i.parentStyleSheet === $, i === r.styleSheet, i.cssRules.length].join('|'));
           console.log(r.cssText);
           i.insertRule('#a { width: 9px }', 1) };</script>",
    );
    t.tick(20);
    assert!(t.errors().is_empty(), "{:?} {:?}", t.errors(), t.urls());
    assert_eq!(t.logs(), ["CSSImportRule|true|x.y|display: grid|screen|true|true|true|1", "@import url(\"i.css\") layer(x.y) supports(display: grid) screen;"]);
    assert_eq!(&t.rect("a")[2..], [9.0, 6.0]);
}

#[test]
fn replace_sync_detaches_the_old_rules() {
    let mut t = page("");
    assert_eq!(
        t.js("var k = new CSSStyleSheet(); k.replaceSync('#a { height: 2px }'); document.adoptedStyleSheets = [k]; var l = k.cssRules, old = l[0];
              k.replaceSync('#a { height: 3px } b {}'); [l === k.cssRules, l.length, old.parentStyleSheet, old.cssText, l[0] === old].map(String).join('|')"),
        "true|2|null|#a { height: 2px; }|false"
    );
    assert_eq!(t.rect("a")[3], 3.0);
}

#[test]
fn css_is_a_namespace() {
    let mut t = page("");
    assert_eq!(t.js("[typeof CSS, String(CSS), Object.keys(CSS).join(), CSS.supports.length].join('|')"), "object|[object CSS]|escape,supports|1");
    assert_eq!(
        t.js("[CSS.supports('selector(a > b)'), CSS.supports('selector(a, b)'), CSS.supports('selector(::first-line)'), CSS.supports('color: red'), CSS.supports('color', 'red'), CSS.supports('color', 'red !important'), CSS.supports('not selector(:frob)')].join()"),
        "true,false,false,true,true,false,true"
    );
}

#[test]
fn style_objects_enumerate_the_supported_properties() {
    let mut t = page("#a { --z: 1; --b: 2 }");
    assert_eq!(
        t.js("var k = []; for (const n in a.style) k.push(n); var own = Object.keys(a.style), sorted = [...own].sort();
              [own.join() === sorted.join(), ['alignContent', 'fill', 'float', 'margin', 'webkitTransform', 'wordWrap'].every(n => own.includes(n) && k.includes(n)),
               k.includes('cssText'), own.some(n => n.includes('-')), own.includes('MozTransform'), 'margin-top' in a.style, Object.getOwnPropertyDescriptor(a.style, 'color').enumerable].join()"),
        "true,true,true,false,false,true,true"
    );
    assert_eq!(
        t.js("var c = getComputedStyle(a), n = [...c]; var custom = n.filter(x => x.startsWith('--')), plain = n.filter(x => x[0] !== '-'), webkit = n.filter(x => x.startsWith('-webkit-'));
              [custom.join(), n.slice(-2).join() === custom.join(), plain.join() === [...plain].sort().join(), n.indexOf(webkit[0]) === plain.length,
               n.includes('fill'), n.includes('margin'), n.every(x => c.getPropertyValue(x) !== undefined), c.length === n.length, c.item(0), c.cssText].join('|')"),
        "--b,--z|true|true|true|true|false|true|true|accent-color|"
    );
}
