//! Medida del interprete: `cargo run --release -p rsm-wasm --example bench -- <modulo.wasm> <export> [args i32...]`.
//! Las importaciones de funciones se cubren con funciones que devuelven ceros.
#![forbid(unsafe_code)]

use rsm_wasm::module::ImportDesc;
use rsm_wasm::types::ValType;
use rsm_wasm::{Extern, Host, Store, Trap, Val};
use std::time::Instant;

struct Nulo;

impl Host for Nulo {
    fn call(&mut self, store: &mut Store, id: u32, _args: &[Val]) -> Result<Vec<Val>, Trap> {
        let _ = (store, id);
        Ok(Vec::new())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(path), Some(export)) = (args.first(), args.get(1)) else {
        eprintln!("uso: bench <modulo.wasm> <export> [args i32...]");
        std::process::exit(2);
    };
    let bytes = std::fs::read(path).expect("no se pudo leer el modulo");
    let t0 = Instant::now();
    let cm = rsm_wasm::compile(&bytes).expect("modulo no valido");
    let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if export == "--listar" {
        for imp in &cm.module.imports {
            println!("importa {}.{} {:?}", imp.module, imp.name, imp.desc);
        }
        for e in &cm.module.exports {
            println!("exporta {} {:?} {}", e.name, e.kind, e.index);
        }
        return;
    }
    let mut store = Store::new();
    let mut imports = Vec::new();
    for imp in &cm.module.imports {
        match &imp.desc {
            ImportDesc::Func(t) => {
                let ft = cm.module.types[*t as usize].func().cloned().unwrap_or_default();
                if !ft.results.is_empty() {
                    eprintln!("importacion con resultados no soportada en la medida: {}.{}", imp.module, imp.name);
                    std::process::exit(2);
                }
                imports.push(Extern::Func(store.alloc_host_func(&ft, 0)));
            }
            ImportDesc::Memory(m) => imports.push(Extern::Memory(store.alloc_memory(m.limits.min, m.limits.max, m.memory64, false).expect("memoria"))),
            _ => {
                eprintln!("importacion no soportada en la medida: {}.{}", imp.module, imp.name);
                std::process::exit(2);
            }
        }
    }
    let inst = store.instantiate(&cm, &imports, &mut Nulo).expect("instanciacion");
    let Some(Extern::Func(f)) = store.export(inst, export) else {
        eprintln!("no existe la funcion {export}");
        std::process::exit(2);
    };
    let ft = store.func_type(f).cloned().unwrap_or_default();
    let vals: Vec<Val> = ft
        .params
        .iter()
        .zip(args[2..].iter().chain(std::iter::repeat(&"0".to_string())))
        .map(|(t, a)| match t {
            ValType::I64 => Val::I64(a.parse().unwrap_or(0)),
            _ => Val::I32(a.parse().unwrap_or(0)),
        })
        .collect();
    let t1 = Instant::now();
    let r = store.call(f, &vals, &mut Nulo);
    let run_ms = t1.elapsed().as_secs_f64() * 1000.0;
    println!("compilacion {compile_ms:.1} ms, ejecucion {run_ms:.1} ms, resultado {r:?}");
    // Con `--features perfil`: instrucciones internas ejecutadas por clase.
    #[cfg(feature = "perfil")]
    {
        let p = store.profile();
        let total: u64 = p.iter().map(|x| x.0).sum();
        println!("instrucciones ejecutadas {total}");
        for (n, i) in p.iter().take(15) {
            println!("{n:>12} {:5.1}% {i}", *n as f64 * 100.0 / total as f64);
        }
        for (n, i) in store.profile_pairs().iter().take(10) {
            println!("{n:>12} {:5.1}% {i}", *n as f64 * 100.0 / total as f64);
        }
    }
}
