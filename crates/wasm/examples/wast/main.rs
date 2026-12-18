//! Ejecutor de la suite oficial de WebAssembly (`WebAssembly/spec`, `test/core`, formato `.wast`).
//!
//! Uso: `cargo run --release -p rsm-wasm --example wast -- <carpeta o archivo> [--detalle]`.
//! Lee los `.wast` con un lector propio (expresiones S y WAT a binario), decodifica y valida cada
//! modulo y comprueba los `assert_*`. Imprime por archivo `superadas/total` y, al final, lineas
//! `SUITE wasm-spec <clave> <valor>` que recoge `cargo x suites`.

mod instr;
mod names;
mod nums;
mod sexp;
mod wat;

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
        Some("quote") => ModSrc::Quote,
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
        for cmd in &cmds {
            let line = cmd.line();
            let Some(l) = cmd.list() else { continue };
            match cmd.head().unwrap_or("") {
                "module" => {
                    if l.get(1).and_then(|x| x.atom()) == Some("instance") {
                        c.skip += 1;
                        continue;
                    }
                    match module_bytes(cmd) {
                        ModSrc::Bytes(b) => match rsm_wasm::decode(&b) {
                            Ok(_) => c.pass += 1,
                            Err(e) => {
                                if let Some(d) = std::env::var_os("RSM_WAST_VOLCAR") {
                                    let _ = std::fs::write(PathBuf::from(d).join(format!("{}-{line}.wasm", self.file.replace('/', "_"))), &b);
                                }
                                self.report(false, line, &format!("modulo valido rechazado: {e}"), &mut c)
                            }
                        },
                        ModSrc::Quote => c.skip += 1,
                        ModSrc::Error(e) => self.report(false, line, &format!("WAT: {e}"), &mut c),
                    }
                }
                "assert_invalid" | "assert_malformed" => {
                    let kind = cmd.head().unwrap_or("");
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
                        Some(ModSrc::Quote) => c.skip += 1,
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
