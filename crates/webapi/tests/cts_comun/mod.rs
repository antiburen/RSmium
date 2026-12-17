//! Lo comun de los arneses de la suite de Khronos de WebGL (el de `rsm-webapi` y el del motor):
//! lista de pruebas, XHR sincrono simulado y recuento.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Lista de pruebas de un `00_test_list.txt` (recursiva).
pub fn list(root: &Path, dir: &str, out: &mut Vec<String>, webgl2: bool) {
    let Ok(text) = std::fs::read_to_string(root.join(dir).join("00_test_list.txt")) else { return };
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        let mut words = l.split_whitespace().peekable();
        let mut skip = false;
        let mut name = None;
        while let Some(w) = words.next() {
            match w {
                "--min-version" => {
                    let v = words.next().unwrap_or("");
                    skip |= v.starts_with("2.") && !webgl2;
                }
                "--max-version" => {
                    words.next();
                }
                "--slow" => {}
                w => name = Some(w.to_string()),
            }
        }
        let Some(name) = name else { continue };
        if skip || name.contains("offscreencanvas") {
            continue;
        }
        let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
        if name.ends_with("00_test_list.txt") {
            list(root, rel.trim_end_matches("/00_test_list.txt"), out, webgl2);
        } else {
            out.push(rel);
        }
    }
}

/// El motor no tiene XHR sincrono, que la suite usa para leer sombreadores y textos pequenos:
/// solo en esta prueba, se precargan esos archivos y se atienden desde un mapa.
pub fn sync_xhr_shim(root: &Path) -> String {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
                continue;
            }
            let n = p.to_string_lossy().to_string();
            if [".vert", ".frag", ".vs", ".fs", ".glsl", ".txt"].iter().any(|x| n.ends_with(x))
                && !n.ends_with("00_test_list.txt")
                && let Ok(t) = std::fs::read_to_string(&p)
                && t.len() < 64 << 10
            {
                out.push((format!("/{}", p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/")), t));
            }
        }
    }
    thread_local! { static CACHE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
    CACHE.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| {
                let mut files = Vec::new();
                walk(root, root, &mut files);
                let mut js = String::from("(function(){ const F = {");
                for (k, v) in files {
                    js += &format!("{}:{},", json(&k), json(&v));
                }
                js += "}; const X = XMLHttpRequest; window.XMLHttpRequest = function(){ const x = new X(); let sync = null; const o = x.open;\n                   x.open = function(m, u, a){ if (a === false) { sync = new URL(u, location.href).pathname; return; } return o.apply(x, arguments); };\n                   const s = x.send; x.send = function(){ if (sync === null) return s.apply(x, arguments); const t = F[sync];\n                   Object.defineProperty(x, 'status', { value: t === undefined ? 404 : 200 }); Object.defineProperty(x, 'readyState', { value: 4 });\n                   Object.defineProperty(x, 'responseText', { value: t === undefined ? '' : t }); if (x.onreadystatechange) x.onreadystatechange(); };\n                   return x; }; })();";
                js
            })
            .clone()
    })
}

pub fn json(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o += "\\\"",
            '\\' => o += "\\\\",
            '\n' => o += "\\n",
            '\r' => o += "\\r",
            '<' => o += "\\u003c",
            c if (c as u32) < 0x20 => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// (superadas, fallidas, terminada, primeros fallos).
/// Ejecuta una carpeta de la suite con `run_file` (superadas, fallidas, terminada, motivo) y da
/// las cifras; con `suite_name`, tambien las lineas `SUITE` de `cargo x suites`.
pub fn suite(dir: &str, webgl2: bool, suite_name: Option<&str>, run_file: impl Fn(&Path, &str) -> (u32, u32, bool, String) + std::panic::RefUnwindSafe) {
    let Ok(root) = std::env::var("WEBGL_CTS_DIR") else { return };
    let root = PathBuf::from(root);
    let filter = std::env::var("WEBGL_CTS_FILTER").unwrap_or_default();
    let verbose = std::env::var("WEBGL_CTS_VERBOSE").is_ok();
    let mut files = Vec::new();
    list(&root, dir, &mut files, webgl2);
    files.retain(|f| f.contains(&filter));
    let mut by_dir: BTreeMap<String, (u32, u32, u32, u32, u32)> = BTreeMap::new();
    for f in &files {
        let r = std::panic::catch_unwind(|| run_file(&root, f));
        let (p, fl, done, why) = r.unwrap_or((0, 1, false, "panico".into()));
        let clean = done && fl == 0 && p > 0;
        if verbose || (!clean && std::env::var("WEBGL_CTS_FAILS").is_ok()) {
            eprintln!("{f}: {p} bien, {fl} mal{} {}", if done { "" } else { " (sin terminar)" }, why);
        }
        let key = f.split('/').take(2).collect::<Vec<_>>().join("/");
        let e = by_dir.entry(key).or_default();
        e.0 += p;
        e.1 += fl;
        e.2 += 1;
        e.3 += clean as u32;
        e.4 += done as u32;
    }
    let (mut p, mut fl, mut n, mut clean, mut done) = (0, 0, 0, 0, 0);
    for (d, (dp, df, dn, dc, dd)) in &by_dir {
        let t = dp + df;
        eprintln!(
            "{d:36} {dp:6}/{t:6} comprobaciones ({:5.1} %), archivos sin fallos {dc}/{dn}, terminados {dd}",
            if t > 0 { *dp as f64 * 100.0 / t as f64 } else { 0.0 }
        );
        p += dp;
        fl += df;
        n += dn;
        clean += dc;
        done += dd;
    }
    let t = p + fl;
    // Para `cargo x suites` (minimos en pruebas/minimos.txt). Con filtro las cifras no valen.
    if filter.is_empty()
        && let Some(name) = suite_name
    {
        println!("SUITE {name} comprobaciones {p}");
        println!("SUITE {name} archivos {clean}");
    }
    eprintln!(
        "TOTAL {p}/{t} comprobaciones ({:.1} %), archivos sin fallos {clean}/{n} ({:.1} %), terminados {done}",
        if t > 0 { p as f64 * 100.0 / t as f64 } else { 0.0 },
        clean as f64 * 100.0 / n.max(1) as f64
    );
}
