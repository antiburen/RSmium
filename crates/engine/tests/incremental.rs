//! Cambios aleatorios con semilla fija sobre paginas generadas (DOM, clases, estilos,
//! atributos, variables CSS, fuente de la raiz, tamano de la ventana, zoom y desplazamiento): tras cada paso,
//! las cajas y el pintado de la pagina que se ha ido poniendo al dia deben ser los de una que
//! recibe los mismos cambios antes de colocar nada.

#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_gfx::{DisplayList, RenderOptions, Renderer};
use std::fmt::Write;

const SEEDS: u64 = 12;
const STEPS: usize = 30;

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
    fn pick(&mut self, v: &[&'static str]) -> &'static str {
        v[self.next(v.len())]
    }
}

const SHEET: &str = "body{margin:0;font:14px/18px monospace} .a{color:green} .b{font-size:20px}
.c{display:inline-block;padding:3px;border:1px solid} .d{display:flex;flex-wrap:wrap;gap:4px}
.e{display:grid;grid-template-columns:1fr auto 50px} .f{float:left;width:40%} .g{position:absolute;right:0}
.h{position:fixed;top:5px;left:5px} .i{height:80px;overflow:auto} .j{display:none} .k{position:relative;top:3px}
.tall{height:1500px} .wide{width:1200px} .m{width:50%} .n{transform:translate(5px,5px)} .o{display:table}
.p{display:table-cell} .q::before{content:attr(data-x) ' '} .r::after{content:attr(title)} [data-x=xx]{margin-left:10px}
[title=t]>div{padding:2px} .s{overflow:hidden;white-space:nowrap;text-overflow:ellipsis;width:90px}
.t{display:contents} .v{position:sticky;top:0} .w{display:inline} .x{width:10rem;min-height:1rem}
.y{height:50%} html.scroll{overflow-y:scroll} html.big{font-size:22px} html.none{overflow:hidden}
.z1{contain:layout paint} .z2{contain:size;contain-intrinsic-size:40px 30px;border:1px solid} .z3{content-visibility:auto}
.z4{content-visibility:hidden;min-height:4px;background:#eee} .z5{height:70px;overflow:auto;scroll-snap-type:y mandatory}
.z5>*{scroll-snap-align:start} .z6{text-emphasis:dot red} .z7{contain:style} .z7 b::before,.z8 b::before{counter-increment:n;content:counter(n)}
.z9{-webkit-text-stroke:2px red;-webkit-text-security:disc} html.snap{scroll-snap-type:y proximity} html.snap div{scroll-snap-align:end}
:root{--a:20px;--b:green} .va{width:var(--a,80px);color:var(--b,black)} .vb{--a:33px} .vc{--own:2px;padding-left:var(--own)}
.vd::before{content:'x';margin-right:var(--a)} .ve>*{margin-top:var(--a,1px)}";

const CLASSES: &[&str] = &[
    "", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "tall", "wide", "m", "n", "o", "p", "q", "r", "q b", "s", "t", "v", "w", "x", "y", "i tall",
    "d x", "z1", "z2", "z3", "z4", "z5", "z6", "z7", "z8", "z9", "z5 i", "e z2", "d z1", "o z1", "p z2", "t z1", "va", "vb", "vc", "vd", "ve", "vb va",
    "vc va",
];

const STYLES: &[&str] = &[
    "",
    "color:red",
    "background:#0a0",
    "width:120px",
    "height:200px",
    "height:2000px",
    "margin:7px",
    "display:none",
    "display:flex",
    "transform:translateX(4px)",
    "opacity:.5",
    "font-size:22px",
    "height:50%",
    "padding:1em",
    "overflow:scroll;height:60px",
    "position:absolute;top:900px",
    "position:relative;z-index:3",
    "width:min-content",
    "display:inline",
    "display:block",
    "float:right",
    "position:absolute",
    "position:fixed",
    "visibility:collapse",
    "line-height:0",
    "border:3px dashed",
    "contain:layout",
    "contain:paint",
    "contain:size;height:30px",
    "contain:inline-size",
    "contain:strict",
    "contain:content",
    "contain-intrinsic-size:50px 20px;contain:size",
    "content-visibility:hidden",
    "content-visibility:auto",
    "scroll-snap-type:y mandatory;overflow:auto;height:50px",
    "scroll-snap-type:x mandatory;overflow:auto;width:80px;white-space:nowrap",
    "scroll-snap-align:center",
    "text-emphasis:circle;text-emphasis-position:under",
    "-webkit-text-stroke:1px red",
    "-webkit-text-security:square",
    "--a:12px",
    "--a:50px;--b:red",
    "--b:blue;--own:9px",
    "--a:initial",
    "--a:var(--own,4px)",
    "width:var(--a);color:var(--b)",
    "--own:1px;height:var(--a)",
    "color:var(--b);visibility:hidden",
];

const TEXTS: &[&str] = &["uno", "dos tres cuatro", " ", "", "palabralarguisimasinespacios", "a b c d e f g h i j k l m n o p q r s t u v w x y z"];

const TAGS: &[&str] = &["div", "div", "div", "span", "b", "section"];

/// Reglas, estilos y variables que se suman a los de siempre en algunas pruebas, sin cambiar lo
/// que sale de las semillas de las demas.
#[derive(Clone, Copy)]
struct Extra {
    sheet: &'static str,
    styles: &'static [&'static str],
    vars: &'static [&'static str],
}

const NONE: Extra = Extra { sheet: "", styles: &[], vars: &[] };

/// Propiedades registradas, una que no se hereda y otra que si.
const REGISTERED: Extra = Extra {
    sheet: "@property --reg{syntax:'<length>';inherits:false;initial-value:4px}
@property --inh{syntax:'<length>';inherits:true;initial-value:6px}
.a{padding-left:var(--reg)} .b{margin-left:var(--inh)} .c{--reg:inherit} .d{--reg:2em} .e{--inh:1.5em}
.f{border-left:var(--reg) solid;--inh:var(--reg)} .k{--reg:9px;left:var(--reg)} .m>*{text-indent:var(--reg)}",
    styles: &[
        "--reg:9px",
        "--inh:11px",
        "--reg:inherit",
        "--reg:2em;font-size:20px",
        "--inh:calc(var(--reg) + 1px)",
        "padding-top:var(--reg);width:var(--inh,30px)",
        "--reg:red;height:var(--reg)",
        "--reg:unset;--inh:initial",
    ],
    vars: &["--reg", "--inh"],
};

/// Uno de los dos grupos.
fn pick_with(rng: &mut Rng, base: &[&'static str], extra: &[&'static str]) -> &'static str {
    let i = rng.next(base.len() + extra.len());
    if i < base.len() { base[i] } else { extra[i - base.len()] }
}

/// Marcado inicial: un arbol de unas decenas de elementos dentro de `#r`.
fn markup(rng: &mut Rng, depth: usize, out: &mut String) {
    for _ in 0..1 + rng.next(4) {
        let tag = rng.pick(TAGS);
        let class = rng.pick(CLASSES);
        write!(out, "<{tag} class=\"{class}\" data-x={} title={}>", rng.pick(&["x", "xx", "y"]), rng.pick(&["t", "u"])).unwrap();
        out.push_str(rng.pick(TEXTS));
        if depth < 3 && rng.next(2) == 0 {
            markup(rng, depth + 1, out);
        }
        write!(out, "</{tag}>").unwrap();
    }
}

/// Un cambio del DOM, como script sobre `all` (los descendientes de `#r`) y `e` (uno de ellos).
fn mutation(rng: &mut Rng, extra: Extra) -> String {
    let (i, j) = (rng.next(1000), rng.next(1000));
    let body = match rng.next(14) {
        0 => format!("e.className = '{}'", rng.pick(CLASSES)),
        1 => format!("e.setAttribute('style', '{}')", pick_with(rng, STYLES, extra.styles)),
        2 => format!("e.style.color = '{}'", rng.pick(&["red", "blue", ""])),
        3 => match rng.next(3) {
            0 => "e.removeAttribute('data-x')".into(),
            _ => format!("e.setAttribute('data-x', '{}')", rng.pick(&["x", "xx", "yyyyyyyy", ""])),
        },
        4 => format!("e.title = '{}'; if (e !== r) e.id = 'n{j}'; e.setAttribute('aria-label', 'l')", rng.pick(&["t", "u", "un titulo largo"])),
        5 => format!(
            "var n = document.createElement('{}'); n.className = '{}'; n.textContent = '{}'; e.insertBefore(n, e.childNodes[{j} % (e.childNodes.length + 1)] || null)",
            rng.pick(TAGS),
            rng.pick(CLASSES),
            rng.pick(TEXTS)
        ),
        6 => "if (all.length > 12) e.remove()".into(),
        7 => format!("var to = all[{j} % all.length]; if (to && !e.contains(to)) to.appendChild(e)"),
        8 => format!("var t = e.firstChild; if (t && t.nodeType === 3) t.data = '{0}'; else e.appendChild(document.createTextNode('{0}'))", rng.pick(TEXTS)),
        9 => format!("document.documentElement.className = '{}'", rng.pick(&["", "", "scroll", "big", "none", "snap"])),
        10 => format!("e.hidden = {}", rng.next(2) == 0),
        // La capa superior.
        11 => "e.popover = 'manual'; if (e.matches(':popover-open')) e.hidePopover(); else e.showPopover()".into(),
        // Variables: en la raiz (las heredan todos) y en un elemento cualquiera.
        12 => format!(
            "{}.style.setProperty('{}', '{}')",
            rng.pick(&["document.documentElement", "r", "e"]),
            pick_with(rng, &["--a", "--b", "--own", "--nadie"], extra.vars),
            rng.pick(&["3px", "44px", "red", "blue", "initial", ""])
        ),
        _ => format!("r.className = '{}'", rng.pick(CLASSES)),
    };
    format!("(function () {{ var r = document.getElementById('r'), all = r.getElementsByTagName('*'), e = all[{i} % all.length] || r; {body} }})();")
}

/// Una lectura o un desplazamiento, que fuerzan estilos o layout a mitad de un paso.
fn read_or_scroll(rng: &mut Rng) -> String {
    let i = rng.next(1000);
    let body = match rng.next(6) {
        0 | 1 => "getComputedStyle(e).color; getComputedStyle(e, '::after').content".to_string(),
        2 => "e.offsetWidth".to_string(),
        3 => format!("scrollTo({}, {})", rng.next(3) * 100, rng.next(8) * 200),
        _ => format!("e.scrollTop = {}; e.scrollLeft = {}", rng.next(5) * 30, rng.next(3) * 50),
    };
    format!("(function () {{ var all = document.getElementById('r').getElementsByTagName('*'), e = all[{i} % all.length]; if (e) {{ {body} }} }})();")
}

/// Las cajas de `#r`, `<body>` y la raiz, con sus desplazamientos.
const DUMP: &str = "(function () { var r = document.getElementById('r'), list = [document.documentElement, document.body, r].concat(Array.from(r.getElementsByTagName('*')));
    return [innerWidth, innerHeight, scrollX, scrollY].join() + '\\n' + list.map(function (e) { var b = e.getBoundingClientRect();
        var s = getComputedStyle(e), before = getComputedStyle(e, '::before');
        return [e.tagName, e.className, b.x, b.y, b.width, b.height, e.scrollWidth, e.scrollHeight, e.scrollTop, e.scrollLeft, e.getClientRects().length, s.color, s.getPropertyValue('--a'), s.getPropertyValue('--b'), before.marginRight, s.getPropertyValue('--reg'), s.getPropertyValue('--inh'), before.getPropertyValue('--reg')].join() }).join('\\n') })()";

/// Los desplazamientos de la pagina y de sus cajas, como script que los repite.
const SCROLLS: &str = "(function () { var all = document.getElementById('r').getElementsByTagName('*'), s = 'scrollTo(' + scrollX + ',' + scrollY + ');';
    for (var i = 0; i < all.length; i++) if (all[i].scrollTop || all[i].scrollLeft)
        s += 'var e = document.getElementById(\"r\").getElementsByTagName(\"*\")[' + i + ']; e.scrollTop = ' + all[i].scrollTop + '; e.scrollLeft = ' + all[i].scrollLeft + ';';
    return s })()";

#[derive(Clone, Copy)]
struct Window {
    size: (u32, u32),
    zoom: f32,
}

fn open(html: &str, w: Window, script: &str, extra: Extra) -> Test {
    let mut t = Test::scripted();
    t.page.resize(&mut t.host, w.size.0, w.size.1, 1.0);
    t.page.set_zoom(&mut t.host, w.zoom);
    let more = extra.sheet;
    t.load(&format!("<!DOCTYPE html><style>{SHEET}{more}</style><body><div id=r>{html}</div><script>{script}</script>"));
    t
}

fn pixels(list: &DisplayList, (w, h): (u32, u32)) -> Vec<u8> {
    let r = Renderer::new(RenderOptions { threads: 1, ..Default::default() }, 4 << 20, 1 << 20);
    let mut px = vec![0u8; (w * h * 4) as usize];
    r.render(list, &mut px, w, h, w as usize * 4, &[]);
    px
}

fn run(seed: u64, steps: usize) {
    run_with(seed, steps, NONE);
}

fn run_with(seed: u64, steps: usize, extra: Extra) {
    let mut rng = Rng(seed);
    let mut html = String::new();
    markup(&mut rng, 0, &mut html);
    let mut window = Window { size: (W, H), zoom: 1.0 };
    let mut page = open(&html, window, "", extra);
    page.paint();
    let mut history = String::new();
    for step in 0..steps {
        let mut now = String::new();
        for _ in 0..1 + rng.next(4) {
            let m = mutation(&mut rng, extra);
            history.push_str(&m);
            now.push_str(&m);
            if rng.next(3) == 0 {
                now.push_str(&read_or_scroll(&mut rng));
            }
        }
        let context = |what: &str| format!("{what} distinto: semilla {seed}, paso {step}\ncambios del paso: {now}");
        page.js(&now);
        match rng.next(12) {
            0 => {
                window.size = [(W, H), (400, 600), (1000, 400), (600, 900)][rng.next(4)];
                page.page.resize(&mut page.host, window.size.0, window.size.1, 1.0);
            }
            1 => {
                window.zoom = [0.5, 1.0, 1.25, 2.0][rng.next(4)];
                page.page.set_zoom(&mut page.host, window.zoom);
            }
            _ => {}
        }
        page.paint();
        // Las dos ponen los mismos desplazamientos, para que se ajusten igual.
        let scrolls = page.js(SCROLLS);
        page.js(&scrolls);
        let got_list = page.paint();
        let got = page.js(DUMP);
        let mut fresh = open(&html, window, &history, extra);
        fresh.paint();
        fresh.js(&scrolls);
        let want_list = fresh.paint();
        let want = fresh.js(DUMP);
        assert!(page.errors().is_empty() && fresh.errors().is_empty(), "{:?} {:?}\n{now}", page.errors(), fresh.errors());
        if got != want {
            let first = got.lines().zip(want.lines()).enumerate().find(|(_, (a, b))| a != b);
            panic!("{}\n{first:?}", context("cajas"));
        }
        if got_list.items != want_list.items {
            assert!(pixels(&got_list, window.size) == pixels(&want_list, window.size), "{}", context("pintado"));
        }
    }
}

#[test]
fn incremental_pages_match_fresh_ones() {
    for seed in 1..=SEEDS {
        run(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), STEPS);
    }
}

#[test]
fn registered_properties_match_fresh_pages() {
    for seed in 1..=SEEDS {
        run_with(seed.wrapping_mul(0x2545_F491_4F6C_DD1D), STEPS, REGISTERED);
    }
}

/// Semillas que en su dia dieron un resultado distinto.
#[test]
fn past_failures() {
    // Una caja que dejaba de desplazar conservaba su desplazamiento.
    run(10_858_069_623_537_357_393, STEPS);
    // Pintado distinto tras mostrar y ocultar popovers (paso 14).
    run(14_727_398_570_297_873_639, STEPS);
}
