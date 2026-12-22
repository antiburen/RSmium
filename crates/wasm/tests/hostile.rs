//! Entradas hostiles para el decodificador y el validador: ni panicos, ni recursion, ni reservas
//! dictadas por cuentas declaradas. `RSM_FUZZ_ITERS` sube las iteraciones.
#![forbid(unsafe_code)]

use rsm_wasm::{ErrorKind, decode};

fn leb(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    leb(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// Modulo con un tipo `[] -> []`, una funcion y el cuerpo dado (sin locales; `code` incluye el `end`).
fn module_with_body(code: &[u8]) -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    section(&mut m, 1, &[1, 0x60, 0, 0]);
    section(&mut m, 3, &[1, 0]);
    let mut body = vec![0];
    body.extend_from_slice(code);
    let mut c = vec![1];
    leb(&mut c, body.len() as u64);
    c.extend(body);
    section(&mut m, 10, &c);
    m
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn iters(default: usize) -> usize {
    std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Modulo de muestra con casi todas las secciones.
fn sample() -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    // Tipos: (i32 i32) -> i32 y [] -> [].
    section(&mut m, 1, &[2, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 0x60, 0, 0]);
    // Importacion de una funcion.
    section(&mut m, 2, &[1, 1, b'm', 1, b'f', 0, 1]);
    section(&mut m, 3, &[2, 0, 1]);
    section(&mut m, 4, &[1, 0x70, 0, 2]);
    section(&mut m, 5, &[1, 1, 1, 2]);
    section(&mut m, 6, &[1, 0x7f, 1, 0x41, 5, 0x0b]);
    section(&mut m, 7, &[1, 3, b'a', b'd', b'd', 0, 1]);
    section(&mut m, 9, &[1, 0, 0x41, 0, 0x0b, 2, 1, 2]);
    section(&mut m, 12, &[1]);
    let add = [0, 0x20, 0, 0x20, 1, 0x6a, 0x0b];
    let other = [0, 0x02, 0x40, 0x41, 1, 0x0d, 0, 0x0b, 0x41, 0, 0x41, 0, 0x36, 2, 0, 0x0b];
    let mut code = vec![2];
    leb(&mut code, add.len() as u64);
    code.extend(add);
    leb(&mut code, other.len() as u64);
    code.extend(other);
    section(&mut m, 10, &code);
    section(&mut m, 11, &[1, 0, 0x41, 0, 0x0b, 3, b'a', b'b', b'c']);
    m
}

#[test]
fn sample_is_valid() {
    let m = decode(&sample()).expect("valido");
    assert_eq!(m.funcs.len(), 3);
    assert_eq!(m.num_imported_funcs, 1);
    assert_eq!(m.exports[0].name, "add");
    assert_eq!(m.data_bytes(&m.datas[0]), b"abc");
}

#[test]
fn mutated_modules_never_panic() {
    let base = sample();
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut accepted = 0;
    for _ in 0..iters(20_000) {
        let mut m = base.clone();
        for _ in 0..1 + rng.below(4) {
            match rng.below(4) {
                0 => {
                    let i = 8 + rng.below(m.len() - 8);
                    m[i] = rng.next() as u8;
                }
                1 => {
                    let n = 8 + rng.below(m.len() - 8);
                    m.truncate(n);
                }
                2 => {
                    let i = 8 + rng.below(m.len() - 8);
                    m.insert(i, rng.next() as u8);
                }
                _ => {
                    let i = 8 + rng.below(m.len() - 8);
                    m[i] = [0x00, 0x7f, 0x80, 0xff, 0x40][rng.below(5)];
                }
            }
            if m.len() <= 8 {
                break;
            }
        }
        if decode(&m).is_ok() {
            accepted += 1;
        }
    }
    // Algunas mutaciones siguen siendo validas; lo importante es que ninguna haga panico.
    assert!(accepted > 0);
}

#[test]
fn random_bodies_never_panic() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for _ in 0..iters(20_000) {
        let n = rng.below(64);
        let code: Vec<u8> = (0..n).map(|_| rng.next() as u8).chain([0x0b]).collect();
        let _ = decode(&module_with_body(&code));
    }
}

#[test]
fn huge_declared_counts_are_rejected_without_allocating() {
    // Seccion de tipos que declara 2^32-1 tipos en 5 bytes.
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    section(&mut m, 1, &[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert!(decode(&m).is_err());
    // Locales: dos grupos que suman mas de 2^32.
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    section(&mut m, 1, &[1, 0x60, 0, 0]);
    section(&mut m, 3, &[1, 0]);
    section(&mut m, 10, &[1, 13, 2, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x7f, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x7f]);
    assert!(decode(&m).is_err());
    // br_table con 2^32-1 destinos.
    assert!(decode(&module_with_body(&[0x41, 0, 0x0e, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x0b])).is_err());
}

#[test]
fn deep_nesting_is_bounded() {
    // 50 000 bloques anidados: valido y sin recursion.
    let n = 50_000;
    let mut code = [0x02u8, 0x40].repeat(n);
    code.extend(std::iter::repeat_n(0x0b, n));
    code.push(0x0b);
    assert!(decode(&module_with_body(&code)).is_ok());
    // Por encima del limite: error, no desbordamiento de pila.
    let n = rsm_wasm::limits::MAX_BLOCK_DEPTH + 1;
    let mut code = [0x02u8, 0x40].repeat(n);
    code.extend(std::iter::repeat_n(0x0b, n));
    code.push(0x0b);
    let e = decode(&module_with_body(&code)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
}

#[test]
fn truncated_body_is_malformed() {
    let e = decode(&module_with_body(&[0x41])).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Malformed);
}

#[test]
fn header_checks() {
    assert!(decode(b"").is_err());
    assert!(decode(b"\0asm").is_err());
    assert!(decode(b"\0asm\x02\0\0\0").is_err());
    assert!(decode(b"\0asm\x01\0\0\0").is_ok());
    // Seccion repetida y fuera de orden.
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    section(&mut m, 1, &[0]);
    section(&mut m, 1, &[0]);
    assert!(decode(&m).is_err());
}

/// Anfitrion que devuelve ceros del tipo de cada funcion y corta la ejecucion tras unas pocas consultas.
struct Cutoff(u32, Vec<Vec<rsm_wasm::types::ValType>>);

fn zero(t: &rsm_wasm::types::ValType) -> rsm_wasm::Val {
    use rsm_wasm::Val;
    use rsm_wasm::types::ValType;
    match t {
        ValType::I32 => Val::I32(0),
        ValType::I64 => Val::I64(0),
        ValType::F32 => Val::F32(0),
        ValType::F64 => Val::F64(0),
        ValType::V128 => Val::V128(0),
        ValType::Ref(_) => Val::FuncRef(None),
    }
}

impl rsm_wasm::Host for Cutoff {
    fn call(&mut self, _store: &mut rsm_wasm::Store, id: u32, _args: &[rsm_wasm::Val]) -> Result<Vec<rsm_wasm::Val>, rsm_wasm::Trap> {
        Ok(self.1.get(id as usize).map(|r| r.iter().map(zero).collect()).unwrap_or_default())
    }
    fn check_interrupt(&mut self) -> Result<(), rsm_wasm::Trap> {
        self.0 += 1;
        if self.0 > 4 { Err(rsm_wasm::Trap::new(rsm_wasm::TrapKind::Interrupted)) } else { Ok(()) }
    }
}

#[test]
fn mutated_modules_execute_without_panic() {
    use rsm_wasm::types::{FuncType, ValType};
    use rsm_wasm::{Extern, Store, Val};
    let base = sample();
    let mut rng = Rng(0x51ed_270b_1d2c_4e39);
    let mut ran = 0;
    for _ in 0..iters(5_000) {
        let mut m = base.clone();
        for _ in 0..rng.below(3) {
            let i = 8 + rng.below(m.len() - 8);
            m[i] = rng.next() as u8;
        }
        let Ok(cm) = rsm_wasm::compile(&m) else { continue };
        let mut store = Store::new();
        let mut host = Cutoff(0, Vec::new());
        let mut imports = Vec::new();
        for imp in &cm.module.imports {
            match &imp.desc {
                rsm_wasm::module::ImportDesc::Func(t) => {
                    let ft: FuncType = cm.module.types[*t as usize].func().cloned().unwrap_or_default();
                    // Referencias a tipos del modulo no se pueden expresar en una funcion suelta: se omite.
                    if ft.params.iter().chain(&ft.results).any(|v| matches!(v, ValType::Ref(_))) {
                        imports.push(Extern::Global(u32::MAX));
                        continue;
                    }
                    host.1.push(ft.results.clone());
                    imports.push(Extern::Func(store.alloc_host_func(&ft, host.1.len() as u32 - 1)));
                }
                _ => imports.push(Extern::Global(u32::MAX)),
            }
        }
        let inst = match store.instantiate(&cm, &imports, &mut host) {
            Ok(i) => i,
            Err(e) => {
                if m == base {
                    panic!("{e:?}");
                }
                continue;
            }
        };
        for (_, e) in store.exports(inst).to_vec() {
            if let Extern::Func(f) = e {
                let ft = store.func_type(f).cloned().unwrap_or_default();
                let args: Vec<Val> = ft
                    .params
                    .iter()
                    .map(|t| match t {
                        ValType::I64 => Val::I64(rng.next() as i64),
                        ValType::F32 => Val::F32(rng.next() as u32),
                        ValType::F64 => Val::F64(rng.next()),
                        ValType::V128 => Val::V128(rng.next() as u128),
                        ValType::Ref(_) => Val::FuncRef(None),
                        _ => Val::I32(rng.next() as i32),
                    })
                    .collect();
                let _ = store.call(f, &args, &mut host);
                ran += 1;
            }
        }
    }
    assert!(ran > 0);
}
