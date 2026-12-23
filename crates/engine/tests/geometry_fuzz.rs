//! Ninguna pagina tumba el renderer preguntando: documentos al azar (tablas, bloques en linea,
//! `contents`, flotantes, cosas ocultas, bidi, sombras, SVG) y, sobre cada nodo, todo lo que mide,
//! selecciona, mueve el cursor o busca bajo un punto; despues, raton y teclado, y otra vez.
//! Todo sale de la semilla: un fallo se repite con ella.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;

const SCRIPT: &str = include_str!("geometry_fuzz.js");
const STYLE: &str = "<!DOCTYPE html><meta charset=utf-8><style>body{margin:4px;font:14px/18px monospace}
.a::before{content:'x '}.b::after{content:' y';display:block}.c::first-letter{float:left;font-size:30px}.d::first-line{letter-spacing:3px}
.e::before{content:'';display:table}.f{display:list-item}.f::marker{content:'* '}.e::after{content:attr(dir);position:absolute}</style><body>";

/// Un azar de la semilla, para lo que hace el raton.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// El raton y el teclado sobre lo que haya.
fn use_it(t: &mut Test, seed: u64) {
    let mut r = Random(seed * 2_654_435_761 + 1);
    let point = |r: &mut Random| (r.below(420) as i32, r.below(160) as i32);
    let shift = Modifiers { shift: true, ..Modifiers::default() };
    let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
    for round in 0..6 {
        let (x, y) = point(&mut r);
        let (x2, y2) = point(&mut r);
        t.move_to(x, y);
        t.input(InputEvent::MouseDown { button: MouseButton::Left, x, y, clicks: 1 + (round % 3) as u8, mods: Modifiers::default() });
        t.input(InputEvent::MouseMove { x: x2, y: y2, left: true, mods: Modifiers::default() });
        t.input(InputEvent::MouseUp { button: MouseButton::Left, x: x2, y: y2, mods: Modifiers::default() });
        t.click_with(x2, y2, MouseButton::Left, shift);
        t.page.edit(&mut t.host, EditCommand::Copy, 1, None);
        for _ in 0..8 {
            let key = [Key::Left, Key::Right, Key::Up, Key::Down, Key::Home, Key::End, Key::PageUp, Key::PageDown, Key::Tab][r.below(9) as usize];
            let mods = [Modifiers::default(), shift, ctrl][r.below(3) as usize];
            t.key_with(key, mods);
        }
        match r.below(5) {
            0 => t.text("z "),
            1 => t.key(Key::Backspace),
            2 => t.key(Key::Delete),
            3 => t.key_with(Key::Enter, if r.below(2) == 0 { shift } else { Modifiers::default() }),
            _ => {
                t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
                &mut *t
            }
        };
        t.page.edit(&mut t.host, EditCommand::Copy, 1, None);
        t.input(InputEvent::Wheel { x, y, dx: 0.0, dy: if round % 2 == 0 { -1.0 } else { 1.0 }, precise: false, mods: Modifiers::default() });
        t.paint();
    }
}

fn run(seeds: std::ops::Range<u64>) {
    let mut t = Test::scripted();
    t.load(STYLE);
    t.js(&format!("{SCRIPT}; ''"));
    for seed in seeds {
        // Se ve solo si la prueba falla: la ultima es la del documento que la tumbo.
        eprintln!("semilla {seed}");
        t.js(&format!("gen({seed})"));
        t.paint();
        t.js(&format!("probe({seed})"));
        use_it(&mut t, seed);
        // Sin `settle`: un marco que nadie sirve no termina de cargar.
        for _ in 0..3 {
            t.serve();
            t.tick(20);
        }
        t.js(&format!("probe({})", seed + 1_000_000));
    }
}

#[test]
fn preguntar_por_la_geometria_de_documentos_al_azar_no_falla() {
    run(0..100);
}

#[test]
fn ni_por_la_de_otros_cientos() {
    run(100..200);
}

#[test]
fn ni_por_la_de_los_siguientes() {
    run(200..300);
}

/// Un campo mas bajo o mas estrecho que su cursor se puede seguir escribiendo.
#[test]
fn escribir_en_un_campo_sin_alto_ni_ancho_no_falla() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><textarea id=a style='height:0;padding:0;border:0'>uno</textarea><input id=b style='width:0;padding:0;border:0' value=dos>");
    for id in ["a", "b"] {
        t.js(&format!("{id}.focus(); {id}.setSelectionRange(0, 0); ''"));
        t.text("x").key(Key::End).key(Key::Left).paint();
        assert_eq!(t.value(id).len(), 4);
    }
}

/// Un tramo de derecha a izquierda sin un solo glifo no tiene palabras que cortar.
#[test]
fn un_guion_opcional_solo_de_derecha_a_izquierda_no_falla() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><div dir=rtl>&shy;</div>");
    t.paint();
}

#[test]
fn medir_texto_que_empieza_con_controles_de_direccion_no_falla() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><div id=w style='width:min-content'></div>");
    for text in ["\\u2067123a", "\\u00ad", "\\u2067", "\\u202e\\u202e", "\\u2069x"] {
        for direction in ["ltr", "rtl"] {
            t.js(&format!("w.style.direction = '{direction}'; w.textContent = '{text}'; w.offsetWidth; ''"));
            t.paint();
        }
    }
}
