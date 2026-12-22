//! Ejecutor de la suite oficial de WebAssembly (`WebAssembly/spec`, `test/core`, formato `.wast`).
//!
//! Uso: `cargo run --release -p rsm-wasm --example wast -- <carpeta o archivo> [--detalle]`.
//! Lee los `.wast` con un lector propio (expresiones S y WAT a binario), decodifica y valida cada
//! modulo y comprueba los `assert_*`. Imprime por archivo `superadas/total` y, al final, lineas
//! `SUITE wasm-spec <clave> <valor>` que recoge `cargo x suites`.
#![forbid(unsafe_code)]

mod instr;
mod names;
mod nums;
mod script;
mod sexp;
mod wat;

use rsm_wasm::{InstantiateError, TrapKind};
use sexp::Sexp;
use std::path::{Path, PathBuf};

#[derive(Default, Clone, Copy)]
struct Counts {
    pass: u64,
    fail: u64,
    skip: u64,
}

impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, o: Counts) {
        self.pass += o.pass;
        self.fail += o.fail;
        self.skip += o.skip;
    }
}

enum ModSrc {
    Bytes(Vec<u8>),
    QuoteBytes(Vec<u8>),
    Quote,
    Error(String),
}

/// Binario de un `(module ...)` del guion.
fn module_bytes(s: &Sexp) -> ModSrc {
    let Some(l) = s.list() else { return ModSrc::Error("modulo esperado".into()) };
    let mut i = 1;
    if l.get(i).and_then(|x| x.atom()) == Some("definition") {
        i += 1;
    }
    if l.get(i).is_some_and(|x| x.is_id()) {
        i += 1;
    }
    match l.get(i).and_then(|x| x.atom()) {
        Some("binary") => {
            let mut b = Vec::new();
            for x in &l[i + 1..] {
                match x.string() {
                    Some(s) => b.extend_from_slice(s),
                    None => return ModSrc::Error("cadena esperada en module binary".into()),
                }
            }
            ModSrc::Bytes(b)
        }
        Some("quote") => {
            // Texto del modulo en cadenas: solo se usa en `module quote` validos (no en assert_malformed).
            let mut text = b"(module ".to_vec();
            for x in &l[i + 1..] {
                text.extend_from_slice(x.string().unwrap_or_default());
                text.push(b' ');
            }
            text.push(b')');
            match sexp::parse(&text) {
                Ok(v) if v.len() == 1 => match wat::Module::build(&v[0].list().unwrap_or(&[])[1..]) {
                    Ok(b) => ModSrc::QuoteBytes(b),
                    Err(_) => ModSrc::Quote,
                },
                _ => ModSrc::Quote,
            }
        }
        _ => match wat::Module::build(&l[i..]) {
            Ok(b) => ModSrc::Bytes(b),
            Err(e) => ModSrc::Error(e),
        },
    }
}

struct Runner {
    detail: bool,
    file: String,
}

impl Runner {
    fn report(&self, ok: bool, line: usize, what: &str, c: &mut Counts) {
        if ok {
            c.pass += 1;
        } else {
            c.fail += 1;
            if self.detail {
                println!("  FALLO {}:{line}: {what}", self.file);
            }
        }
    }

    fn run_file(&mut self, path: &Path) -> Counts {
        let mut c = Counts::default();
        let src = match std::fs::read(path) {
            Ok(s) => s,
            Err(e) => {
                println!("  no se pudo leer {}: {e}", path.display());
                c.fail += 1;
                return c;
            }
        };
        let cmds = match sexp::parse(&src) {
            Ok(c) => c,
            Err(e) => {
                println!("  {}: {e}", path.display());
                c.fail += 1;
                return c;
            }
        };
        let mut st = script::State::new();
        for cmd in &cmds {
            let line = cmd.line();
            let Some(l) = cmd.list() else { continue };
            let head = cmd.head().unwrap_or("");
            match head {
                "module" => {
                    if l.get(1).and_then(|x| x.atom()) == Some("instance") {
                        let inst = l.get(2).and_then(|x| x.atom()).map(|s| s.to_string());
                        let def = l.get(3).and_then(|x| x.atom()).unwrap_or("");
                        let Some(cm) = st.defs.get(def).cloned() else {
                            self.report(false, line, "definicion desconocida", &mut c);
                            continue;
                        };
                        match st.instantiate(&cm) {
                            Ok(i) => {
                                st.current = Some(i);
                                if let Some(n) = inst {
                                    st.named.insert(n, i);
                                }
                                c.pass += 1;
                            }
                            Err(e) => self.report(false, line, &format!("instanciacion: {e:?}"), &mut c),
                        }
                        continue;
                    }
                    let definition = l.get(1).and_then(|x| x.atom()) == Some("definition");
                    let id_pos = if definition { 2 } else { 1 };
                    let id = l.get(id_pos).filter(|x| x.is_id()).and_then(|x| x.atom()).map(|s| s.to_string());
                    let src = match module_bytes(cmd) {
                        ModSrc::QuoteBytes(b) => ModSrc::Bytes(b),
                        x => x,
                    };
                    match src {
                        ModSrc::Bytes(b) => match rsm_wasm::compile(&b) {
                            Ok(cm) => {
                                if definition {
                                    if let Some(id) = id {
                                        st.defs.insert(id, cm);
                                    }
                                    c.pass += 1;
                                    continue;
                                }
                                match st.instantiate(&cm) {
                                    Ok(i) => {
                                        st.current = Some(i);
                                        if let Some(id) = id {
                                            st.named.insert(id, i);
                                        }
                                        c.pass += 1;
                                    }
                                    Err(e) => self.report(false, line, &format!("instanciacion: {e:?}"), &mut c),
                                }
                            }
                            Err(e) => {
                                if let Some(d) = std::env::var_os("RSM_WAST_VOLCAR") {
                                    let _ = std::fs::write(PathBuf::from(d).join(format!("{}-{line}.wasm", self.file.replace('/', "_"))), &b);
                                }
                                self.report(false, line, &format!("modulo valido rechazado: {e}"), &mut c)
                            }
                        },
                        ModSrc::Quote | ModSrc::QuoteBytes(_) => c.skip += 1,
                        ModSrc::Error(e) => self.report(false, line, &format!("WAT: {e}"), &mut c),
                    }
                }
                "register" => {
                    let name = l.get(1).and_then(|x| x.string()).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
                    let inst = match l.get(2).and_then(|x| x.atom()) {
                        Some(n) => st.named.get(n).copied(),
                        None => st.current,
                    };
                    if let Some(i) = inst {
                        st.registered.insert(name, i);
                    }
                }
                "invoke" | "get" => match st.action(cmd) {
                    Ok(Ok(_)) => c.pass += 1,
                    Ok(Err(t)) => self.report(false, line, &format!("trampa inesperada: {t}"), &mut c),
                    Err(e) => self.report(false, line, &e, &mut c),
                },
                "assert_return" => {
                    let Some(act) = l.get(1) else { continue };
                    let expects: Result<Vec<script::Expect>, String> = l[2..].iter().map(script::parse_expect).collect();
                    match (st.action(act), expects) {
                        (Ok(Ok(vals)), Ok(ex)) => {
                            let ok = vals.len() == ex.len() && vals.iter().zip(&ex).all(|(v, e)| script::matches(&st.store, v, e));
                            self.report(ok, line, &format!("assert_return: {vals:?} frente a {ex:?}"), &mut c);
                        }
                        (Ok(Err(t)), _) => self.report(false, line, &format!("assert_return: trampa {t}"), &mut c),
                        (Err(e), _) | (_, Err(e)) => self.report(false, line, &format!("assert_return: {e}"), &mut c),
                    }
                }
                "assert_trap" | "assert_exhaustion" | "assert_exception" => {
                    let Some(act) = l.get(1) else { continue };
                    let msg = l.get(2).and_then(|x| x.string()).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
                    if act.is_list("module") {
                        // Trampa al instanciar.
                        match module_bytes(act) {
                            ModSrc::Bytes(b) => match rsm_wasm::compile(&b).map_err(|e| e.to_string()).map(|cm| st.instantiate(&cm)) {
                                Ok(Err(InstantiateError::Trap(t))) => {
                                    self.report(script::trap_matches(&t, &msg), line, &format!("trampa {t} frente a {msg}"), &mut c)
                                }
                                other => self.report(false, line, &format!("{head}: {other:?}"), &mut c),
                            },
                            _ => c.skip += 1,
                        }
                        continue;
                    }
                    match st.action(act) {
                        Ok(Err(t)) => {
                            let ok = match head {
                                "assert_exception" => matches!(t.kind, TrapKind::Exception(_)),
                                "assert_exhaustion" => t.kind == TrapKind::StackExhausted,
                                _ => script::trap_matches(&t, &msg),
                            };
                            self.report(ok, line, &format!("{head}: {t} frente a {msg}"), &mut c);
                        }
                        Ok(Ok(v)) => self.report(false, line, &format!("{head}: sin trampa ({v:?})"), &mut c),
                        Err(e) => self.report(false, line, &format!("{head}: {e}"), &mut c),
                    }
                }
                "assert_unlinkable" | "assert_uninstantiable" => match l.get(1).map(module_bytes) {
                    Some(ModSrc::Bytes(b)) => match rsm_wasm::compile(&b) {
                        Ok(cm) => match st.instantiate(&cm) {
                            Err(InstantiateError::Link(_)) if head == "assert_unlinkable" => c.pass += 1,
                            Err(InstantiateError::Trap(_)) if head == "assert_uninstantiable" => c.pass += 1,
                            other => self.report(false, line, &format!("{head}: {other:?}"), &mut c),
                        },
                        Err(e) => self.report(false, line, &format!("{head}: no compila: {e}"), &mut c),
                    },
                    _ => c.skip += 1,
                },
                "assert_invalid" | "assert_malformed" => {
                    let kind = head;
                    match l.get(1).map(module_bytes) {
                        Some(ModSrc::Bytes(b)) => match rsm_wasm::decode(&b) {
                            Ok(_) => self.report(
                                false,
                                line,
                                &format!(
                                    "{kind}: aceptado ({})",
                                    l.get(2).and_then(|x| x.string()).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default()
                                ),
                                &mut c,
                            ),
                            Err(_) => c.pass += 1,
                        },
                        Some(ModSrc::Quote | ModSrc::QuoteBytes(_)) => c.skip += 1,
                        // Un texto mal formado que el lector rechaza cuenta como superado solo en assert_malformed.
                        Some(ModSrc::Error(e)) => {
                            if kind == "assert_malformed" {
                                c.pass += 1;
                            } else {
                                self.report(false, line, &format!("WAT en assert_invalid: {e}"), &mut c);
                            }
                        }
                        None => c.skip += 1,
                    }
                }
                _ => c.skip += 1,
            }
        }
        c
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    v.sort();
    for p in v {
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|e| e == "wast") {
            out.push(p);
        }
    }
}

fn run_dir(root: &Path, detail: bool) -> Counts {
    let mut files = Vec::new();
    if root.is_dir() {
        collect(root, &mut files);
    } else {
        files.push(root.to_path_buf());
    }
    let mut total = Counts::default();
    for f in &files {
        let rel = f.strip_prefix(root).unwrap_or(f).display().to_string().replace('\\', "/");
        let mut r = Runner { detail, file: rel.clone() };
        let c = r.run_file(f);
        println!("{rel} {}/{} (omitidas {})", c.pass, c.pass + c.fail, c.skip);
        total += c;
    }
    total
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let detail = args.iter().any(|a| a == "--detalle");
    let Some(root) = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("uso: wast <repositorio de la especificacion | carpeta | archivo.wast> [--detalle]");
        std::process::exit(2);
    };
    // Con la raiz del repositorio `WebAssembly/spec`: `test/core` y `test/legacy` por separado.
    let sets: Vec<(&str, PathBuf)> = if root.join("test/core").is_dir() {
        vec![("core", root.join("test/core")), ("legacy", root.join("test/legacy"))]
    } else {
        vec![("total", root.clone())]
    };
    let mut lines = Vec::new();
    for (key, dir) in sets {
        let t = run_dir(&dir, detail);
        println!("TOTAL {key} {}/{} (omitidas {})", t.pass, t.pass + t.fail, t.skip);
        lines.push(format!("SUITE wasm-spec {key} {}", t.pass));
    }
    for l in lines {
        println!("{l}");
    }
}
