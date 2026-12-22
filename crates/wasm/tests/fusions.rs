//! Fusiones del traductor: cada instruccion fundida da lo mismo que las instrucciones que sustituye.
//! Pruebas fijas de las fusiones con casos limite (redondeo, NaN, trampas) y funciones al azar
//! comparadas con la misma funcion sin fusiones. Los modulos se escriben en WAT con el lector de la
//! suite (`examples/wast`).
#![forbid(unsafe_code)]
#![allow(dead_code)]

#[path = "../examples/wast/instr.rs"]
mod instr;
#[path = "../examples/wast/names.rs"]
mod names;
#[path = "../examples/wast/nums.rs"]
mod nums;
#[path = "../examples/wast/sexp.rs"]
mod sexp;
#[path = "../examples/wast/wat.rs"]
mod wat;

use rsm_wasm::{Extern, Host, Store, Trap, TrapKind, Val};

fn wasm(text: &str) -> Vec<u8> {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let l = v[0].list().expect("modulo");
    wat::Module::build(&l[1..]).expect("wat")
}

/// Consultas de interrupcion que admite una prueba sin limite propio.
const SAFETY_CHECKS: u32 = 200;

/// Anfitrion de prueba: sin importaciones; cuenta las consultas de interrupcion.
#[derive(Default)]
struct TestHost {
    checks: u32,
    limit: Option<u32>,
}

impl Host for TestHost {
    fn call(&mut self, _store: &mut Store, _id: u32, _args: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(vec![])
    }

    fn check_interrupt(&mut self) -> Result<(), Trap> {
        self.checks += 1;
        match self.limit {
            Some(l) if self.checks >= l => Err(Trap::new(TrapKind::Interrupted)),
            // Sin limite pedido, un tope: un bucle sin salida hace fallar la prueba en lugar de colgarla.
            None if self.checks >= SAFETY_CHECKS => Err(Trap::new(TrapKind::Interrupted)),
            _ => Ok(()),
        }
    }
}

fn instance(store: &mut Store, host: &mut TestHost, text: &str, imports: &[Extern]) -> u32 {
    let cm = rsm_wasm::compile(&wasm(text)).expect("compila");
    store.instantiate(&cm, imports, host).expect("instancia")
}

fn func(store: &Store, inst: u32, name: &str) -> u32 {
    match store.export(inst, name) {
        Some(Extern::Func(f)) => f,
        _ => panic!("sin {name}"),
    }
}

/// Un producto fundido con la suma o la resta que lo lee redondea cada paso, como sin fundir (no es
/// `fma`): `x * x` con `x = 1 + 2^-13` (o `1 + 2^-30` en `f64`) pierde el ultimo termino al
/// redondear, y restarle ese valor redondeado da 0 exacto; un `fma` daria `2^-26` (o `2^-60`).
/// Tambien con el producto a cada lado, con dos productos y con el resultado en una local.
#[test]
fn fused_multiply_add_rounds_each_step() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let mut text = String::from("(module\n");
    for t in ["f32", "f64"] {
        // Parametros: x, c = x * x redondeado, 1, -1 y -c.
        let (x, c, one, m1, nc) = ("(local.get 0)", "(local.get 1)", "(local.get 2)", "(local.get 3)", "(local.get 4)");
        let forms = [
            format!("({t}.sub ({t}.mul {x} {x}) {c})"),
            format!("({t}.sub {c} ({t}.mul {x} {x}))"),
            format!("({t}.add ({t}.mul {x} {x}) {nc})"),
            format!("({t}.add {nc} ({t}.mul {x} {x}))"),
            format!("({t}.sub ({t}.mul {x} {x}) ({t}.mul {one} {c}))"),
            format!("({t}.add ({t}.mul {x} {x}) ({t}.mul {m1} {c}))"),
            format!("(local.set 5 {c}) (local.set 5 ({t}.sub ({t}.mul {x} {x}) (local.get 5))) (local.get 5)"),
            format!("(local.set 5 {c}) (local.set 5 ({t}.sub (local.get 5) ({t}.mul {x} {x}))) (local.get 5)"),
        ];
        for (k, f) in forms.iter().enumerate() {
            text += &format!("(func (export \"{t}_{k}\") (param {t} {t} {t} {t} {t}) (result {t}) (local {t}) {f})\n");
        }
    }
    text += ")";
    let i = instance(&mut s, &mut h, &text, &[]);
    let x32 = 1.0 + f32::powi(2.0, -13);
    let x64 = 1.0 + f64::powi(2.0, -30);
    let (c32, c64) = (x32 * x32, x64 * x64);
    assert_ne!(f32::mul_add(x32, x32, -c32), 0.0);
    assert_ne!(f64::mul_add(x64, x64, -c64), 0.0);
    let a32 = [x32, c32, 1.0, -1.0, -c32].map(|v| Val::F32(v.to_bits()));
    let a64 = [x64, c64, 1.0, -1.0, -c64].map(|v| Val::F64(v.to_bits()));
    for k in 0..8 {
        assert_eq!(s.call(func(&s, i, &format!("f32_{k}")), &a32, &mut h), Ok(vec![Val::F32(0f32.to_bits())]), "f32_{k}");
        assert_eq!(s.call(func(&s, i, &format!("f64_{k}")), &a64, &mut h), Ok(vec![Val::F64(0f64.to_bits())]), "f64_{k}");
    }
}

/// Una carga cuyo valor solo lee el almacenamiento siguiente se funde en una copia de memoria a
/// memoria: copia los bytes tal cual (tambien un NaN de `f32` o `f64` con carga util), y atrapa
/// como la carga sin escribir nada o, si la carga cabe, como el almacenamiento.
#[test]
fn load_then_store_copies_and_traps_like_the_pair() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let mut text = String::from("(module (memory 1) (data (i32.const 0) \"\\01\\00\\a0\\7f\\02\\00\\00\\00\\03\\00\\00\\00\\01\\00\\f8\\7f\")\n");
    text += "(func (export \"get\") (param i32) (result i64) (i64.load (local.get 0)))\n";
    for (t, n) in [("i32", 4), ("f32", 4), ("i64", 8), ("f64", 8)] {
        text += &format!("(func (export \"{t}\") (param $d i32) (param $s i32) ({t}.store offset=4 (local.get $d) ({t}.load offset=0 (local.get $s))))\n");
        // Un bucle de copia por palabras, como el `memcpy` de compiler-builtins.
        text += &format!(
            "(func (export \"{t}loop\") (param $d i32) (param $s i32) (param $e i32)
               (loop $l ({t}.store (local.get $d) ({t}.load (local.get $s)))
                 (local.set $d (i32.add (local.get $d) (i32.const {n})))
                 (local.set $s (i32.add (local.get $s) (i32.const {n})))
                 (br_if $l (i32.lt_u (local.get $s) (local.get $e)))))\n"
        );
    }
    text += ")";
    let i = instance(&mut s, &mut h, &text, &[]);
    let get = |s: &mut Store, h: &mut TestHost, at: i32| match s.call(func(s, i, "get"), &[Val::I32(at)], h) {
        Ok(v) => v[0],
        Err(e) => panic!("{e:?}"),
    };
    // Los 16 bytes iniciales, en 4 sitios distintos; dos de ellos son NaN con carga util.
    let words = [get(&mut s, &mut h, 0), get(&mut s, &mut h, 8)];
    for (k, t) in ["i32", "f32", "i64", "f64"].iter().enumerate() {
        let dst = 1000 + 100 * k as i32;
        assert_eq!(s.call(func(&s, i, &format!("{t}loop")), &[Val::I32(dst), Val::I32(0), Val::I32(16)], &mut h), Ok(vec![]), "{t}");
        assert_eq!([get(&mut s, &mut h, dst), get(&mut s, &mut h, dst + 8)], words, "{t}");
        // Una copia suelta (desplazamientos distintos en la carga y el almacenamiento).
        assert_eq!(s.call(func(&s, i, t), &[Val::I32(dst + 40), Val::I32(dst)], &mut h), Ok(vec![]), "{t}");
        let n = if k < 2 { 4 } else { 8 };
        let mask = if n == 4 { 0xffff_ffff } else { -1i64 };
        let Val::I64(w) = words[0] else { panic!() };
        let Val::I64(c) = get(&mut s, &mut h, dst + 44) else { panic!() };
        assert_eq!(c & mask, w & mask, "{t}");
        // Carga fuera: atrapa sin escribir. Almacenamiento fuera: atrapa.
        let before = get(&mut s, &mut h, dst + 44);
        let oob = s.call(func(&s, i, t), &[Val::I32(dst + 40), Val::I32(65536 - n + 1)], &mut h);
        assert_eq!(oob.unwrap_err().kind, TrapKind::MemoryOutOfBounds, "{t}");
        assert_eq!(get(&mut s, &mut h, dst + 44), before, "{t}");
        let oob = s.call(func(&s, i, t), &[Val::I32(65536 - 4 - n + 1), Val::I32(0)], &mut h);
        assert_eq!(oob.unwrap_err().kind, TrapKind::MemoryOutOfBounds, "{t}");
    }
}

/// `(a - b) << k` fundido da la vuelta en 32 bits y toma `k` modulo 32; una comparacion i32 con el
/// `select` que la lee justo despues sigue escribiendo la condicion cuando va a una local (la lee la
/// vuelta siguiente), como en una raiz cuadrada entera bit a bit.
#[test]
fn sub_shift_and_compare_select() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let mut text = String::from("(module\n");
    for k in [0u32, 1, 5, 31, 32, 33] {
        text += &format!("(func (export \"sh{k}\") (param i32 i32) (result i32) (i32.shl (i32.sub (local.get 0) (local.get 1)) (i32.const {k})))\n");
    }
    // Raiz entera de `n`: `t = r + bit; c = (t <= n); n = c ? n - t : n; r = c ? (r >> 1) + bit : r >> 1`,
    // con la condicion en una local que se lee dos veces.
    text += "(func (export \"isqrt\") (param $n i32) (result i32) (local $r i32) (local $b i32) (local $t i32) (local $c i32)
        (local.set $b (i32.const 0x40000000))
        (block $fin (loop $l
          (br_if $fin (i32.eqz (local.get $b)))
          (local.set $t (i32.add (local.get $r) (local.get $b)))
          (local.set $c (i32.le_u (local.get $t) (local.get $n)))
          (local.set $n (select (i32.sub (local.get $n) (local.get $t)) (local.get $n) (local.get $c)))
          (local.set $r (i32.shr_u (local.get $r) (i32.const 1)))
          (local.set $r (select (i32.add (local.get $r) (local.get $b)) (local.get $r) (local.get $c)))
          (local.set $b (i32.shr_u (local.get $b) (i32.const 2)))
          (br $l)))
        (local.get $r))\n";
    // La condicion en una temporal, con cada comparacion.
    for op in ["eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u"] {
        text += &format!(
            "(func (export \"{op}\") (param i32 i32 i32 i32) (result i32) (select (local.get 2) (local.get 3) (i32.{op} (local.get 0) (local.get 1))))\n"
        );
    }
    text += ")";
    let i = instance(&mut s, &mut h, &text, &[]);
    let call = |s: &mut Store, h: &mut TestHost, f: &str, a: &[i32]| match s.call(func(s, i, f), &a.iter().map(|&x| Val::I32(x)).collect::<Vec<_>>(), h) {
        Ok(v) => v[0],
        Err(e) => panic!("{f}: {e:?}"),
    };
    for (a, b) in [(5, 3), (3, 5), (i32::MIN, 1), (i32::MAX, -1), (0, 0), (0x1234_5678, 0x0f0f_0f0f)] {
        for k in [0u32, 1, 5, 31, 32, 33] {
            let want = (a as u32).wrapping_sub(b as u32).wrapping_shl(k) as i32;
            assert_eq!(call(&mut s, &mut h, &format!("sh{k}"), &[a, b]), Val::I32(want), "({a} - {b}) << {k}");
        }
    }
    for n in [0u32, 1, 2, 3, 4, 15, 16, 17, 99, 100, 65535, 65536, 1 << 30, u32::MAX - 1, u32::MAX] {
        let want = (n as f64).sqrt().floor() as u32;
        assert_eq!(call(&mut s, &mut h, "isqrt", &[n as i32]), Val::I32(want as i32), "isqrt({n})");
    }
    type Cmp = fn(i32, i32) -> bool;
    let ops: [(&str, Cmp); 10] = [
        ("eq", |a, b| a == b),
        ("ne", |a, b| a != b),
        ("lt_s", |a, b| a < b),
        ("lt_u", |a, b| (a as u32) < b as u32),
        ("gt_s", |a, b| a > b),
        ("gt_u", |a, b| a as u32 > b as u32),
        ("le_s", |a, b| a <= b),
        ("le_u", |a, b| a as u32 <= b as u32),
        ("ge_s", |a, b| a >= b),
        ("ge_u", |a, b| a as u32 >= b as u32),
    ];
    for (op, f) in ops {
        for (a, b) in [(1, 2), (2, 1), (-1, 1), (1, -1), (7, 7)] {
            let want = if f(a, b) { 10 } else { 20 };
            assert_eq!(call(&mut s, &mut h, op, &[a, b, 10, 20]), Val::I32(want), "{op} {a} {b}");
        }
    }
}

/// El bucle de relleno por palabras (almacenamiento por el puntero, `p += 4` y comparacion) en una
/// instruccion: rellena lo mismo, sale por el mismo sitio, atrapa a mitad dejando escrito lo anterior y
/// se puede interrumpir si no acaba.
#[test]
fn word_fill_loop_fills_traps_and_is_interruptible() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let text = r#"(module (memory 1)
        (func (export "fill") (param $p i32) (param $e i32) (param $v i32) (result i32)
          (loop $l
            (i32.store (local.get $p) (local.get $v))
            (br_if $l (i32.lt_u (local.tee $p (i32.add (local.get $p) (i32.const 4))) (local.get $e))))
          (local.get $p))
        (func (export "get") (param i32) (result i32) (i32.load (local.get 0))))"#;
    let i = instance(&mut s, &mut h, text, &[]);
    let call = |s: &mut Store, h: &mut TestHost, f: &str, a: &[i32]| s.call(func(s, i, f), &a.iter().map(|&x| Val::I32(x)).collect::<Vec<_>>(), h);
    assert_eq!(call(&mut s, &mut h, "fill", &[100, 140, 7]), Ok(vec![Val::I32(140)]));
    for a in (100..140).step_by(4) {
        assert_eq!(call(&mut s, &mut h, "get", &[a]), Ok(vec![Val::I32(7)]), "{a}");
    }
    assert_eq!(call(&mut s, &mut h, "get", &[96]), Ok(vec![Val::I32(0)]));
    assert_eq!(call(&mut s, &mut h, "get", &[140]), Ok(vec![Val::I32(0)]));
    // Una sola vuelta si ya esta al final.
    assert_eq!(call(&mut s, &mut h, "fill", &[200, 0, 9]), Ok(vec![Val::I32(204)]));
    assert_eq!(call(&mut s, &mut h, "get", &[200]), Ok(vec![Val::I32(9)]));
    assert_eq!(call(&mut s, &mut h, "get", &[204]), Ok(vec![Val::I32(0)]));
    // Hasta salirse de la memoria: atrapa y lo anterior queda escrito.
    let r = call(&mut s, &mut h, "fill", &[65536 - 8, 65536 + 8, 5]);
    assert_eq!(r.unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "get", &[65536 - 4]), Ok(vec![Val::I32(5)]));
    // Sin fin (el puntero no avanza): lo para la interrupcion del anfitrion.
    let text2 = r#"(module (memory 1)
        (func (export "spin") (param $p i32) (param $e i32)
          (loop $l
            (i32.store (local.get $p) (local.get $e))
            (br_if $l (i32.ne (local.tee $p (i32.add (local.get $p) (i32.const 0))) (local.get $e))))))"#;
    let j = instance(&mut s, &mut h, text2, &[]);
    let mut h3 = TestHost { limit: Some(3), ..TestHost::default() };
    let r = s.call(func(&s, j, "spin"), &[Val::I32(0), Val::I32(4)], &mut h3);
    assert_eq!(r.unwrap_err().kind, TrapKind::Interrupted);
}

/// Generador de funciones al azar para comparar la traduccion con fusiones contra la misma funcion
/// con un `block end` vacio entre cada dos instrucciones: cada fin de bloque es una etiqueta, asi que
/// ninguna fusion del traductor que mire instrucciones anteriores puede aplicarse.
struct Gen {
    seed: u64,
    out: Vec<String>,
    /// Etiquetas abiertas (sin contar la funcion): `true` si es un bloque al que una sentencia puede
    /// saltar (a un bucle no: daria vueltas sin contar).
    labels: Vec<bool>,
    /// Bucles anidados: cada uno usa su propio contador.
    loops: u32,
    /// Con expresiones en coma flotante (`$x0`, `$x1` en `f32`; `$y0`, `$y1` en `f64`).
    floats: bool,
}

/// Locales de trabajo: 3 parametros y 4 locales libres; `$c0`..`$c2` son contadores de bucle.
const FUZZ_LOCALS: [&str; 7] = ["$p0", "$p1", "$p2", "$l0", "$l1", "$l2", "$l3"];

impl Gen {
    fn next(&mut self) -> u64 {
        // xorshift64*: determinista y sin dependencias.
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn emit(&mut self, s: impl Into<String>) {
        self.out.push(s.into());
    }

    fn local(&mut self) -> &'static str {
        FUZZ_LOCALS[self.pick(FUZZ_LOCALS.len() as u64) as usize]
    }

    fn konst(&mut self) -> i32 {
        const K: [i32; 14] = [0, 1, 2, 3, 4, 16, 30, 31, 32, -1, -2, 255, i32::MAX, i32::MIN];
        if self.pick(2) == 0 { K[self.pick(K.len() as u64) as usize] } else { self.pick(80) as i32 }
    }

    /// Una direccion: casi siempre pequena (locales, sumas, desplazamientos), a veces cualquier cosa.
    fn addr(&mut self, depth: u32) {
        if depth > 6 {
            let l = self.local();
            self.emit(format!("local.get {l}"));
            return;
        }
        match self.pick(10) {
            0 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            1 => {
                self.addr(depth + 1);
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
            2 => {
                self.addr(depth + 1);
                let l = self.local();
                self.emit(format!("local.get {l}"));
                self.emit("i32.add");
            }
            3 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                let k = self.pick(4);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.shl");
                self.addr(depth + 1);
                self.emit("i32.add");
            }
            4 => {
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.addr(depth + 1);
                self.emit("i32.add");
            }
            5 => {
                // Suma guardada tambien en una local (que se lee al final) y otra suma encima.
                self.addr(depth + 1);
                let (l, t) = (self.local(), self.local());
                self.emit(format!("local.get {l}"));
                self.emit("i32.add");
                self.emit(format!("local.tee {t}"));
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
            6 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                self.addr(depth + 1);
                let (k, t) = (self.pick(64), self.local());
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
                self.emit(format!("local.tee {t}"));
                self.emit("i32.add");
            }
            7 => {
                // La direccion sale de un bloque del que se puede salir antes con otro valor: la
                // suma que sigue no puede fundirse con lo de dentro.
                self.emit("block (result i32)");
                self.labels.push(false);
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                let c = self.local();
                self.emit(format!("local.get {c}"));
                self.emit("br_if 0");
                self.emit("drop");
                self.addr(depth + 1);
                self.labels.pop();
                self.emit("end");
                if self.pick(2) == 0 {
                    let k = self.pick(64);
                    self.emit(format!("i32.const {k}"));
                } else {
                    let l = self.local();
                    self.emit(format!("local.get {l}"));
                }
                self.emit("i32.add");
            }
            8 => {
                // `b + (tabla[k << s1 + C] << s2)`: un indice leido de una tabla de i32, a veces al
                // final de un bloque del que se puede salir antes con otro valor.
                let (b, k, sh1, c, sh2) = (self.local(), self.local(), self.pick(3), self.pick(32), self.pick(3));
                self.emit(format!("local.get {b}"));
                let wrap = self.pick(2) == 0;
                if wrap {
                    self.emit("block (result i32)");
                    let (v, c) = (self.pick(8), self.local());
                    self.emit(format!("i32.const {v}"));
                    self.emit(format!("local.get {c}"));
                    self.emit("br_if 0");
                    self.emit("drop");
                }
                self.emit(format!("local.get {k}"));
                self.emit(format!("i32.const {sh1}"));
                self.emit("i32.shl");
                self.emit(format!("i32.const {c}"));
                self.emit("i32.add");
                self.emit("i32.load");
                if wrap {
                    self.emit("end");
                }
                self.emit(format!("i32.const {sh2}"));
                self.emit("i32.shl");
                self.emit("i32.add");
            }
            _ => self.expr(depth + 1),
        }
    }

    /// `block; br_if 0 (c); <cuerpo>; end`: lo emitido en el cuerpo puede no ejecutarse.
    fn skippable(&mut self, body: impl FnOnce(&mut Self)) {
        let c = self.local();
        self.emit("block");
        self.emit(format!("local.get {c}"));
        self.emit("br_if 0");
        body(self);
        self.emit("end");
    }

    fn load(&mut self, depth: u32) {
        self.addr(depth + 1);
        let off = if self.pick(3) == 0 { self.pick(40) } else { 0 };
        let op = ["i32.load", "i32.load8_s", "i32.load8_u", "i32.load16_s", "i32.load16_u", "f32.load"][self.pick(6) as usize];
        self.emit(format!("{op} offset={off}"));
        if op == "f32.load" {
            self.emit("i32.reinterpret_f32");
        }
    }

    /// Una expresion que deja un i32 en la pila.
    fn expr(&mut self, depth: u32) {
        let leaf = depth > 4;
        if self.floats && !leaf && self.pick(4) == 0 {
            let wide = self.pick(2) == 0;
            self.fexpr(depth + 1, wide);
            self.float_bits(wide);
            return;
        }
        match if leaf { self.pick(3) } else { self.pick(12) } {
            0 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            1 => {
                let k = self.konst();
                self.emit(format!("i32.const {k}"));
            }
            2 if !leaf => self.load(depth),
            2 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            3..=5 => {
                self.expr(depth + 1);
                self.expr(depth + 1);
                const B: [&str; 20] = [
                    "add", "add", "add", "sub", "mul", "and", "or", "xor", "xor", "shl", "shr_s", "shr_s", "shr_u", "eq", "ne", "lt_s", "lt_u", "gt_s", "le_u",
                    "ge_s",
                ];
                let op = B[self.pick(B.len() as u64) as usize];
                self.emit(format!("i32.{op}"));
            }
            6 => {
                self.expr(depth + 1);
                let l = self.local();
                self.emit(format!("local.tee {l}"));
            }
            7 => {
                // Valor absoluto con el signo en una local: `s = x >> k; (x + s) ^ s`.
                let (x, s) = (self.local(), self.local());
                let k = [31, 31, 30, 1][self.pick(4) as usize];
                let sign = |g: &mut Self| {
                    g.emit(format!("local.get {x}"));
                    g.emit(format!("i32.const {k}"));
                    g.emit("i32.shr_s");
                    g.emit(format!("local.set {s}"));
                };
                if self.pick(2) == 0 {
                    self.skippable(sign)
                } else {
                    sign(self)
                }
                let (a, b) = if self.pick(2) == 0 { (x, s) } else { (s, x) };
                self.emit(format!("local.get {a}"));
                self.emit(format!("local.get {b}"));
                self.emit("i32.add");
                self.emit(format!("local.get {s}"));
                self.emit("i32.xor");
            }
            8 => {
                // `block (result i32)` con una salida temprana que lleva otro valor.
                self.emit("block (result i32)");
                self.labels.push(false);
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.emit("br_if 0");
                self.emit("drop");
                self.expr(depth + 1);
                self.labels.pop();
                self.emit("end");
            }
            9 => {
                self.expr(depth + 1);
                self.emit("if (result i32)");
                self.labels.push(false);
                self.expr(depth + 1);
                self.emit("else");
                self.expr(depth + 1);
                self.labels.pop();
                self.emit("end");
            }
            10 => {
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.emit("select");
            }
            _ => {
                // `x = p; x + C` (copia y suma).
                let (x, p) = (self.local(), self.local());
                if self.pick(2) == 0 {
                    self.skippable(|g| {
                        g.emit(format!("local.get {p}"));
                        g.emit(format!("local.set {x}"));
                    });
                    self.emit(format!("local.get {x}"));
                } else {
                    self.emit(format!("local.get {p}"));
                    self.emit(format!("local.tee {x}"));
                }
                let k = self.konst();
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
        }
    }

    /// El flotante de la cima, en un i32 con todos sus bits; un NaN, siempre el canonico: la
    /// especificacion no fija su carga util (cualquier NaN aritmetico vale) y la suma, con o sin
    /// fundir, puede salir compilada con los operandos en cualquier orden.
    fn float_bits(&mut self, wide: bool) {
        let (t, l) = if wide { ("f64", "$yt") } else { ("f32", "$xt") };
        self.emit(format!("local.tee {l}"));
        self.emit(format!("{t}.const nan"));
        self.emit(format!("local.get {l}"));
        self.emit(format!("local.get {l}"));
        self.emit(format!("{t}.eq"));
        self.emit("select");
        if wide {
            // Todos los bits del `f64` mezclados en la mitad alta.
            self.emit("i64.reinterpret_f64");
            self.emit("i64.const -7046029254386353131");
            self.emit("i64.mul");
            self.emit("i64.const 32");
            self.emit("i64.shr_u");
            self.emit("i32.wrap_i64");
        } else {
            self.emit("i32.reinterpret_f32");
        }
    }

    /// Una expresion en coma flotante (`f64` si `wide`): productos, sumas y restas encadenados, con
    /// los productos a uno u otro lado y valores que los ponen a prueba (infinitos, NaN, cero negativo).
    fn fexpr(&mut self, depth: u32, wide: bool) {
        let t = if wide { "f64" } else { "f32" };
        let leaf = depth > 5;
        match if leaf { self.pick(4) } else { 4 + self.pick(8) } {
            0 | 4 => {
                let l = if wide { ["$y0", "$y1"] } else { ["$x0", "$x1"] }[self.pick(2) as usize];
                self.emit(format!("local.get {l}"));
            }
            1 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                self.emit(format!("{t}.convert_i32_s"));
            }
            2 | 5 => {
                const K: [&str; 12] = ["0", "-0", "1", "-1.5", "0.5", "3", "1e30", "-1e-30", "inf", "-inf", "nan", "nan:0x200"];
                let k = K[self.pick(K.len() as u64) as usize];
                self.emit(format!("{t}.const {k}"));
            }
            3 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                if wide {
                    self.emit("i64.extend_i32_s");
                    self.emit("i64.const 3");
                    self.emit("i64.rotr");
                    self.emit("f64.reinterpret_i64");
                } else {
                    self.emit("f32.reinterpret_i32");
                }
            }
            6 => {
                self.fexpr(depth + 1, wide);
                self.fexpr(depth + 1, wide);
                self.emit(format!("{t}.mul"));
            }
            7 | 8 => {
                // Un producto a la izquierda, a la derecha o a los dos lados de una suma o resta.
                let side = self.pick(3);
                let operand = |g: &mut Self, product: bool| {
                    g.fexpr(depth + 1, wide);
                    if product {
                        g.fexpr(depth + 1, wide);
                        g.emit(format!("{t}.mul"));
                    }
                };
                operand(self, side != 1);
                operand(self, side != 0);
                let op = ["add", "sub"][self.pick(2) as usize];
                self.emit(format!("{t}.{op}"));
            }
            9 => {
                self.fexpr(depth + 1, wide);
                self.fexpr(depth + 1, wide);
                let op = ["add", "sub"][self.pick(2) as usize];
                self.emit(format!("{t}.{op}"));
            }
            10 => {
                self.fexpr(depth + 1, wide);
                let l = if wide { ["$y0", "$y1"] } else { ["$x0", "$x1"] }[self.pick(2) as usize];
                self.emit(format!("local.tee {l}"));
            }
            _ => {
                // `l = l + x * y` (acumulador): el resultado va a una local que la propia suma lee.
                let l = if wide { ["$y0", "$y1"] } else { ["$x0", "$x1"] }[self.pick(2) as usize];
                self.emit(format!("local.get {l}"));
                self.fexpr(depth + 1, wide);
                self.fexpr(depth + 1, wide);
                self.emit(format!("{t}.mul"));
                let op = ["add", "sub"][self.pick(2) as usize];
                self.emit(format!("{t}.{op}"));
                self.emit(format!("local.tee {l}"));
            }
        }
    }

    /// Una sentencia: no deja nada en la pila.
    fn stmt(&mut self, depth: u32) {
        if self.floats && self.pick(6) == 0 {
            // Copia de memoria a memoria de 4 u 8 bytes (a veces fuera de la memoria).
            self.addr(0);
            self.addr(0);
            let t = ["i32", "i64", "f32", "f64"][self.pick(4) as usize];
            let (o1, o2) = (self.pick(3) * 4, self.pick(3) * 8);
            self.emit(format!("{t}.load offset={o1}"));
            self.emit(format!("{t}.store offset={o2}"));
            return;
        }
        if self.floats && self.pick(4) == 0 {
            let wide = self.pick(2) == 0;
            self.fexpr(0, wide);
            let l = if wide { ["$y0", "$y1"] } else { ["$x0", "$x1"] }[self.pick(2) as usize];
            self.emit(format!("local.set {l}"));
            return;
        }
        match self.pick(if depth > 2 { 4 } else { 8 }) {
            0 | 1 => {
                self.expr(0);
                if self.pick(3) != 0 {
                    // Casi siempre pequeno, para que las direcciones caigan dentro de la memoria.
                    self.emit("i32.const 1023");
                    self.emit("i32.and");
                }
                let l = self.local();
                self.emit(format!("local.set {l}"));
            }
            2 => {
                self.addr(0);
                self.expr(0);
                let op = ["i32.store", "i32.store8", "i32.store16"][self.pick(3) as usize];
                let off = if self.pick(3) == 0 { self.pick(40) } else { 0 };
                self.emit(format!("{op} offset={off}"));
            }
            3 if self.labels.contains(&true) => {
                // Carga a una local y salto sobre otra (o la misma).
                self.load(0);
                let l = self.local();
                self.emit(format!("local.set {l}"));
                let c = self.local();
                self.emit(format!("local.get {c}"));
                if self.pick(2) == 0 {
                    self.emit("i32.eqz");
                }
                let t = self.target();
                self.emit(format!("br_if {t}"));
            }
            3 => {
                self.expr(0);
                self.emit("drop");
            }
            4 | 5 => {
                self.emit("block");
                self.labels.push(true);
                for _ in 0..1 + self.pick(4) {
                    self.stmt(depth + 1);
                }
                self.labels.pop();
                self.emit("end");
            }
            6 if self.loops < 3 => {
                // Bucle de 1 a 4 vueltas con su propio contador.
                let c = format!("$c{}", self.loops);
                let n = 1 + self.pick(4);
                self.emit("i32.const 0");
                self.emit(format!("local.set {c}"));
                self.emit("loop");
                self.loops += 1;
                self.labels.push(false);
                for _ in 0..1 + self.pick(3) {
                    self.stmt(depth + 1);
                }
                self.labels.pop();
                self.loops -= 1;
                self.emit(format!("local.get {c}"));
                self.emit("i32.const 1");
                self.emit("i32.add");
                self.emit(format!("local.tee {c}"));
                self.emit(format!("i32.const {n}"));
                let cmp = ["i32.lt_u", "i32.lt_s", "i32.ne"][self.pick(3) as usize];
                self.emit(cmp);
                self.emit("br_if 0");
                self.emit("end");
            }
            _ => {
                self.expr(0);
                if self.labels.contains(&true) {
                    let t = self.target();
                    self.emit(format!("br_if {t}"));
                } else {
                    self.emit("drop");
                }
            }
        }
    }

    /// Profundidad de un bloque abierto al que se puede saltar.
    fn target(&mut self) -> usize {
        let ok: Vec<usize> = self.labels.iter().rev().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect();
        ok[self.pick(ok.len() as u64) as usize]
    }

    /// Un modulo con una funcion `f` y otra `m` que resume la memoria. Devuelve el texto con y sin
    /// barreras entre instrucciones.
    fn module(&mut self) -> (String, String) {
        self.out.clear();
        for _ in 0..2 + self.pick(6) {
            self.stmt(0);
        }
        // Resultado: todas las locales mezcladas.
        self.emit("local.get $p0");
        for l in &FUZZ_LOCALS[1..] {
            self.emit(format!("local.get {l}"));
            self.emit("i32.const 31");
            self.emit("i32.mul");
            self.emit("i32.xor");
        }
        if self.floats {
            for (l, wide) in [("$x0", false), ("$x1", false), ("$y0", true), ("$y1", true)] {
                self.emit(format!("local.get {l}"));
                self.float_bits(wide);
                self.emit("i32.xor");
            }
        }
        let head = r#"(module (memory 1)
            (data (i32.const 0) "\01\02\03\04\fe\ff\ff\7f\00\00\00\80\10\00\00\00\ff\00\80\00\05\00\00\00")
            (data (i32.const 64) "\9c\ff\ff\ff\08\00\00\00\aa\55\00\00\00\00\00\00\20\00\00\00")
            (func (export "m") (result i32) (local $i i32) (local $h i32)
              (loop $l
                (local.set $h (i32.add (i32.mul (local.get $h) (i32.const 31)) (i32.load (local.get $i))))
                (local.set $i (i32.add (local.get $i) (i32.const 4)))
                (br_if $l (i32.lt_u (local.get $i) (i32.const 1280))))
              (local.get $h))
            (func (export "f") (param $p0 i32) (param $p1 i32) (param $p2 i32) (result i32)
              (local $l0 i32) (local $l1 i32) (local $l2 i32) (local $l3 i32) (local $c0 i32) (local $c1 i32) (local $c2 i32)
              (local $x0 f32) (local $x1 f32) (local $y0 f64) (local $y1 f64) (local $xt f32) (local $yt f64)
"#;
        let fused = format!("{head}{}))", self.out.join("\n"));
        let plain = format!("{head}{}))", self.out.iter().map(|s| format!("{s}\nblock\nend")).collect::<Vec<_>>().join("\n"));
        (fused, plain)
    }
}

/// Unos 500 modulos al azar (semilla fija): con fusiones y con barreras entre instrucciones dan el
/// mismo resultado, la misma trampa y la misma memoria.
#[test]
fn random_functions_agree_with_and_without_fusions() {
    agree_with_and_without_fusions(false);
}

/// Lo mismo con expresiones en coma flotante: productos fundidos con sumas y restas (`x * y + z`,
/// `x * y - z * w`...) dan los mismos valores que sin fundir (de un NaN se mira que lo sea, no su
/// carga util, que la especificacion deja libre).
#[test]
fn random_float_functions_agree_with_and_without_fusions() {
    agree_with_and_without_fusions(true);
}

/// Las mismas funciones al azar con la memoria compartida (`shared`): todos sus accesos van por el
/// camino general de las memorias compartidas (palabras atomicas) y dan lo mismo que con la porcion.
#[test]
fn random_functions_agree_on_shared_memory() {
    for floats in [false, true] {
        let mut g = Gen { seed: 0x5ba3_ed00 + floats as u64, out: Vec::new(), labels: Vec::new(), loops: 0, floats };
        let args: [[i32; 3]; 3] = [[0, 4, 8], [3, 64, 1], [0x4000_0001, 6, -0x4000_0003]];
        let mut ran = 0;
        for n in 0..250 {
            let (fused, _) = g.module();
            let shared = fused.replacen("(module (memory 1)", "(module (memory 1 1 shared)", 1);
            assert_ne!(shared, fused);
            let run = |text: &str| {
                let mut s = Store::new();
                let mut h = TestHost { limit: Some(50), ..TestHost::default() };
                let Ok(cm) = rsm_wasm::compile(&wasm(text)) else { panic!("no compila:\n{text}") };
                let i = s.instantiate(&cm, &[], &mut h).expect("instancia");
                let mut r = Vec::new();
                for a in args {
                    let v = s.call(func(&s, i, "f"), &a.map(Val::I32), &mut h);
                    let m = s.call(func(&s, i, "m"), &[], &mut h);
                    r.push((v, m));
                }
                r
            };
            let (a, b) = (run(&fused), run(&shared));
            assert_eq!(a, b, "modulo {n}:\n{shared}");
            ran += a.iter().filter(|(v, _)| v.is_ok()).count();
        }
        assert!(ran > 300, "solo {ran} llamadas sin trampa");
    }
}

fn agree_with_and_without_fusions(floats: bool) {
    let mut g = Gen { seed: 0x5eed_0ff5e, out: Vec::new(), labels: Vec::new(), loops: 0, floats };
    let args: [[i32; 3]; 5] = [[0, 4, 8], [3, 64, 1], [-5, 17, 2], [100, 0, -1], [0x4000_0001, 6, -0x4000_0003]];
    let mut ran = 0;
    for n in 0..500 {
        let (fused, plain) = g.module();
        let run = |text: &str| {
            let mut s = Store::new();
            let mut h = TestHost { limit: Some(50), ..TestHost::default() };
            let Ok(cm) = rsm_wasm::compile(&wasm(text)) else { panic!("no compila:\n{text}") };
            let i = s.instantiate(&cm, &[], &mut h).expect("instancia");
            let mut r = Vec::new();
            for a in args {
                let v = s.call(func(&s, i, "f"), &a.map(Val::I32), &mut h);
                let m = s.call(func(&s, i, "m"), &[], &mut h);
                r.push((v, m));
            }
            r
        };
        let (a, b) = (run(&fused), run(&plain));
        assert_eq!(a, b, "modulo {n}:\n{fused}");
        ran += a.iter().filter(|(v, _)| v.is_ok()).count();
    }
    // Que no sea todo trampas.
    assert!(ran > 800, "solo {ran} llamadas sin trampa");
}
