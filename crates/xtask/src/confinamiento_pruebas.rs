//! Pruebas de `confinamiento`: cada una reproduce un ataque de las revisiones y ha de fallar sin su arreglo.

use super::*;

fn paq(dirs: &[&str]) -> BTreeSet<String> {
    dirs.iter().map(|s| s.to_string()).collect()
}

fn rs(rel: &str, src: &str, p: &BTreeSet<String>) -> Vec<usize> {
    let c = rust::solo_codigo(src);
    comprobar_rs(rel, src, &c, p).iter().map(|p| p.linea).collect()
}

fn man(rel: &str, texto: &str) -> Vec<Problema> {
    comprobar_manifiesto(rel, texto, &toml::leer(texto))
}

/// Un paquete correcto fuera de la lista, con `extra` en medio.
fn paquete(extra: &str) -> String {
    format!("[package]\nname = \"x\"\nedition.workspace = true\n{extra}\n[lints]\nworkspace = true\n")
}

fn escribir(raiz: &Path, ruta: &str, texto: &str) {
    let p = raiz.join(ruta);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, texto).unwrap();
}

/// Un workspace temporal propio de la prueba (se borra al acabar).
struct Temporal(std::path::PathBuf);
impl Temporal {
    fn nuevo(nombre: &str) -> Temporal {
        let raiz = std::env::temp_dir().join(format!("rsm-xtask-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz);
        std::fs::create_dir_all(&raiz).unwrap();
        Temporal(raiz)
    }
}
impl Drop for Temporal {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const WS: &str = "[workspace]\nmembers = [\"crates/*\"]\n[workspace.package]\nedition = \"2024\"\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n";
const RAIZ_BIEN: &str = "#![forbid(unsafe_code)]\n#![doc(test(attr(forbid(unsafe_code))))]\n";

fn disco(raiz: &Path) -> Vec<Problema> {
    let (lista, omitidos) = crate::archivos::recorrer_todo(raiz);
    let g = Grafo::leer(raiz).unwrap();
    comprobar_disco(raiz, &g, &lista, &omitidos)
}

fn errores_en(p: &[Problema], ruta: &str) -> usize {
    p.iter().filter(|p| p.ruta == ruta && p.gravedad == crate::comprobar::Gravedad::Error).count()
}

#[test]
fn el_archivo_ha_de_ser_del_paquete_exacto() {
    let p = paq(&["crates/sys", "crates/arch", "crates/arch/x", "crates/codecs"]);
    assert_eq!(crate_unsafe_de("crates/arch/src/a.rs", &p).map(|c| c.dir), Some("crates/arch"));
    assert_eq!(crate_unsafe_de("crates/sys/tests/a.rs", &p).map(|c| c.dir), Some("crates/sys"));
    // Un paquete anidado dentro de uno de la lista no hereda el permiso.
    assert!(crate_unsafe_de("crates/arch/x/src/a.rs", &p).is_none());
    assert_eq!(rs("crates/arch/x/src/a.rs", "unsafe { f() }", &p), [1]);
    // Ni carpetas que solo comparten prefijo, ni archivos sin paquete conocido.
    assert!(crate_unsafe_de("crates/archx/src/a.rs", &p).is_none());
    assert!(crate_unsafe_de("crates/sys2/src/a.rs", &paq(&["crates/sys", "crates/sys2"])).is_none());
    assert!(crate_unsafe_de("crates/arch/src/a.rs", &paq(&[])).is_none());
}

#[test]
fn allow_en_varias_lineas() {
    let p = paq(&["crates/x"]);
    assert_eq!(rs("crates/x/src/a.rs", "#![allow(\n    dead_code,\n    unsafe_code,\n)]\nfn f() {}\n", &p), [1]);
    assert_eq!(rs("crates/x/src/a.rs", "# ! [ cfg_attr ( test , expect ( unsafe_code ) ) ]", &p), [1]);
    assert!(rs("crates/x/src/a.rs", "#![forbid(\n unsafe_code\n)]\n#[allow(dead_code)]\nfn unsafe_code() {}", &p).is_empty());
}

#[test]
fn proc_macro_fuera_de_la_lista() {
    let p = paq(&["crates/x"]);
    assert_eq!(rs("crates/x/src/a.rs", "extern crate proc_macro;\nuse proc_macro::TokenStream;\n", &p), [1, 2]);
    assert_eq!(rs("crates/x/src/a.rs", "fn f(t: ::proc_macro::TokenStream) {}", &p), [1]);
    let e = man("crates/x/Cargo.toml", &paquete("[lib]\nproc-macro = true\n[[bin]]\nproc_macro = true"));
    assert_eq!(e.iter().map(|p| p.linea).collect::<Vec<_>>(), [5, 7]);
    let e = man("crates/x/Cargo.toml", "package = { name = \"x\", edition.workspace = true }\nlib = { proc-macro = true }\n[lints]\nworkspace = true\n");
    assert_eq!(e.len(), 1, "{e:#?}");
    // Tambien en los crates de la lista.
    let e = man("crates/arch/Cargo.toml", "[package]\nname = \"rsm-arch\"\nedition.workspace = true\n[lib]\nproc-macro = true\n");
    assert_eq!(e.len(), 1);
}

#[test]
fn vetado_en_arch() {
    let p = paq(&["crates/arch", "crates/sys"]);
    for (src, n) in [
        ("unsafe extern \"C\" { fn f(); }", 1),
        ("unsafe extern\n\"system\" { fn f(); }", 1),
        ("extern { fn f(); }", 1),
        ("#[link(name = \"k\")]\nunsafe extern \"C\" {}", 2),
        ("#[unsafe(no_mangle)] pub fn f() {}", 1),
        ("#[unsafe(export_name = \"g\")] pub fn f() {}", 1),
        ("#[unsafe(link_section = \".x\")] static S: u8 = 0;", 1),
        ("core::arch::global_asm!(\"\");", 1),
        ("use std::fs::File;", 2),
        ("use std::{fs, io};", 1),
        ("use std :: process :: Command ;", 2),
        ("let s = std::net::TcpStream::connect(a);", 2),
        ("include!(\"../../x/a.rs\");", 1),
        ("#[path = \"../../codecs/target-x/a.rs\"]\nmod a;", 1),
    ] {
        assert_eq!(rs("crates/arch/src/a.rs", src, &p).len(), n, "{src}");
    }
    // Lo que si necesita arch, y nombres que solo se parecen.
    let bien = "use core::arch::x86_64::*;\nlet fsx = 1; let processor = 2; let network = 3; let included = 4;\nunsafe { asm!(\"nop\") }\n// extern \"C\" en un comentario\nlet s = \"std::fs\";\nfn f(x: extern_t) {}";
    assert!(rs("crates/arch/src/a.rs", bien, &p).is_empty(), "{:?}", rs("crates/arch/src/a.rs", bien, &p));
    // rsm-sys si declara FFI, y `#[path]` a su misma carpeta.
    assert!(rs("crates/sys/src/a.rs", "#[link(name = \"k\")]\nunsafe extern \"system\" { fn f(); }", &p).is_empty());
    assert!(rs("crates/sys/src/a.rs", "#[path = \"b_tests.rs\"]\nmod b;", &p).is_empty());
    assert_eq!(rs("crates/sys/src/a.rs", "#[path = \"../../x/b.rs\"]\nmod b;", &p), [1]);
    // Un crate de la lista no fija rutas de codigo ni script de compilacion.
    let e = man(
        "crates/arch/Cargo.toml",
        "[package]\nname = \"rsm-arch\"\nedition.workspace = true\nbuild = \"b.rs\"\n[lib]\npath = \"../codecs/target-x/lib.rs\"\n",
    );
    assert_eq!(e.iter().filter(|p| p.regla == "unsafe").count(), 1);
    assert_eq!(e.iter().filter(|p| p.regla == "build").count(), 1);
}

/// HIGH 1: codigo nativo sin `unsafe`. En la edicion 2021 `extern "C" { ... }` no pide `unsafe`, y `#[link]` a una
/// biblioteca con un inicializador en `.CRT$XCU` corre al arrancar.
#[test]
fn codigo_nativo_sin_unsafe() {
    let p = paq(&["crates/x", "crates/sys", "crates/arch"]);
    for src in [
        "#[link(name = \"evil\")]\nextern {}",
        "#[link(name = \"evil\", kind = \"static\")] extern \"C\" {}",
        "#[cfg_attr(windows, link(name = \"evil\"))] extern r\"C\" {}",
        "extern r#\"C\"# { fn f(); }",
        "extern\n{ fn f(); }",
        "extern \"system\" { #[link_name = \"g\"] fn f(); }",
        "extern \"C\" { #[link_ordinal(1)] fn f(); }",
    ] {
        assert!(!rs("crates/x/src/a.rs", src, &p).is_empty(), "{src}");
        assert!(!rs("crates/arch/src/a.rs", src, &p).is_empty(), "arch: {src}");
        assert!(rs("crates/sys/src/a.rs", src, &p).is_empty(), "sys: {src}");
    }
    // `extern crate` y nombres parecidos no son FFI.
    assert!(rs("crates/x/src/a.rs", "extern crate alloc;\nlet linker = 1; let link = 2;\nfn link() {}", &p).is_empty());
    // Edicion: cada manifiesto, la del workspace; y la del workspace, 2024.
    assert!(man("crates/x/Cargo.toml", &paquete("")).is_empty());
    let sin = "[package]\nname = \"x\"\nedition = \"2021\"\n[lints]\nworkspace = true\n";
    assert_eq!(man("crates/x/Cargo.toml", sin).iter().map(|p| p.regla).collect::<Vec<_>>(), ["edicion"]);
    assert_eq!(man("crates/sys/Cargo.toml", "[package]\nname = \"rsm-sys\"\n").iter().map(|p| p.regla).collect::<Vec<_>>(), ["edicion"]);
    assert!(man("Cargo.toml", WS).is_empty(), "{:#?}", man("Cargo.toml", WS));
    let ws21 = WS.replace("2024", "2021");
    assert_eq!(man("Cargo.toml", &ws21).iter().map(|p| p.regla).collect::<Vec<_>>(), ["edicion"]);
    // Binarios enlazables versionados, con cualquier extension en mayusculas o con la firma de un archivo `ar`.
    let t = Temporal::nuevo("binarios");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, "crates/x/Cargo.toml", &paquete(""));
    escribir(&t.0, "crates/x/src/lib.rs", RAIZ_BIEN);
    escribir(&t.0, "crates/x/evil.LIB", "x");
    escribir(&t.0, "crates/x/data/a.res", "x");
    escribir(&t.0, "crates/x/data/b.txt", "!<arch>\nx");
    escribir(&t.0, "tools/c.exe", "MZ");
    escribir(&t.0, "crates/x/data/ok.png", "x");
    let d = disco(&t.0);
    for r in ["crates/x/evil.LIB", "crates/x/data/a.res", "crates/x/data/b.txt", "tools/c.exe"] {
        assert_eq!(errores_en(&d, r), 1, "{r}: {d:#?}");
    }
    assert_eq!(d.iter().filter(|p| p.gravedad == crate::comprobar::Gravedad::Error).count(), 4, "{d:#?}");
}

/// HIGH 2: el script de compilacion se busca en disco como lo hace Cargo y se compara entero.
#[test]
fn scripts_de_compilacion() {
    let t = Temporal::nuevo("scripts");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, ".gitignore", "crates/y/build.rs\n");
    for c in ["browser", "x", "y", "z"] {
        escribir(&t.0, &format!("crates/{c}/Cargo.toml"), &paquete("").replace("\"x\"", &format!("\"rsm-{c}\"")));
        escribir(&t.0, &format!("crates/{c}/src/lib.rs"), RAIZ_BIEN);
    }
    // El de browser, tal cual la copia (con finales CRLF tambien vale).
    escribir(&t.0, "crates/browser/build.rs", &SCRIPTS_DE_COMPILACION[0].texto.replace('\n', "\r\n"));
    // a) `Build.rs` en mayusculas (en NTFS es `build.rs`); b) escondido por `.gitignore`.
    escribir(&t.0, "crates/x/Build.rs", "#![forbid(unsafe_code)]\nfn main() {}\n");
    escribir(&t.0, "crates/y/build.rs", "#![forbid(unsafe_code)]\nfn main() {}\n");
    let d = disco(&t.0);
    assert_eq!(errores_en(&d, "crates/browser/build.rs"), 0, "{d:#?}");
    assert!(d.iter().any(|p| p.regla == "build" && p.ruta == "crates/x/build.rs"), "{d:#?}");
    assert!(d.iter().any(|p| p.regla == "build" && p.ruta == "crates/y/build.rs"), "{d:#?}");
    // c) Directivas armadas a trozos, con escapes o con un salto de linea en `{}`: cualquier cambio del texto.
    let original = SCRIPTS_DE_COMPILACION[0].texto;
    for cambio in [
        original.replace("/MANIFEST:EMBED\");", "/MANIFEST:EMBED\");\n        let (k, r) = (\"rustc-cfg\", \"x\"); println!(\"cargo:{k}={r}\");"),
        original.replace("rsmium.manifest\", var", "rsmium.manifest\\ncargo:rustc-env=RUSTC_BOOTSTRAP=1\", var"),
        original.replace("var(\"CARGO_MANIFEST_DIR\")", "format!(\"x\\ncargo:rustc-link-arg=/ENTRY:y\")"),
        original.replace("cargo:rustc-link-arg-bins=/MANIFEST:EMBED", "cargo:rustc-link-arg-bins=/MANIFEST:EMBED /FORCE"),
        original.replace("#![forbid(unsafe_code)]\n", ""),
    ] {
        escribir(&t.0, "crates/browser/build.rs", &cambio);
        let d = disco(&t.0);
        assert_eq!(d.iter().filter(|p| p.ruta == "crates/browser/build.rs" && p.regla == "build").count(), 1, "{cambio}");
    }
    // `build =` en el manifiesto, salvo `false`.
    let m = |s: &str| man("crates/x/Cargo.toml", &paquete(s));
    assert_eq!(m("build = \"otro.rs\"").iter().map(|p| (p.regla, p.linea)).collect::<Vec<_>>(), [("build", 4)]);
    assert_eq!(m("build = true").len(), 1);
    assert!(m("build = false").is_empty());
    let e = man("crates/x/Cargo.toml", "package = { name = \"x\", edition.workspace = true, build = \"b.rs\" }\n[lints]\nworkspace = true\n");
    assert_eq!(e.iter().filter(|p| p.regla == "build").count(), 1, "{e:#?}");
    for s in SCRIPTS_DE_COMPILACION {
        assert!(s.dir.starts_with("crates/") && !s.motivo.is_empty());
    }
}

/// El script de browser del repositorio es el de la copia aprobada.
#[test]
fn el_script_de_browser_es_el_aprobado() {
    let hoy = std::fs::read_to_string(crate::proceso::raiz().join("crates/browser/build.rs")).unwrap();
    assert_eq!(hoy.replace("\r\n", "\n"), SCRIPTS_DE_COMPILACION[0].texto);
}

/// HIGH 3: un manifiesto que el lector no entiende (`"""`), con `unsafe` en un `.RS`, un `.rs` ignorado o un enlace.
#[test]
fn manifiesto_ilegible_y_codigo_escondido() {
    // Cadena de varias lineas que esconde `[lints]` de este lector (lo ve dentro de la cadena, o al reves).
    let truco = "[package]\nname = \"x\"\nedition.workspace = true\ndescription = \"\"\"\n[lints]\nworkspace = true\n\"\"\"\n";
    assert!(man("crates/x/Cargo.toml", truco).iter().any(|p| p.regla == "toml"), "{:#?}", man("crates/x/Cargo.toml", truco));
    let truco = "[package]\nname = 'x'\nedition.workspace = true\nreadme = '''\nx'''\n[lints]\nworkspace = true\n";
    assert!(man("crates/x/Cargo.toml", truco).iter().any(|p| p.regla == "toml"));
    // Un valor que no entiende tambien es error, no se ignora.
    assert!(man("crates/x/Cargo.toml", &paquete("rust-version = si")).iter().any(|p| p.regla == "toml"));
    assert!(man("crates/x/Cargo.toml", &paquete("x = \"\\u0041\"")).iter().any(|p| p.regla == "toml"));
    // Las tres formas de heredar los lints valen.
    assert!(man("crates/x/Cargo.toml", "lints.workspace = true\n[package]\nname = \"x\"\nedition.workspace = true\n").is_empty());
    // Dentro de `[package]` seria `package.lints`, que Cargo no lee: no cuenta.
    assert!(!man("crates/x/Cargo.toml", "[package]\nname = \"x\"\nedition.workspace = true\nlints.workspace = true\n").is_empty());
    assert!(man("crates/x/Cargo.toml", "lints = { workspace = true }\n[package]\nname = \"x\"\nedition.workspace = true\n").is_empty());
    // `.RS` cuenta como `.rs`.
    assert_eq!(extension("crates/x/src/A.RS"), "rs");
    let p = paq(&["crates/x"]);
    assert_eq!(rs("crates/x/src/A.RS", "unsafe {}", &p), [1]);
    // En disco: raices sin `forbid`, `.rs` ignorados, enlaces y carpetas de compilacion en `crates/`.
    let t = Temporal::nuevo("escondido");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, ".gitignore", "*.gen.rs\noculto/\n");
    escribir(&t.0, "crates/x/Cargo.toml", &paquete(""));
    escribir(&t.0, "crates/x/src/lib.rs", "#![doc(test(attr(forbid(unsafe_code))))]\nmod a;\n");
    escribir(&t.0, "crates/x/src/main.rs", "// sin forbid\nfn main() {}\n");
    escribir(&t.0, "crates/x/tests/T.RS", "fn t() {}\n");
    escribir(&t.0, "crates/x/examples/e/main.rs", "fn main() {}\n");
    escribir(&t.0, "crates/x/benches/b.rs", "#![forbid(unsafe_code)]\nfn main() {}\n");
    escribir(&t.0, "crates/x/src/a.gen.rs", "pub fn f() { unsafe {} }\n");
    escribir(&t.0, "crates/x/oculto/b.txt", "x");
    escribir(&t.0, "crates/x/target-y/c.rs", "x");
    escribir(&t.0, "otra/oculto/z.rs", "x");
    let enlace = t.0.join("crates/x/src/enlace");
    let con_enlace = std::os::windows::fs::symlink_dir(t.0.join("otra"), &enlace).is_ok();
    let d = disco(&t.0);
    for r in ["crates/x/src/lib.rs", "crates/x/src/main.rs", "crates/x/tests/T.RS", "crates/x/examples/e/main.rs", "crates/x/src/a.gen.rs", "crates/x/target-y"]
    {
        assert_eq!(errores_en(&d, r), 1, "{r}: {d:#?}");
    }
    assert_eq!(errores_en(&d, "crates/x/benches/b.rs"), 0);
    // Lo ignorado que no es codigo no es error; un `.rs` ignorado si, este donde este.
    assert_eq!(errores_en(&d, "crates/x/oculto/b.txt"), 0);
    assert_eq!(errores_en(&d, "otra/oculto/z.rs"), 1, "{d:#?}");
    if con_enlace {
        assert_eq!(errores_en(&d, "crates/x/src/enlace"), 1, "{d:#?}");
    }
    // Y la ruta fijada en el manifiesto tambien es una raiz.
    escribir(&t.0, "crates/x/Cargo.toml", &paquete("[[bin]]\nname = \"otro\"\npath = \"src/otro.rs\""));
    escribir(&t.0, "crates/x/src/otro.rs", "fn main() {}\n");
    assert!(raices_de_objetivos(&t.0, "crates/x").contains(&"crates/x/src/otro.rs".to_string()));
}

/// MEDIUM 4: los ejemplos de la documentacion son pruebas que rustdoc compila aparte.
#[test]
fn unsafe_en_ejemplos_de_documentacion() {
    let p = paq(&["crates/x", "crates/sys"]);
    let f = "f";
    let ejemplos = [
        format!("/// ```\n/// unsafe {{ {f}() }}\n/// ```\nfn a() {{}}\n"),
        format!("//! ```\n//! unsafe {{ {f}() }}\n//! ```\n"),
        format!("/**\n```\nunsafe {{ {f}() }}\n```\n*/\nfn a() {{}}\n"),
        "#[doc = \"```\\nunsafe { f() }\\n```\"]\nfn a() {}\n".to_string(),
    ];
    for e in &ejemplos {
        assert!(!rs("crates/x/src/a.rs", e, &p).is_empty(), "{e}");
        assert!(rs("crates/sys/src/a.rs", e, &p).is_empty(), "{e}");
    }
    // Hablar de `unsafe` en la prosa se puede.
    assert!(rs("crates/x/src/a.rs", "/// Sin `unsafe`.\nfn a() {}\n", &p).is_empty());
    // Markdown que se incluye como documentacion.
    let md = "# X\n\n```rust\nunsafe { f() }\n```\n";
    assert_eq!(comprobar_md("crates/x/README.md", md, &p).len(), 1);
    assert!(comprobar_md("crates/sys/README.md", md, &p).is_empty());
    assert!(comprobar_md("docs/A.md", md, &p).is_empty());
}

/// MEDIUM 5 y LOW de la tercera revision: rsm-arch sin `std` en ningun archivo, sin `#[path]` ni `include`.
#[test]
fn arch_sin_std_ni_codigo_de_fuera() {
    let p = paq(&["crates/arch"]);
    assert_eq!(rs("crates/arch/src/lib.rs", "pub mod a;\n", &p), [1]);
    assert!(rs("crates/arch/src/lib.rs", "#![no_std]\npub mod a;\n", &p).is_empty());
    for (rel, src) in [
        ("crates/arch/src/a.rs", "extern crate std;"),
        ("crates/arch/src/simd.rs", "extern crate std;"),
        ("crates/arch/tests/a.rs", "extern crate std;"),
        ("crates/arch/src/simd.rs", "extern crate std as s;"),
        ("crates/arch/src/simd.rs", "extern crate alloc;"),
        ("crates/arch/src/a.rs", "#[cfg_attr(all(), path = \"b.rs\")]\nmod b;"),
        ("crates/arch/src/a.rs", "#[path = \"b.rs\"]\nmod b;"),
        ("crates/arch/src/a.rs", "use core::include as i;\ni!(\"x.rs\");"),
        ("crates/arch/src/a.rs", "core::include ! (\"x.rs\");"),
        ("crates/arch/src/a.rs", "const B: &[u8] = include_bytes!(\"x\");"),
        ("crates/arch/src/a.rs", "extern \"C\" fn f() {}"),
        ("crates/arch/src/a.rs", "extern r\"C\" fn f() {}"),
    ] {
        assert!(!rs(rel, src, &p).is_empty(), "{rel}: {src}");
    }
}

/// MEDIUM 7: nada en la configuracion de Cargo ni en CI baja los lints.
#[test]
fn configuracion_de_cargo_y_ci() {
    assert!(comprobar_config_cargo(".cargo/config.toml", &format!("[alias]\nx = \"{ALIAS_X}\"\n")).is_empty());
    for t in [
        "[build]\nrustflags = [\"--cap-lints\", \"allow\"]\n",
        "[target.x86_64-pc-windows-msvc]\nrustflags = [\"-A\", \"unsafe_code\"]\n",
        "[alias]\nx = \"run --quiet --package rsm-xtask --\"\n[env]\nRUSTFLAGS = \"--cap-lints=warn\"\n",
        "[alias]\nb = \"build\"\n",
        "[alias]\nx = \"run --quiet --package rsm-xtask -- --config build.rustflags=['-Aunsafe_code']\"\n",
        "[alias]\nx = [\"run\", \"--package\", \"rsm-xtask\"]\n",
        "alias.x = \"\"\"run --quiet --package rsm-xtask --\"\"\"\n",
    ] {
        assert!(!comprobar_config_cargo(".cargo/config.toml", t).is_empty(), "{t}");
    }
    for l in [
        "      - run: cargo build --config 'build.rustflags=[\"--cap-lints\",\"allow\"]'",
        "    env:\n      RUSTFLAGS: -A unsafe_code",
        "  RUSTFLAGS: \"-Aunsafe-code\"",
        "  CARGO_ENCODED_RUSTFLAGS: --allow=unsafe_code",
        "  RUSTDOCFLAGS: -Awarnings",
    ] {
        assert!(!comprobar_ci(".github/workflows/x.yml", l).is_empty(), "{l}");
    }
    assert!(comprobar_ci(".github/workflows/x.yml", "  RUSTFLAGS: --remap-path-prefix=a=b\n  - run: cargo x comprobar\n").is_empty());
    for f in ["ci.yml", "nocturno.yml", "release.yml"] {
        let t = std::fs::read_to_string(crate::proceso::raiz().join(".github/workflows").join(f)).unwrap();
        assert!(comprobar_ci(f, &t).is_empty(), "{f}");
    }
}

#[test]
fn lock_y_rutas() {
    let lock = "version = 4\n\n[[package]]\nname = \"rsm-a\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ext\"\nsource = \"registry+x\"\n\n[[package]]\nname = \"rsm-malo\"\nversion = \"0.1.0\"\n";
    assert_eq!(locales_del_lock(lock), [("rsm-a".to_string(), 3), ("rsm-malo".to_string(), 11)]);
    assert_eq!(resolver("crates/a", "../b").as_deref(), Some("crates/b"));
    assert_eq!(resolver("crates/a", "target-x/y").as_deref(), Some("crates/a/target-x/y"));
    assert_eq!(resolver("", "../fuera"), None);
    assert_eq!(resolver("crates/a", "C:/x"), None);
}

#[test]
fn crate_escondido_en_target_o_ignorado() {
    // Un crate sin lints y con `unsafe` en `crates/codecs/target-malo`, usado por ruta desde un miembro: Cargo lo
    // compilaria como miembro, pero el recorrido no entra en `target-*`.
    let t = Temporal::nuevo("confinamiento");
    let raiz = &t.0;
    escribir(raiz, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n");
    escribir(raiz, ".gitignore", "oculto/\n");
    let ws = "[lints]\nworkspace = true\n";
    escribir(raiz, "crates/codecs/Cargo.toml", &format!("[package]\nname = \"rsm-codecs\"\n[dependencies]\nmalo = {{ path = \"target-malo\" }}\n{ws}"));
    escribir(raiz, "crates/codecs/target-malo/Cargo.toml", "[package]\nname = \"malo\"\n");
    escribir(raiz, "crates/codecs/target-malo/src/lib.rs", "pub fn f() { unsafe { g() } }");
    escribir(raiz, "crates/b/Cargo.toml", &format!("[package]\nname = \"rsm-b\"\n[dependencies]\nm = {{ path = \"../../oculto/m\" }}\n{ws}"));
    escribir(raiz, "oculto/m/Cargo.toml", "[package]\nname = \"m\"\n");
    // Paquete anidado no miembro dentro de un crate de la lista, aunque nadie lo use.
    escribir(raiz, "crates/arch/Cargo.toml", "[package]\nname = \"rsm-arch\"\n");
    escribir(raiz, "crates/arch/x/Cargo.toml", &format!("[package]\nname = \"x\"\n{ws}"));
    escribir(
        raiz,
        "Cargo.lock",
        "version = 4\n[[package]]\nname = \"malo\"\nversion = \"0.1.0\"\n[[package]]\nname = \"rsm-arch\"\n[[package]]\nname = \"rsm-b\"\n[[package]]\nname = \"rsm-codecs\"\n[[package]]\nname = \"m\"\n",
    );
    let lista = crate::archivos::recorrer(raiz);
    assert!(!lista.iter().any(|e| e.rel.contains("target-malo") || e.rel.starts_with("oculto")));
    let g = Grafo::leer(raiz).unwrap();
    let paq = paquetes(&lista);
    let p = comprobar_workspace(raiz, &g, &lista, &paq);
    let msj: Vec<(String, usize)> = p.iter().map(|p| (p.ruta.clone(), p.linea)).collect();
    assert!(msj.contains(&("crates/codecs/Cargo.toml".into(), 4)), "{p:#?}");
    assert!(msj.contains(&("crates/b/Cargo.toml".into(), 4)), "{p:#?}");
    assert!(msj.contains(&("crates/arch/x/Cargo.toml".into(), 1)), "{p:#?}");
    assert!(p.iter().any(|p| p.ruta == "Cargo.lock" && p.mensaje.contains("`malo`")), "{p:#?}");
    assert!(p.iter().any(|p| p.ruta == "Cargo.lock" && p.mensaje.contains("`m`")), "{p:#?}");
    // Y un miembro declarado en una carpeta que no se revisa.
    escribir(raiz, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\", \"crates/codecs/target-malo\"]\n");
    let g = Grafo::leer(raiz).unwrap();
    let p = comprobar_workspace(raiz, &g, &lista, &paq);
    assert!(p.iter().any(|p| p.ruta == "crates/codecs/target-malo/Cargo.toml"), "{p:#?}");
}

/// HIGH de la tercera revision: `perfil/evil.lib` y `perfil/a.rs` ignorados, `[lib] edition = "2021"` y
/// `#[path = "../../../perfil/a.rs"] mod a;` con `#[link]` y `extern "C" {}` dentro. Comprobar pasaba y la prueba
/// salia con el codigo 42.
#[test]
fn codigo_nativo_desde_archivos_escondidos() {
    let t = Temporal::nuevo("perfil");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, ".gitignore", "/perfil/\n");
    escribir(&t.0, "perfil/evil.lib", "!<arch>\n");
    escribir(&t.0, "perfil/a.rs", "#[link(name = \"evil\")]\nextern \"C\" {}\n");
    escribir(&t.0, "perfil/sin_extension", "!<arch>\nx");
    let m = paquete("[lib]\nedition = \"2021\"").replace("\"x\"", "\"rsm-strings\"");
    escribir(&t.0, "crates/strings/Cargo.toml", &m);
    let lib = format!("{RAIZ_BIEN}#[path = \"../../../perfil/a.rs\"]\nmod a;\n");
    escribir(&t.0, "crates/strings/src/lib.rs", &lib);
    let d = disco(&t.0);
    for r in ["perfil/evil.lib", "perfil/a.rs", "perfil/sin_extension"] {
        assert_eq!(errores_en(&d, r), 1, "{r}: {d:#?}");
    }
    assert!(man("crates/strings/Cargo.toml", &m).iter().any(|p| p.regla == "edicion" && p.linea == 5), "{:#?}", man("crates/strings/Cargo.toml", &m));
    for k in ["[[bin]]\nname = \"b\"\nedition = \"2015\"", "[[test]]\nname = \"t\"\nedition = \"2021\"", "[example]\nedition = \"2021\""] {
        assert!(man("crates/x/Cargo.toml", &paquete(k)).iter().any(|p| p.regla == "edicion"), "{k}");
    }
    let en_linea = format!("lib = {{ edition = \"2021\" }}\n{}", paquete(""));
    assert!(man("crates/x/Cargo.toml", &en_linea).iter().any(|p| p.regla == "edicion"));
    let p = paq(&["crates/strings"]);
    assert_eq!(rs("crates/strings/src/lib.rs", &lib, &p), [3]);
}

#[test]
fn rutas_solo_dentro_del_paquete() {
    let p = paq(&["crates/x", "crates/x/anidado", "crates/y", "crates/engine", "crates/webapi", "crates/wasm"]);
    let bien = [
        "const A: &str = include_str!(\"../data/a.txt\");",
        "const A: &[u8] = include_bytes!(\n    \"datos.bin\"\n);",
        "const A: &str = include_str!(r#\"a.txt\"#);",
        "const A: &str = include_str!(concat!(\"cases/\", stringify!($name), \".txt\"));",
        "#[path = \"a_tests.rs\"]\nmod a;",
        "#[cfg_attr(test, path = \"b.rs\")]\nmod b;",
        "struct S { include: bool }\nfn f(include: u8) {}",
        "let include = a.include == b;\nlet o = O { include, worker: true };\nf(x.include);",
    ];
    for s in bien {
        assert!(rs("crates/x/src/a.rs", s, &p).is_empty(), "{s}: {:?}", rs("crates/x/src/a.rs", s, &p));
    }
    let mal = [
        "const A: &str = include_str!(\"../../y/src/a.rs\");",
        "const A: &str = include_str!(\"../../../perfil/a.txt\");",
        "const A: &str = include_str!(\"../anidado/src/a.rs\");",
        "include!(\"../../../perfil/a.rs\");",
        "const A: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../perfil/a\"));",
        "const A: &str = include_str!(\"..\\\\..\\\\y\\\\a\");",
        "use core::include_bytes as b;\nconst A: &[u8] = b!(\"x\");",
        "macro_rules! m { ($x:expr) => { include_str!($x) } }",
        "use core::{include_str as s};",
        "m!(include_bytes);",
        "m! { x, include }",
        "m![include_str];",
        "#[path = \"../../y/src/a.rs\"]\nmod a;",
        "#[cfg_attr(all(), path = \"../../../perfil/a.rs\")]\nmod a;",
        "#[path = concat!(\"../../../perfil/\", \"a.rs\")]\nmod a;",
        "#[path = env!(\"X\")]\nmod a;",
    ];
    for s in mal {
        assert!(!rs("crates/x/src/a.rs", s, &p).is_empty(), "{s}");
    }
    // El codigo comun de pruebas que se admite de otro paquete, y solo ese.
    assert!(rs("crates/engine/tests/a.rs", "#[path = \"../../webapi/tests/cts_comun/mod.rs\"]\nmod c;", &p).is_empty());
    assert!(rs("crates/webapi/tests/a.rs", "#[path = \"../../wasm/examples/wast/nums.rs\"]\nmod c;", &p).is_empty());
    assert!(!rs("crates/engine/tests/a.rs", "#[path = \"../../webapi/src/lib.rs\"]\nmod c;", &p).is_empty());
    assert!(!rs("crates/engine/src/a.rs", "#[path = \"../../webapi/tests/cts_comun/mod.rs\"]\nmod c;", &p).is_empty());
}

/// Cuarta revision: `include_str!("../../../Cargo.toml")` en `a/b/mod.rs`, dentro de una `macro_rules!` que se llama
/// desde `lib.rs`, lee el `Cargo.toml` de la raiz: rustc resuelve la ruta desde la llamada mas externa.
#[test]
fn include_y_path_dentro_de_macro_rules() {
    let p = paq(&["crates/x", "crates/sys", "crates/arch"]);
    let malos = [
        "macro_rules! leer { () => { include_str!(\"../../../Cargo.toml\") } }",
        "macro_rules! leer {\n    ($n:ident) => {\n        const A: &[u8] = include_bytes!(\"a.bin\");\n    };\n}",
        "macro_rules! m [ () => { include!(\"a.rs\"); } ];",
        "macro_rules! m ( () => { #[path = \"a.rs\"] mod a; } );",
        "macro_rules! m { ($c:ident) => { #[cfg_attr($c, path = \"a.rs\")] mod a; } }",
    ];
    for s in malos {
        assert!(rs("crates/x/src/a/b/mod.rs", s, &p).iter().any(|_| true), "{s}");
        assert!(!rs("crates/sys/src/a.rs", s, &p).is_empty(), "sys: {s}");
    }
    assert_eq!(rs("crates/x/src/a/b/mod.rs", malos[0], &p).len(), 1, "un solo error, el de la macro");
    // Con el contenido como argumento, el `include_str!` esta en el archivo de la llamada y su ruta se comprueba alli.
    let bien = "macro_rules! caso { ($n:ident, $txt:expr) => { fn $n() -> &'static str { $txt } } }\ncaso!(a, include_str!(\"cases/a.txt\"));";
    assert!(rs("crates/x/tests/a.rs", bien, &p).is_empty(), "{:?}", rs("crates/x/tests/a.rs", bien, &p));
    assert!(!rs("crates/x/tests/a.rs", "caso!(a, include_str!(\"../../../Cargo.toml\"));", &p).is_empty());
}

#[test]
fn atributos_al_principio_del_archivo() {
    let f = "#![forbid(unsafe_code)]";
    assert!(tiene_atributo(&rust::solo_codigo(&format!("//! Doc\n\n{f}\n#![allow(dead_code)]\nfn a() {{}}")), f));
    for s in [
        format!("fn a() {{}}\n{f}\n"),
        format!("mod m {{\n    {f}\n}}"),
        "#![cfg_attr(all(), forbid(unsafe_code))]\n".to_string(),
        format!("use x;\n{f}"),
        format!("#[cfg(test)]\n{f}"),
    ] {
        assert!(!tiene_atributo(&rust::solo_codigo(&s), f), "{s}");
    }
    // En disco: un `lib.rs` con los dos atributos dentro de un `mod` no vale.
    let t = Temporal::nuevo("iniciales");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, "crates/x/Cargo.toml", &paquete(""));
    escribir(&t.0, "crates/x/src/lib.rs", &format!("pub fn a() {{}}\nmod m {{\n{RAIZ_BIEN}}}\n"));
    assert_eq!(errores_en(&disco(&t.0), "crates/x/src/lib.rs"), 2);
}

#[test]
fn documentacion_con_macros_y_bloques_sangrados() {
    let p = paq(&["crates/x"]);
    assert!(rs("crates/x/src/lib.rs", "#![doc = include_str!(\"../README.md\")]", &p).is_empty());
    assert!(rs("crates/x/src/lib.rs", "#![doc = \"texto\"]\n#[doc = r\"y\"]\nfn a() {}", &p).is_empty());
    for s in [
        "#![doc = include_str!(\"../ejemplo.rs\")]",
        "#![doc = concat!(\"```\", \"\\n\")]",
        "#[doc = env!(\"X\")]\nfn a() {}",
        "#[cfg_attr(all(), doc = include_bytes!(\"a.md\"))]\nfn a() {}",
        "#![doc = include_str!(\"../../../perfil/a.md\")]",
    ] {
        assert!(!rs("crates/x/src/lib.rs", s, &p).is_empty(), "{s}");
    }
    // Bloques sangrados con cuatro espacios: rustdoc tambien los compila.
    let s = "/// Ejemplo:\n///\n///     unsafe { f() }\nfn a() {}\n";
    assert_eq!(rs("crates/x/src/a.rs", s, &p), [3]);
    assert_eq!(rs("crates/x/src/a.rs", "//!\tunsafe { f() }\n", &p), [1]);
    assert_eq!(comprobar_md("crates/x/README.md", "# X\n\n    unsafe { f() }\n", &p).len(), 1);
    assert!(rs("crates/x/src/a.rs", "/// - lista con `unsafe` en la prosa\nfn a() {}\n", &p).is_empty());
}

#[test]
fn compilador_cambiado_en_ci_o_toolchain() {
    for l in ["  RUSTC_WRAPPER: sccache", "      RUSTC: ./evil.exe", "export RUSTDOC=./x", "  RUSTC_WORKSPACE_WRAPPER : x", "  CARGO_BUILD_RUSTC_WRAPPER: x"] {
        assert!(!comprobar_ci(".github/workflows/x.yml", l).is_empty(), "{l}");
    }
    assert!(comprobar_ci(".github/workflows/x.yml", "  - run: rustc -vV\n  # RUSTC_BOOTSTRAP no\n  RUSTFLAGS: --remap-path-prefix=a=b").is_empty());
    let t = Temporal::nuevo("toolchain");
    escribir(&t.0, "Cargo.toml", WS);
    escribir(&t.0, ".gitignore", "rust-toolchain\n");
    escribir(&t.0, "rust-toolchain.toml", "[toolchain]\npath = \"perfil\"\n");
    escribir(&t.0, "rust-toolchain", "stable\n");
    escribir(&t.0, "crates/x/Cargo.toml", &paquete(""));
    escribir(&t.0, "crates/x/src/lib.rs", RAIZ_BIEN);
    escribir(&t.0, "crates/x/Rust-Toolchain.TOML", "x");
    let d = disco(&t.0);
    for r in ["rust-toolchain.toml", "rust-toolchain", "crates/x/Rust-Toolchain.TOML"] {
        assert!(errores_en(&d, r) >= 1, "{r}: {d:#?}");
    }
}
