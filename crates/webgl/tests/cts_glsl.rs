//! Casos de sombreadores de la suite de conformidad de Khronos (WebGL 1). Los casos no estan en
//! el repositorio: se extraen de la suite a un archivo de texto y se indica su ruta en
//! `WEBGL_CTS_GLSL`. Sin la variable, la prueba no hace nada.
//!
//! Formato: `=== archivo|vs|fs|enlace` (1 exito, 0 fallo, x sin comprobar), `--- vs`, fuente,
//! `--- fs`, fuente.
#![forbid(unsafe_code)]

use rsm_sys::gpu::gl::{Stage as DStage, compile as d3d_compile};
use rsm_webgl::glsl::{Options, Stage, compile, hlsl, link};
use std::rc::Rc;

struct Case {
    name: String,
    vs: String,
    fs: String,
    vs_ok: Option<bool>,
    fs_ok: Option<bool>,
    link_ok: bool,
}

fn parse(text: &str) -> Vec<Case> {
    let mut out = Vec::new();
    for block in text.split("=== ").skip(1) {
        let (head, rest) = block.split_once('\n').unwrap_or((block, ""));
        let f: Vec<&str> = head.split('|').collect();
        let b = |s: &str| match s {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        };
        let rest = rest.strip_prefix("--- vs\n").unwrap_or(rest);
        let (vs, fs) = rest.split_once("\n--- fs\n").unwrap_or((rest, ""));
        out.push(Case {
            name: f[0].to_string(),
            vs: vs.to_string(),
            fs: fs.trim_end_matches('\n').to_string(),
            vs_ok: b(f[1]),
            fs_ok: b(f[2]),
            link_ok: f[3] == "1",
        });
    }
    out
}

#[test]
fn khronos_glsl_cases() {
    let Ok(path) = std::env::var("WEBGL_CTS_GLSL") else { return };
    let text = std::fs::read_to_string(path).expect("casos");
    let cases = parse(&text);
    let webgl2 = std::env::var("WEBGL_CTS_WEBGL2").is_ok();
    let opts = Options { max_draw_buffers: if webgl2 { 8 } else { 1 }, webgl2, ..Options::default() };
    let (mut pass, mut d3d_fail) = (0, 0);
    let mut failures = Vec::new();
    for c in &cases {
        let v = compile(&c.vs, Stage::Vertex, &opts);
        let f = compile(&c.fs, Stage::Fragment, &opts);
        let mut why = None;
        if c.vs_ok == Some(true)
            && let Err(e) = &v
        {
            why = Some(format!("vs deberia compilar: {e}"));
        }
        if c.fs_ok == Some(true)
            && why.is_none()
            && let Err(e) = &f
        {
            why = Some(format!("fs deberia compilar: {e}"));
        }
        if why.is_none() {
            match (v, f) {
                (Ok(v), Ok(f)) => {
                    let binds = vec![("vPosition".to_string(), 0), ("texCoord0".to_string(), 1)];
                    match link::link(Rc::new(v), Rc::new(f), &binds) {
                        Ok(p) => {
                            if !c.link_ok {
                                why = Some("deberia fallar (enlazo)".into());
                            } else {
                                match hlsl::emit(&p) {
                                    Ok(out) => {
                                        let a = d3d_compile(&out.vs, hlsl::VS_ENTRY, DStage::Vertex);
                                        let b = d3d_compile(&out.ps, hlsl::PS_ENTRY, DStage::Pixel);
                                        if let Err(e) = a.and(b) {
                                            d3d_fail += 1;
                                            why = Some(format!("HLSL no compila: {}", e.lines().take(3).collect::<Vec<_>>().join(" / ")));
                                        }
                                    }
                                    Err(e) => {
                                        d3d_fail += 1;
                                        why = Some(format!("traduccion: {e}"));
                                    }
                                }
                            }
                        }
                        Err(e) if c.link_ok => why = Some(format!("deberia enlazar: {e}")),
                        Err(_) => {}
                    }
                }
                _ if c.link_ok => why = Some("deberia compilar (enlace esperado)".into()),
                _ => {}
            }
        }
        match why {
            None => pass += 1,
            Some(w) => failures.push(format!("{}: {w}", c.name)),
        }
    }
    for f in &failures {
        println!("FALLO {f}");
    }
    println!("CTS GLSL: {pass}/{} ({:.1} %), HLSL que no compila: {d3d_fail}", cases.len(), 100.0 * pass as f64 / cases.len().max(1) as f64);
}
