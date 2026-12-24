//! `caretPositionFromPoint`, `caretRangeFromPoint`, `Selection.modify`, `scrollIntoViewIfNeeded` y
//! otros miembros antiguos, casi todos con maqueta de por medio.
//! Las paginas son las que se probaron en Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::{InputEvent, Key, Modifiers, MouseButton};

const PAGE: &str = r##"<!DOCTYPE html><body style="margin:0;font:20px/20px monospace"><div id=a style="height:40px">hello <b id=b>world</b></div><div id=c style="height:40px"></div><input id=i value="abcdef" style="display:block;font:20px/20px monospace;width:300px;border:0;padding:0;margin:0;height:20px"><textarea id=t style="display:block;font:20px/20px monospace;width:300px;height:40px;border:0;padding:0;margin:0">ab
cd</textarea><button id=u style="display:block;font:20px/20px monospace;border:0;padding:0">press</button><img id=m style="display:block;width:40px;height:40px"><div id=h style="height:20px"></div><div id=n style="user-select:none">none</div><div id=p style="height:40px">x<br>y</div>"##;
const SCRIPT: &str = r##"
(() => {
const r = [];
const sr = document.getElementById('h').attachShadow({mode:'open'}); sr.innerHTML = 'inside';
const nm = n => !n ? String(n) : n.nodeType === 3 ? '"' + n.data + '"' : n.nodeName + (n.id ? '#' + n.id : '');
const pt = (label, x, y) => {
  const c = document.caretPositionFromPoint(x, y), g = document.caretRangeFromPoint(x, y);
  r.push(label + ' => ' + (c ? nm(c.offsetNode) + ':' + c.offset : c) + ' | ' + (g ? nm(g.startContainer) + ':' + g.startOffset + ':' + g.collapsed : g));
};
const at = (id, dx, dy, label) => { const b = document.getElementById(id).getBoundingClientRect(); pt(label || id + ' ' + dx + ',' + dy, b.left + dx, b.top + dy); };
at('a', 1, 5); at('a', 13, 5); at('a', 30, 5); at('a', 75, 5); at('a', 400, 5); at('a', 5, 30);
at('c', 5, 5); at('i', 1, 5); at('i', 25, 5); at('i', 200, 5); at('t', 25, 5); at('t', 13, 25); at('u', 25, 5); at('m', 5, 5); at('m', 35, 5); at('h', 25, 5); at('n', 25, 5); at('p', 100, 5); at('p', 100, 25);
pt('neg', -1, 5); pt('far', 100000, 5); 
const c = document.caretPositionFromPoint(13, 5, {shadowRoots: [sr]});
const b = document.getElementById('h').getBoundingClientRect();
const d = document.caretPositionFromPoint(b.left + 25, b.top + 5, {shadowRoots: [sr]});
r.push('shadow-listed ' + nm(d.offsetNode) + ':' + d.offset);
const rc = c.getClientRect(); r.push('rect ' + [rc.x, rc.y, rc.width, rc.height].map(v => Math.round(v)).join());
r.push(String(c) + ' ' + Object.getOwnPropertyNames(CaretPosition.prototype).sort().join() + ' ' + document.caretPositionFromPoint.length + ' ' + document.caretRangeFromPoint.length);
try { document.caretPositionFromPoint(1) } catch (e) { r.push(e.message) }
try { r.push(String(document.caretRangeFromPoint())) } catch (e) { r.push(e.message) }
try { r.push(String(document.caretPositionFromPoint(NaN, 1))) } catch (e) { r.push(e.message) }
return r.join('\n');
})()
"##;

// La salida de Chrome 159 con el mismo script.
const EXPECTED: &str = r##"a 1,5 => "hello ":0 | "hello ":0:true
a 13,5 => "hello ":1 | "hello ":1:true
a 30,5 => "hello ":3 | "hello ":3:true
a 75,5 => "world":1 | "world":1:true
a 400,5 => "world":5 | "world":5:true
a 5,30 => "hello ":0 | "hello ":0:true
c 5,5 => DIV#c:0 | DIV#c:0:true
i 1,5 => INPUT#i:0 | BODY:2:true
i 25,5 => INPUT#i:2 | BODY:2:true
i 200,5 => INPUT#i:6 | BODY:2:true
t 25,5 => TEXTAREA#t:2 | BODY:3:true
t 13,25 => TEXTAREA#t:4 | BODY:3:true
u 25,5 => "press":2 | "press":2:true
m 5,5 => BODY:5 | BODY:5:true
m 35,5 => BODY:6 | BODY:6:true
h 25,5 => BODY:6 | BODY:6:true
n 25,5 => "none":2 | "none":2:true
p 100,5 => "x":1 | "x":1:true
p 100,25 => "y":1 | "y":1:true
neg => null | null
far => null | null
shadow-listed "inside":2
rect 11,-2,0,23
[object CaretPosition] constructor,getClientRect,offset,offsetNode 2 0
Failed to execute 'caretPositionFromPoint' on 'Document': 2 arguments required, but only 1 present.

Failed to execute 'caretPositionFromPoint' on 'Document': The provided float value is non-finite."##;

#[test]
fn caret_from_point_like_chrome() {
    let mut t = Test::scripted();
    t.load(PAGE);
    assert_eq!(t.js(SCRIPT), EXPECTED);
}

const MODIFY_PAGE: &str = r##"<!DOCTYPE html><body style="margin:0;font:20px/20px monospace"><p id=a style="margin:0">One two, <b id=b>three</b> four. Five six!</p><p id=c style="margin:0">seven eight<br>nine ten</p>"##;
const MODIFY: &str = r##"
(() => {
const r = [];
const s = getSelection();
const nm = n => !n ? String(n) : n.nodeType === 3 ? '"' + n.data + '"' : n.nodeName + (n.id ? '#' + n.id : '');
const show = () => nm(s.anchorNode) + ':' + s.anchorOffset + ' ' + nm(s.focusNode) + ':' + s.focusOffset;
const a = document.getElementById('a').firstChild, c = document.getElementById('c').firstChild;
const run = (label, node, off, ...steps) => {
  s.collapse(node, off);
  const out = [];
  for (const [al, d, g] of steps) { try { s.modify(al, d, g); out.push(show()); } catch (e) { out.push('!' + e.name + ': ' + e.message); } }
  r.push(label + ' => ' + out.join(' / '));
};
run('char', a, 0, ['move','forward','character'], ['move','right','character'], ['extend','forward','character'], ['move','forward','character'], ['move','backward','character'], ['move','left','character']);
run('char-cross', a, 8, ['move','forward','character'], ['move','forward','character'], ['move','forward','character']);
run('char-block', document.getElementById('a').lastChild, 16, ['move','forward','character'], ['move','forward','character'], ['move','backward','character'], ['move','backward','character']);
run('word', a, 0, ['move','forward','word'], ['move','forward','word'], ['move','forward','word'], ['move','forward','word'], ['move','backward','word'], ['extend','forward','word']);
run('line', a, 2, ['move','forward','line'], ['move','forward','line'], ['move','forward','line'], ['move','backward','line']);
run('lineboundary', a, 4, ['move','forward','lineboundary'], ['move','backward','lineboundary'], ['extend','right','lineboundary']);
run('sentence', a, 2, ['move','forward','sentence'], ['move','forward','sentence'], ['move','backward','sentence']);
run('sentenceboundary', a, 2, ['move','forward','sentenceboundary'], ['move','backward','sentenceboundary']);
run('paragraph', a, 2, ['move','forward','paragraph'], ['move','forward','paragraph'], ['move','backward','paragraph']);
run('paragraphboundary', c, 2, ['move','forward','paragraphboundary'], ['move','backward','paragraphboundary']);
run('documentboundary', a, 2, ['move','forward','documentboundary'], ['move','backward','documentboundary']);
run('bad', a, 2, ['Move','Forward','Character'], ['x','forward','character'], ['move','up','character'], ['move','forward','page']);
s.removeAllRanges(); try { s.modify('move','forward','character'); r.push('none ' + s.rangeCount) } catch (e) { r.push(e.message) }
s.collapse(a, 1); try { s.modify(); r.push('noargs ' + show()) } catch (e) { r.push(e.message) }
r.push('len ' + s.modify.length);
return r.join('\n');
})()
"##;

// La salida de Chrome 159 con el mismo script; el ancla de la ultima extension por palabras la
// escribe el como el principio de "three", que es el mismo sitio.
const MODIFY_EXPECTED: &str = r##"char => "One two, ":1 "One two, ":1 / "One two, ":2 "One two, ":2 / "One two, ":2 "One two, ":3 / "One two, ":3 "One two, ":3 / "One two, ":2 "One two, ":2 / "One two, ":1 "One two, ":1
char-cross => "One two, ":9 "One two, ":9 / "three":1 "three":1 / "three":2 "three":2
char-block => "seven eight":0 "seven eight":0 / "seven eight":1 "seven eight":1 / "seven eight":0 "seven eight":0 / " four. Five six!":16 " four. Five six!":16
word => "One two, ":4 "One two, ":4 / "One two, ":7 "One two, ":7 / "One two, ":9 "One two, ":9 / " four. Five six!":1 " four. Five six!":1 / "One two, ":9 "One two, ":9 / "One two, ":9 " four. Five six!":1
line => "seven eight":2 "seven eight":2 / "nine ten":2 "nine ten":2 / "nine ten":8 "nine ten":8 / "seven eight":2 "seven eight":2
lineboundary => " four. Five six!":16 " four. Five six!":16 / "One two, ":0 "One two, ":0 / "One two, ":0 " four. Five six!":16
sentence => " four. Five six!":7 " four. Five six!":7 / " four. Five six!":16 " four. Five six!":16 / " four. Five six!":7 " four. Five six!":7
sentenceboundary => " four. Five six!":7 " four. Five six!":7 / "One two, ":0 "One two, ":0
paragraph => "seven eight":2 "seven eight":2 / "nine ten":2 "nine ten":2 / "seven eight":2 "seven eight":2
paragraphboundary => "seven eight":11 "seven eight":11 / "seven eight":0 "seven eight":0
documentboundary => "nine ten":8 "nine ten":8 / "One two, ":0 "One two, ":0
bad => "One two, ":3 "One two, ":3 / "One two, ":3 "One two, ":3 / "One two, ":3 "One two, ":3 / "One two, ":3 "One two, ":3
none 0
noargs "One two, ":1 "One two, ":1
len 0"##;

#[test]
fn selection_modify_like_chrome() {
    let mut t = Test::scripted();
    t.load(MODIFY_PAGE);
    assert_eq!(t.js(MODIFY), MODIFY_EXPECTED);
}

const LEGACY_PAGE: &str = r##"<!DOCTYPE html><body text=red bgcolor="#123"><div id=s style="height:100px;width:200px;overflow:auto"><div style="height:1000px"></div><p id=p style="margin:0">x</p><div style="height:1000px"></div></div><div style="height:3000px"></div><p id=q>y</p>"##;
const LEGACY: &str = r##"
(() => {
const r = [];
const log = (n, f) => { try { r.push(n + ' => ' + JSON.stringify(f())); } catch (e) { r.push(n + ' !! ' + e.name + ': ' + e.message); } };
const x = new Document(), svg = document.implementation.createDocument('http://www.w3.org/2000/svg', 'svg');
for (const k of ['xmlEncoding','xmlVersion','xmlStandalone','fgColor','linkColor','vlinkColor','alinkColor','bgColor','wasDiscarded','prerendering','webkitVisibilityState','webkitHidden','rootElement'])
  log(k, () => [document[k] ?? null, x[k] ?? null, svg[k] ? String(svg[k]) : svg[k] ?? null]);
log('applets', () => [String(document.applets), document.applets.length]);
log('set', () => { document.fgColor = null; document.linkColor = 'blue'; x.bgColor = 'red'; document.xmlVersion = '1.1'; return [document.body.getAttribute('text'), document.body.getAttribute('link'), x.bgColor, document.xmlVersion]; });
log('xmlv', () => { try { x.xmlVersion = '2.0'; return x.xmlVersion } catch (e) { return e.name + ': ' + e.message } });
log('noop', () => [document.captureEvents(), document.releaseEvents(), document.clear(), document.clear.length]);
const p = document.getElementById('p');
log('len', () => [Element.prototype.scrollIntoViewIfNeeded.length]);
log('sel', () => { const g = getSelection(); g.setBaseAndExtent(p.firstChild, 1, p.firstChild, 0); return [g.baseNode === p.firstChild, g.baseOffset, g.extentNode === p.firstChild, g.extentOffset]; });
log('sel-none', () => { const g = getSelection(); g.removeAllRanges(); return [g.baseNode, g.baseOffset, g.extentNode, g.extentOffset]; });
return r.join('\n');
})()
"##;

// La salida de Chrome 159, salvo la visibilidad de los documentos sin ventana, que aqui es la de la
// pagina tambien por sus nombres nuevos.
const LEGACY_EXPECTED: &str = r##"xmlEncoding => [null,null,null]
xmlVersion => [null,"1.0","1.0"]
xmlStandalone => [false,false,false]
fgColor => ["red","",""]
linkColor => ["","",""]
vlinkColor => ["","",""]
alinkColor => ["","",""]
bgColor => ["#123","",""]
wasDiscarded => [false,false,false]
prerendering => [false,false,false]
webkitVisibilityState => ["visible","visible","visible"]
webkitHidden => [false,false,false]
rootElement => [null,null,"[object SVGSVGElement]"]
applets => ["[object HTMLCollection]",0]
set !! NotSupportedError: Failed to set the 'xmlVersion' property on 'Document': This document does not support the XML version '1.1'.
xmlv => "NotSupportedError: Failed to set the 'xmlVersion' property on 'Document': This document does not support the XML version '2.0'."
noop => [null,null,null,0]
len => [0]
sel => [true,1,true,0]
sel-none => [null,0,null,0]"##;

#[test]
fn legacy_members_like_chrome() {
    let mut t = Test::scripted();
    t.load(LEGACY_PAGE);
    assert_eq!(t.js(LEGACY), LEGACY_EXPECTED);
}

/// Las posiciones son las de Chrome; el desplazamiento llega al terminar el script.
#[test]
fn scroll_into_view_if_needed_like_chrome() {
    let mut t = Test::scripted();
    t.load(LEGACY_PAGE);
    t.js("var s = document.getElementById('s'), p = document.getElementById('p'); ''");
    let mut step = |script: &str| {
        t.js(&format!("{script}; ''"));
        t.js("[s.scrollTop, scrollY].join()")
    };
    assert_eq!(step("p.scrollIntoViewIfNeeded()"), "959,0");
    // Si ya se ve entero, no se mueve.
    assert_eq!(step("s.scrollTop -= 30; p.scrollIntoViewIfNeeded()"), "929,0");
    assert_eq!(step("s.scrollTop = 0; p.scrollIntoViewIfNeeded(false)"), "918,0");
}

/// `elementsFromPoint` da los que tienen caja bajo el punto, de arriba abajo; lo esperado es lo
/// que da Chrome 159 con este mismo guion.
#[test]
fn elements_from_point_como_chrome() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><meta charset=utf-8><style>body{margin:0;font:16px/20px monospace}</style><body>");
    let got = t.js(concat!(r#"function probe() {
  const css = 'position:absolute;margin:0;';
  document.body.innerHTML =
    '<div id=a style="' + css + 'left:0;top:0;width:100px;height:100px"><div id=b style="width:50px;height:50px;background:red"></div></div>' +
    '<div id=c style="' + css + 'left:25px;top:25px;width:50px;height:50px"></div>' +
    '<div id=d style="' + css + 'left:25px;top:25px;width:50px;height:50px;z-index:-1"></div>' +
    '<div id=e style="' + css + 'left:25px;top:25px;width:50px;height:50px;pointer-events:none"></div>' +
    '<div id=f style="' + css + 'left:25px;top:25px;width:50px;height:50px;visibility:hidden"><i id=g style="visibility:visible;display:block;width:5px;height:50px"></i></div>' +
    '<div id=t style="' + css + 'left:0;top:200px;width:300px;font:16px/20px monospace"><span id=s>texto <b id=n>gordo</b></span><br>otra</div>' +
    '<svg id=v style="' + css + 'left:0;top:300px" width=100 height=100><g id=gr><rect id=r1 width=80 height=80 /><rect id=r2 width=40 height=40 fill=red /></g></svg>' +
    '<table id=tb style="' + css + 'left:200px;top:0" cellspacing=0 cellpadding=0><tbody id=body><tr id=tr><td id=td style="width:50px;height:50px">x</td></tr></tbody></table>' +
    '<div id=out style="' + css + 'left:400px;top:0;width:10px;height:10px;overflow:visible"><div id=in style="margin-left:50px;width:20px;height:20px"></div></div>';
  const N = l => Array.from(l).map(n => n.id || n.localName).join(',');
  const pts = [[30, 30], [10, 10], [27, 60], [5, 205], [60, 205], [10, 225], [60, 360], [90, 390], [220, 20], [455, 10], [700, 500], [900, 10], [-1, 5]];
  return pts.map(([x, y]) => x + ',' + y + ': ' + N(document.elementsFromPoint(x, y)) + ' | ' + (e => e ? e.id || e.localName : null)(document.elementFromPoint(x, y))).join('\n');
}
"#, "\nprobe()"));
    let want = r#"30,30: c,b,a,d,html | c
10,10: b,a,html | b
27,60: g,c,a,d,html | g
5,205: s,t,html | s
60,205: n,s,t,html | n
10,225: t,html | t
60,360: r1,v,html | r1
90,390: v,html | v
220,20: td,tb,html | td
455,10: in,html | in
700,500: html | html
900,10:  | null
-1,5:  | null"#;
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    assert_eq!(got, want);
}

/// Los valores son los de Chrome.
#[test]
fn computed_margins_of_a_box_are_the_used_ones() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style=\"margin:0\"><div id=out></div><script>
         var margins = (container, float, box) => {
           out.innerHTML = '<div style=\"display:flow-root;width:200px;' + container + '\">'
             + (float ? '<div style=\"float:left;width:20px;height:40px\"></div>' : '')
             + '<div style=\"display:flow-root;width:40px;height:10px;' + box + '\"></div></div>';
           const s = getComputedStyle(out.firstChild.lastChild);
           return [s.marginTop, s.marginRight, s.marginBottom, s.marginLeft].join(' ');
         };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    for (container, float, style, used) in [
        ("", false, "margin:auto", "0px 80px 0px 80px"),
        ("", true, "margin:auto", "0px 70px 0px 90px"),
        ("", true, "margin-left:auto", "0px 0px 0px 160px"),
        ("", true, "margin-right:auto", "0px 140px 0px 0px"),
        ("", false, "margin:10% 5%", "20px 10px 20px 10px"),
        ("", false, "margin-left:calc(5px + 10%)", "0px 0px 0px 25px"),
        ("width:30px", false, "margin:auto", "0px -10px 0px 0px"),
        ("", false, "position:relative;left:7px;margin:auto", "0px 80px 0px 80px"),
        ("", false, "float:left;margin:auto", "0px 0px 0px 0px"),
        ("", false, "display:inline-block;margin:auto 10%", "0px 20px 0px 20px"),
        ("", false, "display:inline;margin:auto 10%", "auto 10% auto 10%"),
        ("display:flex", false, "margin-left:10%", "0px 0px 0px 20px"),
        ("display:none", false, "margin:auto 10%", "auto 10% auto 10%"),
    ] {
        let got = t.js(&format!("margins('{container}', {float}, '{style}')"));
        assert_eq!(got, used, "{container} {float} {style}");
    }
}

/// Los valores son los de Chrome.
#[test]
fn a_fieldset_is_a_block_or_an_inline_block_whatever_its_table_display() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style=\"margin:0\"><div id=out style=\"width:200px\"></div><script>
         var box = display => {
           out.innerHTML = 'a<fieldset style=\"display:' + display + '\"><legend>L</legend><div style=\"width:30px;height:5px\"></div></fieldset>b';
           const f = out.querySelector('fieldset'), r = f.getBoundingClientRect();
           return [getComputedStyle(f).width, r.width].join(' ');
         };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    for display in ["block", "table", "table-row", "table-cell", "table-column", "table-caption", "table-row-group", "flow-root"] {
        assert_eq!(t.js(&format!("box('{display}')")), "168px 196", "{display}");
    }
    for display in ["inline", "inline-block", "inline-table"] {
        assert_eq!(t.js(&format!("box('{display}')")), "30px 58", "{display}");
    }
    // Sin caja propia, como cualquier otro elemento.
    for display in ["contents", "none"] {
        assert_eq!(t.js(&format!("box('{display}')")), "auto 0", "{display}");
    }
}

/// Los valores son los de Chrome (fieldset-percentage-block-size de WPT).
#[test]
fn percentages_in_a_fieldset_come_from_its_height_less_what_the_legend_sticks_out() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>fieldset { block-size: 100px; padding: 0; border: 10px solid } legend { block-size: 80%; padding: 0 }
         fieldset > div { block-size: 100% }</style><body><fieldset><legend id=l>legend</legend><div id=d>div</div></fieldset>
         <script>var size = id => { const s = getComputedStyle(document.getElementById(id)); return [s.blockSize, s.height, s.marginBlockStart].join(' ') };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("size('l')"), "80px 80px 0px");
    assert_eq!(t.js("size('d')"), "30px 30px 0px");
}

#[test]
fn a_text_area_scrolls_its_own_text() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><style>textarea { font: 20px/20px Ahem, monospace; border: 3px solid; padding: 5px; width: 100px; height: 40px }</style><body><textarea id=a></textarea>");
    t.js("a.value = '1\\n2\\n3\\n4\\n5';");
    assert_eq!(t.js("[a.clientHeight, a.scrollHeight, a.scrollTop].join(' ')"), "50 110 0");
    assert_eq!(t.js("a.scrollTop = 1000; const fondo = a.scrollTop; a.scrollBy(0, -20); [fondo, a.scrollTop].join(' ')"), "60 40");
    // Lo que hace una pagina para que crezca con su texto.
    assert_eq!(
        t.js("a.style.height = 'auto'; a.style.height = a.scrollHeight - 10 + 'px'; [a.clientHeight, a.scrollHeight, a.scrollTop === 0].join(' ')"),
        "110 110 true"
    );
}

#[test]
fn a_text_field_line_is_never_shorter_than_normal() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><style>input, textarea { font: 20px/1px monospace; border: 0; padding: 0 } #n { line-height: normal }</style><body><input id=i><input id=n><textarea id=a rows=1></textarea>");
    assert_eq!(
        t.js("[getComputedStyle(i).lineHeight === n.offsetHeight + 'px', i.offsetHeight === n.offsetHeight && n.offsetHeight > 1, getComputedStyle(a).lineHeight].join(' ')"),
        "true true 1px"
    );
}

#[test]
fn a_content_sized_control_measures_what_it_holds() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>input, textarea, select { field-sizing: content; font: 20px Ahem, monospace; border: 0; padding: 0 }
         textarea { line-height: 20px }</style><body>
         <input id=i><textarea id=a></textarea><select id=s style='appearance: none'><option>a<option>abcd</select>
         <select id=l multiple></select><div style='width: 100px'><textarea id=n></textarea></div>",
    );
    t.js("window.w = e => e.offsetWidth; window.h = e => e.offsetHeight;
          window.empty = w(i); i.value = 'mm'; window.two = w(i); i.value = 'mmmm'; window.four = w(i); i.value = '';");
    assert_eq!(t.js("[empty, four === 2 * two && two > 10, w(i)].join(' ')"), "1 true 1");
    // La pista, mientras no haya valor.
    assert_eq!(t.js("i.placeholder = 'mm'; const p = w(i); i.value = 'm'; [p === two, w(i) < p].join(' ')"), "true true");
    // Un area crece en lineas, y se estrecha con el sitio que hay.
    assert_eq!(t.js("a.value = 'mm\\nmm\\n'; [w(a) === two, h(a)].join(' ')"), "true 60");
    assert_eq!(t.js("n.value = 'mmmm mmmm mmmm mmmm mmmm'; [w(n), h(n) > 40, h(n) % 20].join(' ')"), "100 true 0");
    // Recien insertada se mide lo que trae; el cursor cabe aunque la pista tenga la letra menor.
    assert_eq!(
        t.js("const d = document.body.appendChild(document.createElement('div')); d.innerHTML = '<textarea>mm</textarea>';
                     [w(d.firstChild) === two, h(d.firstChild)].join(' ')"),
        "true 20"
    );
    // Lo de un elemento reemplazado no se desborda.
    assert_eq!(t.js("[a.scrollWidth - a.clientWidth, i.scrollWidth - i.clientWidth].join(' ')"), "0 0");
    assert_eq!(t.js("const uno = w(s); s.selectedIndex = 1; [w(s) > uno].join(' ')"), "true");
    assert_eq!(t.js("const vacia = h(l); l.add(new Option('x')); l.add(new Option('y')); [vacia, h(l) > 20].join(' ')"), "0 true");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn a_box_or_field_that_scrolls_says_so_once_a_frame() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><textarea id=a rows=3 cols=20></textarea><div id=d style='height:40px;overflow:auto'><div style='height:200px'></div></div>");
    t.js("window.seen = [];\
          for (const e of [a, d]) e.addEventListener('scroll', v => seen.push(e.id + (v.bubbles ? ' bubbles' : '')));\
          addEventListener('scroll', () => seen.push('window'));\
          a.value = 'l1\\nl2\\nl3\\nl4\\nl5\\nl6'; 0");
    let seen = |t: &mut Test, code: &str| {
        t.js(&format!("seen.length = 0; {code}; 0"));
        let sync = t.js("seen.length");
        t.tick(16);
        t.tick(16);
        format!("{sync} [{}]", t.js("seen.join()"))
    };
    assert_eq!(seen(&mut t, "a.scrollTop = 10"), "0 [a]");
    assert_eq!(seen(&mut t, "a.scrollTop = 10"), "0 []");
    assert_eq!(seen(&mut t, "a.scrollTop = 1; a.scrollTop = 12"), "0 [a]");
    assert_eq!(seen(&mut t, "d.scrollTop = 10"), "0 [d]");
    assert_eq!(seen(&mut t, "a.value = 's'"), "0 [a]");
    assert_eq!(t.js("a.scrollTop"), "0");
    // Escribir mas alla del borde.
    t.js("a.value = 'l1\\nl2\\nl3'; a.focus(); a.setSelectionRange(8, 8); seen.length = 0; 0");
    t.tick(16);
    t.key(Key::Enter);
    t.text("more");
    t.tick(16);
    assert_eq!(t.js("seen.join() + ' ' + (a.scrollTop > 0)"), "a true");
}

#[test]
fn an_overflowing_text_area_has_a_bar_the_wheel_and_a_drag() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0;height:2000px'><textarea id=a rows=3 cols=20></textarea><textarea id=h rows=3 cols=20 style='overflow:hidden'></textarea>");
    let m = "[a.clientWidth, a.offsetWidth, h.clientWidth, h.offsetWidth].join(' ')";
    let empty: Vec<i32> = t.js(m).split(' ').map(|v| v.parse().unwrap()).collect();
    // Vacia, la barra no esta; la caja reserva su sitio salvo que nunca pueda salir.
    assert_eq!((empty[1] - empty[0], empty[3] - empty[2], empty[0] - empty[2]), (2, 2, 15));
    t.js("a.value = h.value = Array.from({ length: 30 }, (_, i) => 'l' + i).join('\\n'); 0");
    let full: Vec<i32> = t.js(m).split(' ').map(|v| v.parse().unwrap()).collect();
    assert_eq!((empty[0] - full[0], empty[2] - full[2], full[1] - empty[1]), (15, 0, 0));
    let r = t.rect("a");
    let (x, y) = ((r[0] + 20.0) as i32, (r[1] + 10.0) as i32);
    let wheel = |t: &mut Test, x: i32, y: i32| {
        t.input(InputEvent::Wheel { x, y, dx: 0.0, dy: -1.0, precise: false, mods: Modifiers::default() });
        t.tick(400);
    };
    let button = |t: &mut Test, down: bool, x: i32, y: i32| {
        let (button, mods) = (MouseButton::Left, Modifiers::default());
        t.input(if down { InputEvent::MouseDown { button, x, y, clicks: 1, mods } } else { InputEvent::MouseUp { button, x, y, mods } });
    };
    let drag = |t: &mut Test, x: i32, y: i32| {
        t.input(InputEvent::MouseMove { x, y, left: true, mods: Modifiers::default() });
    };
    wheel(&mut t, x, y);
    assert_eq!(t.js("[a.scrollTop, scrollY].join(' ')"), "100 0");
    // La que esconde lo que sobra deja la rueda a la pagina.
    let h = t.rect("h");
    wheel(&mut t, (h[0] + 20.0) as i32, (h[1] + 10.0) as i32);
    assert_eq!(t.js("[h.scrollTop, scrollY > 0].join(' ')"), "0 true");
    t.js("scrollTo(0, 0); a.scrollTop = 0; 0");
    t.tick(16);
    // Tirar del pulgar hasta abajo del todo no mueve el cursor.
    t.js("a.focus(); a.setSelectionRange(0, 0); 0");
    let bar = (r[0] + r[2] - 8.0) as i32;
    t.js("window.told = []; a.onscroll = () => told.push('scroll'); a.onscrollend = () => told.push('end'); 0");
    button(&mut t, true, bar, (r[1] + 6.0) as i32);
    drag(&mut t, bar, 500);
    t.tick(400);
    t.tick(16);
    // Con el pulgar cogido aun no ha terminado.
    assert_eq!(t.js("told.join()"), "scroll");
    button(&mut t, false, bar, 500);
    t.tick(16);
    assert_eq!(t.js("told.join()"), "scroll,end");
    assert_eq!(t.js("[a.scrollTop + a.clientHeight === a.scrollHeight, a.selectionStart].join(' ')"), "true 0");
    // Arrastrar la seleccion por debajo del borde va trayendo el texto.
    t.js("a.scrollTop = 0; 0");
    let below = (r[1] + r[3] + 30.0) as i32;
    button(&mut t, true, x, y);
    drag(&mut t, x, below);
    button(&mut t, false, x, below);
    assert_eq!(t.js("[a.scrollTop > 0, a.selectionEnd > a.selectionStart].join(' ')"), "true true");
    // La pista de un area tambien desborda; la de un campo de una linea, no.
    t.js("a.value = ''; a.placeholder = 'p1\\np2\\np3\\np4\\np5'; document.body.insertAdjacentHTML('beforeend', '<input id=n size=4 placeholder=\"mucho mas largo que el campo\">'); 0");
    assert_eq!(t.js("[a.scrollHeight > a.clientHeight, n.scrollWidth === n.clientWidth].join(' ')"), "true true");
    t.js("a.value = 'l1\\nl2\\nl3\\nl4\\nl5'; 0");
    // Dar el foco no mueve el texto si el cursor ya se ve, ni traer la caja a la vista.
    t.js("a.scrollTop = 0; a.setSelectionRange(0, 0); a.blur(); a.scrollTop = 7; a.focus(); a.scrollIntoView(); 0");
    t.tick(16);
    assert_eq!(t.js("a.scrollTop"), "7");
}

#[test]
fn every_way_of_scrolling_a_box_is_told_and_then_its_end() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=d tabindex=0 style='height:40px;overflow:auto' onscroll='attr++'><div style='height:200px'></div><p id=x style='height:40px;margin:0'>x</p><div style='height:200px'></div></div><a id=l href='#x' style='display:block;height:20px'>go</a><div id=host></div>");
    t.js("window.attr = 0; window.seen = [];\
          document.addEventListener('scroll', v => seen.push((v.target.id || v.target.nodeName) + ' capture'), true);\
          d.addEventListener('scroll', () => seen.push('scroll'));\
          d.onscrollend = () => seen.push('end');\
          document.addEventListener('scrollend', () => seen.push('document end'));\
          addEventListener('scrollend', () => seen.push('window end')); 0");
    let after = |t: &mut Test, ms: u64| {
        for _ in 0..(ms / 16).max(1) {
            t.tick(16);
        }
        let seen = t.js("seen.join()");
        t.js("seen.length = 0; 0");
        seen
    };
    let one = "d capture,scroll,end";
    for code in ["d.scrollTo(0, 20)", "d.scrollBy(0, 5)", "x.scrollIntoView()"] {
        t.js(&format!("{code}; 0"));
        assert_eq!(after(&mut t, 16), one, "{code}");
    }
    // Suave: un `scroll` por fotograma y un solo final.
    t.js("d.scrollTo({top: 0, behavior: 'smooth'}); 0");
    let seen = after(&mut t, 600);
    assert!(seen.matches("scroll").count() > 2 && seen.matches("end").count() == 1 && seen.ends_with("end"), "{seen}");
    // El teclado y un ancla.
    t.js("d.focus(); 0");
    t.key(Key::Down);
    let seen = after(&mut t, 600);
    assert!(seen.starts_with("d capture,scroll") && seen.ends_with("end") && seen.matches("end").count() == 1, "{seen}");
    t.js("d.scrollTop = 0; 0");
    after(&mut t, 16);
    t.click_on("l");
    assert_eq!(after(&mut t, 600), one);
    assert_eq!(t.js("d.scrollTop > 100 && attr > 4"), "true");
    // Lo que un manejador vuelve a mover se cuenta en el fotograma siguiente, sin bucle.
    t.js("d.scrollTop = 0; 0");
    after(&mut t, 16);
    t.js("window.again = 0; d.addEventListener('scroll', () => { if (again < 100) d.scrollTop = ++again; }); d.scrollTop = 50;\
          requestAnimationFrame(() => seen.push('frame')); 0");
    t.tick(16);
    assert_eq!(t.js("[again, seen.join()].join(' ')"), "1 d capture,scroll,end,frame");
    t.tick(16);
    assert_eq!(t.js("again"), "2");
    // Dentro de un arbol de sombra no sale de el.
    t.js("d.remove(); seen.length = 0; const r = host.attachShadow({mode: 'open'}); r.innerHTML = '<div style=\"height:40px;overflow:auto\"><div style=\"height:99px\"></div></div>';\
          r.addEventListener('scroll', () => seen.push('root'), true); r.firstChild.scrollTop = 9; 0");
    assert_eq!(after(&mut t, 16), "root");
    // El documento: a la ventana tambien, y su final.
    t.js("document.body.style.height = '3000px'; scrollTo(0, 100); 0");
    assert_eq!(after(&mut t, 16), "#document capture,document end,window end");
    // Ir y volver en la misma tarea tambien se cuenta.
    t.js("scrollTo(0, 0); scrollTo(0, 100); 0");
    assert_eq!(after(&mut t, 16), "#document capture,document end,window end");
}

#[test]
fn hundreds_of_boxes_scrolled_at_once_are_all_told() {
    let mut t = Test::scripted();
    // El marco en blanco no llega a "cargado" en este anfitrion: no se espera por el.
    t.load_pending("<!DOCTYPE html><body style='margin:0'><iframe id=f></iframe>");
    t.js("window.told = new Set();\
          document.addEventListener('scroll', v => told.add(v.target), true);\
          for (let i = 0; i < 500; i++) document.body.insertAdjacentHTML('beforeend', '<div class=b style=\"height:2px;overflow:auto\"><p style=\"height:9px;margin:0\"></p></div>');\
          const all = document.querySelectorAll('.b'); all.forEach(e => e.scrollTop = 3);\
          document.body.insertAdjacentHTML('beforeend', '<div id=gone style=\"height:2px;overflow:auto\"><p style=\"height:9px\"></p></div>');\
          gone.scrollTop = 3; gone.remove(); 0");
    t.tick(16);
    assert_eq!(t.js("told.size"), "500");
    // En el documento de un marco.
    t.js("const doc = f.contentDocument; doc.body.innerHTML = '<div style=\"height:20px;overflow:auto\"><p style=\"height:99px\"></p></div>';\
          const e = doc.body.firstChild; window.framed = [];\
          e.onscroll = () => framed.push('scroll'); e.onscrollend = () => framed.push('end'); e.scrollTop = 7; 0");
    t.tick(16);
    t.tick(16);
    assert_eq!(t.js("framed.join()"), "scroll,end");
}
