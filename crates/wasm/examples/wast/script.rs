//! Ejecucion de los comandos de un guion `.wast` sobre un almacen.

use crate::nums;
use crate::sexp::Sexp;
use rsm_wasm::types::{FuncType, HeapType, RefType, ValType};
use rsm_wasm::{CompiledModule, Extern, Host, InstantiateError, Store, Trap, TrapKind, Val};
use std::collections::HashMap;
use std::sync::Arc;

/// Anfitrion de la suite: las funciones `spectest.print*` no hacen nada.
pub struct SpecHost;

impl Host for SpecHost {
    fn call(&mut self, _store: &mut Store, _id: u32, _args: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(Vec::new())
    }
}

pub struct State {
    pub store: Store,
    pub host: SpecHost,
    spectest: HashMap<&'static str, Extern>,
    pub registered: HashMap<String, u32>,
    pub named: HashMap<String, u32>,
    pub defs: HashMap<String, Arc<CompiledModule>>,
    pub current: Option<u32>,
    /// Modulos de otro hilo (`thread ... (shared (module $M))`): sus memorias compartidas.
    pub foreign: HashMap<String, Vec<(String, Extern)>>,
    pub registered_foreign: HashMap<String, Vec<(String, Extern)>>,
}

/// Resultado esperado.
#[derive(Debug)]
pub enum Expect {
    Val(Val),
    F32Nan(bool),
    F64Nan(bool),
    /// v128 por carriles: (forma, patrones por carril como texto).
    V128(String, Vec<String>),
    RefNull,
    RefFunc,
    RefExtern(Option<u32>),
    RefAny,
    RefEq,
    RefI31,
    RefStruct,
    RefArray,
    Either(Vec<Expect>),
}

impl State {
    pub fn new() -> State {
        let mut store = Store::new();
        let mut spectest = HashMap::new();
        let f = |p: &[ValType]| FuncType { params: p.to_vec(), results: vec![] };
        use ValType::*;
        for (name, params) in [
            ("print", vec![]),
            ("print_i32", vec![I32]),
            ("print_i64", vec![I64]),
            ("print_f32", vec![F32]),
            ("print_f64", vec![F64]),
            ("print_i32_f32", vec![I32, F32]),
            ("print_f64_f64", vec![F64, F64]),
        ] {
            spectest.insert(name, Extern::Func(store.alloc_host_func(&f(&params), 0)));
        }
        spectest.insert("global_i32", Extern::Global(store.alloc_global(I32, false, Val::I32(666))));
        spectest.insert("global_i64", Extern::Global(store.alloc_global(I64, false, Val::I64(666))));
        spectest.insert("global_f32", Extern::Global(store.alloc_global(F32, false, Val::F32(666.6f32.to_bits()))));
        spectest.insert("global_f64", Extern::Global(store.alloc_global(F64, false, Val::F64(666.6f64.to_bits()))));
        if let Ok(t) = store.alloc_table(RefType::FUNCREF, 10, Some(20), false, Val::FuncRef(None)) {
            spectest.insert("table", Extern::Table(t));
        }
        if let Ok(t) = store.alloc_table(RefType::FUNCREF, 10, Some(20), true, Val::FuncRef(None)) {
            spectest.insert("table64", Extern::Table(t));
        }
        if let Ok(m) = store.alloc_memory(1, Some(2), false, false) {
            spectest.insert("memory", Extern::Memory(m));
        }
        if let Ok(m) = store.alloc_memory(1, Some(2), false, true) {
            spectest.insert("shared_memory", Extern::Memory(m));
        }
        State {
            store,
            host: SpecHost,
            spectest,
            registered: HashMap::new(),
            named: HashMap::new(),
            defs: HashMap::new(),
            current: None,
            foreign: HashMap::new(),
            registered_foreign: HashMap::new(),
        }
    }

    pub fn instantiate(&mut self, cm: &Arc<CompiledModule>) -> Result<u32, InstantiateError> {
        let mut imports = Vec::new();
        for imp in &cm.module.imports {
            let e = if imp.module == "spectest" {
                self.spectest.get(imp.name.as_str()).copied()
            } else {
                match self.registered.get(&imp.module) {
                    Some(&i) => self.store.export(i, &imp.name),
                    None => self.registered_foreign.get(&imp.module).and_then(|ex| ex.iter().find(|(n, _)| *n == imp.name).map(|(_, e)| *e)),
                }
            };
            match e {
                Some(e) => imports.push(e),
                None => return Err(InstantiateError::Link(format!("unknown import {}.{}", imp.module, imp.name))),
            }
        }
        self.store.instantiate(cm, &imports, &mut self.host)
    }

    fn instance(&self, id: Option<&Sexp>) -> Result<u32, String> {
        match id.and_then(|s| s.atom()) {
            Some(n) => self.named.get(n).copied().ok_or_else(|| format!("instancia desconocida {n}")),
            None => self.current.ok_or_else(|| "sin modulo actual".to_string()),
        }
    }

    /// `(invoke $id? "f" args)` o `(get $id? "g")`.
    pub fn action(&mut self, s: &Sexp) -> Result<Result<Vec<Val>, Trap>, String> {
        let l = s.list().ok_or("accion esperada")?;
        let mut i = 1;
        let id = if l.get(1).is_some_and(|x| x.is_id()) {
            i += 1;
            Some(&l[1])
        } else {
            None
        };
        let inst = self.instance(id)?;
        let name = String::from_utf8_lossy(l.get(i).and_then(|x| x.string()).ok_or("nombre esperado")?).into_owned();
        i += 1;
        match s.head() {
            Some("invoke") => {
                let mut args = Vec::new();
                for a in &l[i..] {
                    args.push(parse_val(a)?);
                }
                let Some(Extern::Func(f)) = self.store.export(inst, &name) else { return Err(format!("funcion desconocida {name}")) };
                Ok(self.store.call(f, &args, &mut self.host))
            }
            Some("get") => {
                let Some(Extern::Global(g)) = self.store.export(inst, &name) else { return Err(format!("global desconocida {name}")) };
                Ok(Ok(vec![self.store.global_get(g).ok_or("global")?]))
            }
            _ => Err("accion desconocida".into()),
        }
    }
}

fn v128_from(shape: &str, lanes: &[&str]) -> Option<u128> {
    let mut b = Vec::new();
    for a in lanes {
        match shape {
            "i8x16" => b.push(nums::parse_i32(a)? as u8),
            "i16x8" => b.extend((nums::parse_i32(a)? as u16).to_le_bytes()),
            "i32x4" => b.extend(nums::parse_i32(a)?.to_le_bytes()),
            "i64x2" => b.extend(nums::parse_i64(a)?.to_le_bytes()),
            "f32x4" => b.extend(nums::parse_f32(a)?.to_le_bytes()),
            "f64x2" => b.extend(nums::parse_f64(a)?.to_le_bytes()),
            _ => return None,
        }
    }
    let a: [u8; 16] = b.try_into().ok()?;
    Some(u128::from_le_bytes(a))
}

pub fn parse_val(s: &Sexp) -> Result<Val, String> {
    let l = s.list().ok_or("valor esperado")?;
    let head = s.head().ok_or("valor esperado")?;
    let arg = l.get(1).and_then(|x| x.atom()).unwrap_or("");
    Ok(match head {
        "i32.const" => Val::I32(nums::parse_i32(arg).ok_or("i32")?),
        "i64.const" => Val::I64(nums::parse_i64(arg).ok_or("i64")?),
        "f32.const" => Val::F32(nums::parse_f32(arg).ok_or("f32")?),
        "f64.const" => Val::F64(nums::parse_f64(arg).ok_or("f64")?),
        "v128.const" => {
            let lanes: Vec<&str> = l[2..].iter().filter_map(|x| x.atom()).collect();
            Val::V128(v128_from(arg, &lanes).ok_or("v128")?)
        }
        "ref.null" => match arg {
            "extern" | "noextern" => Val::ExternRef(None),
            "exn" | "noexn" => Val::ExnRef(None),
            _ => Val::FuncRef(None),
        },
        "ref.extern" | "ref.host" => Val::ExternRef(Some(nums::parse_u32(arg).ok_or("ref.extern")?)),
        _ => return Err(format!("valor desconocido {head}")),
    })
}

pub fn parse_expect(s: &Sexp) -> Result<Expect, String> {
    let l = s.list().ok_or("resultado esperado")?;
    let head = s.head().ok_or("resultado esperado")?;
    let arg = l.get(1).and_then(|x| x.atom()).unwrap_or("");
    Ok(match head {
        "either" => Expect::Either(l[1..].iter().map(parse_expect).collect::<Result<_, _>>()?),
        "f32.const" if arg == "nan:canonical" || arg == "nan:arithmetic" => Expect::F32Nan(arg == "nan:canonical"),
        "f64.const" if arg == "nan:canonical" || arg == "nan:arithmetic" => Expect::F64Nan(arg == "nan:canonical"),
        "v128.const" => Expect::V128(arg.to_string(), l[2..].iter().filter_map(|x| x.atom()).map(|s| s.to_string()).collect()),
        "ref.null" => Expect::RefNull,
        "ref.func" => Expect::RefFunc,
        "ref.extern" | "ref.host" => Expect::RefExtern(nums::parse_u32(arg)),
        "ref.eq" => Expect::RefEq,
        "ref.i31" => Expect::RefI31,
        "ref.struct" => Expect::RefStruct,
        "ref.array" => Expect::RefArray,
        "ref.any" | "ref.exn" => Expect::RefAny,
        _ => Expect::Val(parse_val(s)?),
    })
}

fn nan32(b: u32, canonical: bool) -> bool {
    let f = f32::from_bits(b);
    f.is_nan() && (if canonical { b & 0x7fff_ffff == 0x7fc0_0000 } else { b & 0x0040_0000 != 0 })
}

fn nan64(b: u64, canonical: bool) -> bool {
    let f = f64::from_bits(b);
    f.is_nan() && (if canonical { b & 0x7fff_ffff_ffff_ffff == 0x7ff8_0000_0000_0000 } else { b & 0x0008_0000_0000_0000 != 0 })
}

pub fn matches(store: &Store, v: &Val, e: &Expect) -> bool {
    use rsm_wasm::RefKind;
    let kind = |v: &Val| match v {
        Val::AnyRef(x) => store.ref_kind(*x),
        _ => RefKind::Null,
    };
    match (e, v) {
        (Expect::Either(es), _) => es.iter().any(|e| matches(store, v, e)),
        (Expect::RefI31, _) => matches!(kind(v), RefKind::I31(_)),
        (Expect::RefStruct, _) => kind(v) == RefKind::Struct,
        (Expect::RefArray, _) => kind(v) == RefKind::Array,
        (Expect::RefEq, _) => matches!(kind(v), RefKind::I31(_) | RefKind::Struct | RefKind::Array),
        (Expect::RefAny, Val::AnyRef(_)) => true,
        (Expect::Val(Val::F32(a)), Val::F32(b)) => a == b,
        (Expect::Val(x), _) => x == v,
        (Expect::F32Nan(c), Val::F32(b)) => nan32(*b, *c),
        (Expect::F64Nan(c), Val::F64(b)) => nan64(*b, *c),
        (Expect::RefNull, Val::FuncRef(None) | Val::ExternRef(None) | Val::ExnRef(None)) => true,
        (Expect::RefFunc, Val::FuncRef(Some(_))) => true,
        (Expect::RefExtern(n), Val::ExternRef(Some(x))) => n.is_none_or(|n| n == *x),
        // Un valor interno externalizado (`extern.convert_any`): es un externref no nulo.
        (Expect::RefExtern(None), Val::AnyRef(_)) => true,
        (Expect::RefAny, Val::ExternRef(Some(_)) | Val::ExnRef(Some(_))) => true,
        (Expect::V128(shape, lanes), Val::V128(x)) => {
            let bytes = x.to_le_bytes();
            let n = lanes.len();
            if n == 0 {
                return false;
            }
            let w = 16 / n;
            lanes.iter().enumerate().all(|(i, pat)| {
                let lane = &bytes[i * w..i * w + w];
                match (shape.as_str(), pat.as_str()) {
                    ("f32x4", "nan:canonical" | "nan:arithmetic") => nan32(u32::from_le_bytes(lane.try_into().unwrap_or([0; 4])), pat == "nan:canonical"),
                    ("f64x2", "nan:canonical" | "nan:arithmetic") => nan64(u64::from_le_bytes(lane.try_into().unwrap_or([0; 8])), pat == "nan:canonical"),
                    _ => {
                        let mut one = vec![pat.as_str(); n];
                        one[i] = pat;
                        match v128_from(shape, &one) {
                            Some(e) => e.to_le_bytes()[i * w..i * w + w] == *lane,
                            None => false,
                        }
                    }
                }
            })
        }
        _ => false,
    }
}

/// Clase de trampa que espera un `assert_trap` por su mensaje.
pub fn trap_matches(t: &Trap, msg: &str) -> bool {
    let k = &t.kind;
    match k {
        TrapKind::Exception(_) => msg.contains("exception"),
        TrapKind::StackExhausted => msg.contains("exhausted") || msg.contains("stack"),
        _ => {
            let s = t.to_string();
            msg.starts_with(&s) || s.starts_with(msg) || msg.contains(&s) || (k == &TrapKind::Unreachable && msg.contains("unreachable"))
        }
    }
}

#[allow(dead_code)]
fn _types(_: HeapType) {}
