//! Presupuestos de binario y de RAM (`pruebas/presupuestos.txt`): maximos que no se pueden pasar.
//!
//! - `binario rsmium.exe <bytes>`: tamano del ejecutable de release.
//! - `binario-crate <crate> <bytes>`: lo que aporta cada crate, segun el mapa del enlazador (`/MAP` de
//!   link.exe). Es aproximado: lo que LTO integra en otro crate cuenta para ese otro.
//! - `ram navegador-<pagina> <KiB>` y `ram renderers-<pagina> <KiB>`: memoria privada medida con el modo
//!   de prueba del navegador (`memoria`) en paginas de `pruebas/paginas/`, servidas en 127.0.0.1.
//!
//! Mismo formato que los minimos (`grupo clave valor`). Falla si algo se pasa; si baja mucho, sugiere
//! bajar el presupuesto (sin hacerlo solo).

use crate::minimos::{self, Tabla};
use crate::proceso;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const ARCHIVO: &str = "pruebas/presupuestos.txt";
pub const PAGINAS: &str = "pruebas/paginas";
/// Por debajo de esta fraccion del presupuesto se sugiere bajarlo.
const HOLGURA: f64 = 0.85;

/// Bytes por crate segun un mapa de link.exe. Con LTO todo acaba en objetos del ejecutable, asi que el
/// crate sale del nombre del simbolo (mangling v0 de Rust: el crate que instancia un generico va al final,
/// si no el que lo define) entre los `conocidos` (con `_`); si no, del objeto.
pub fn leer_mapa(texto: &str, conocidos: &[String]) -> BTreeMap<String, u64> {
    // (seccion, rva, crate)
    let mut simbolos: Vec<(u32, u64, String)> = Vec::new();
    let mut dentro = false;
    for l in texto.lines() {
        if l.contains("Publics by Value") || l.contains("Static symbols") {
            dentro = true;
            continue;
        }
        if !dentro {
            continue;
        }
        let p: Vec<&str> = l.split_whitespace().collect();
        if p.len() < 4 {
            continue;
        }
        let Some((sec, _)) = p[0].split_once(':') else { continue };
        let Ok(sec) = u32::from_str_radix(sec, 16) else { continue };
        if sec == 0 {
            continue;
        }
        let Ok(rva) = u64::from_str_radix(p[2], 16) else { continue };
        let objeto = p[p.len() - 1];
        let c = crate_de_simbolo(p[1], conocidos).unwrap_or_else(|| crate_de_objeto(objeto));
        simbolos.push((sec, rva, c));
    }
    simbolos.sort();
    let mut out: BTreeMap<String, u64> = BTreeMap::new();
    for w in simbolos.windows(2) {
        if w[0].0 == w[1].0 && w[1].1 > w[0].1 {
            *out.entry(w[0].2.clone()).or_insert(0) += w[1].1 - w[0].1;
        }
    }
    out
}

/// Crate de un simbolo de Rust (`_R...`): el que instancia si el simbolo acaba en el, si no el primero que aparece.
pub fn crate_de_simbolo(s: &str, conocidos: &[String]) -> Option<String> {
    if !s.starts_with("_R") {
        return None;
    }
    let mut primero: Option<(usize, &String)> = None;
    for c in conocidos {
        let marca = format!("{}{c}", c.len());
        for (i, _) in s.match_indices(&marca) {
            // Delante de la longitud va `_` (tras el hash `Cs.._`) o `C`.
            let antes = s[..i].chars().last();
            if !matches!(antes, Some('_') | Some('C')) {
                continue;
            }
            if i + marca.len() == s.len() {
                return Some(c.replace('_', "-"));
            }
            if primero.is_none_or(|(p, _)| i < p) {
                primero = Some((i, c));
            }
        }
    }
    primero.map(|(_, c)| c.replace('_', "-"))
}

/// `rsm_js-1a2b.rsm_js.3c4d-cgu.0.rcgu.o` o `librsm_js-1a2b.rlib:...` -> `rsm-js`.
pub fn crate_de_objeto(o: &str) -> String {
    let o = o.split(':').next().unwrap_or(o);
    let o = o.strip_prefix("lib").filter(|_| o.contains(".rlib")).unwrap_or(o);
    let n: String = o.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if n.is_empty() { "otros".into() } else { n.replace('_', "-") }
}

/// Lineas `[x] ... navegador: privada=12.3 MB` y `renderer ...: privada=4.5 MB` -> KiB (navegador, renderers).
pub fn leer_memoria(informe: &str) -> Option<(u64, u64)> {
    let mb = |l: &str| -> Option<f64> { l.split("privada=").nth(1)?.split_whitespace().next()?.trim_end_matches(',').parse().ok() };
    let mut nav = None;
    let mut rend = 0.0;
    for l in informe.lines() {
        if l.contains("navegador:") {
            nav = mb(l);
            rend = 0.0;
        } else if l.trim_start().starts_with("renderer ") {
            rend += mb(l).unwrap_or(0.0);
        }
    }
    Some(((nav? * 1024.0) as u64, (rend * 1024.0) as u64))
}

#[derive(Debug, Default)]
pub struct Comparacion {
    pub pasan: Vec<(String, String, u64, u64)>,
    pub sobran: Vec<(String, String, u64, u64)>,
    pub sin_presupuesto: Vec<(String, String, u64)>,
}

pub fn comparar(maximos: &Tabla, medidas: &Tabla) -> Comparacion {
    let mut c = Comparacion::default();
    for ((g, k), &v) in medidas {
        match maximos.get(&(g.clone(), k.clone())) {
            None => c.sin_presupuesto.push((g.clone(), k.clone(), v)),
            Some(&m) if v > m => c.pasan.push((g.clone(), k.clone(), m, v)),
            Some(&m) if (v as f64) < m as f64 * HOLGURA => c.sobran.push((g.clone(), k.clone(), m, v)),
            Some(_) => {}
        }
    }
    c
}

impl Comparacion {
    pub fn informe(&self) -> String {
        let mut s = String::new();
        for (g, k, m, v) in &self.pasan {
            s.push_str(&format!("SE PASA   {g} {k}: {v} > presupuesto {m}\n"));
        }
        for (g, k, m, v) in &self.sobran {
            s.push_str(&format!(
                "HOLGADO   {g} {k}: {v}, menos del {:.0} % de {m}; conviene bajar el presupuesto: `{g} {k} {}`\n",
                HOLGURA * 100.0,
                v + v / 10
            ));
        }
        for (g, k, v) in &self.sin_presupuesto {
            s.push_str(&format!("NUEVO     {g} {k}: {v} sin presupuesto; se puede anadir `{g} {k} {}`\n", v + v / 10));
        }
        s
    }
}

/// Servidor HTTP minimo en 127.0.0.1 para las paginas de referencia. Devuelve el puerto.
pub fn servir(carpeta: PathBuf) -> Option<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    let puerto = l.local_addr().ok()?.port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let carpeta = carpeta.clone();
            std::thread::spawn(move || atender(s, &carpeta));
        }
    });
    Some(puerto)
}

fn atender(mut s: std::net::TcpStream, carpeta: &Path) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    // La peticion puede llegar en varios trozos (con el equipo cargado, `write!` del cliente sale
    // en varias escrituras): se lee hasta el final de las cabeceras, con tope de 8 KiB.
    let mut buf = vec![0u8; 8192];
    let mut n = 0;
    while n < buf.len() && !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    let pet = String::from_utf8_lossy(&buf[..n]);
    let ruta = pet.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").trim_start_matches('/');
    // Solo nombres simples de la carpeta: nada de `..` ni subcarpetas.
    let valido = !ruta.is_empty() && ruta.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && !ruta.contains("..");
    let (estado, tipo, cuerpo) = match valido.then(|| std::fs::read(carpeta.join(ruta)).ok()).flatten() {
        Some(b) => {
            let tipo = match ruta.rsplit('.').next() {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css",
                Some("js") => "text/javascript",
                Some("png") => "image/png",
                _ => "application/octet-stream",
            };
            ("200 OK", tipo, b)
        }
        None => ("404 Not Found", "text/plain", b"no existe".to_vec()),
    };
    let _ = write!(s, "HTTP/1.1 {estado}\r\nContent-Type: {tipo}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", cuerpo.len());
    let _ = s.write_all(&cuerpo);
}

fn dir_release(raiz: &Path) -> PathBuf {
    let t = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| raiz.join("target"));
    let t = if t.is_absolute() { t } else { raiz.join(t) };
    t.join("release")
}

/// Compila el ejecutable de release con mapa del enlazador y mide tamanos.
pub fn medir_binario(raiz: &Path, medidas: &mut Tabla) -> Result<(), String> {
    let datos = proceso::datos_locales(raiz);
    let _ = std::fs::create_dir_all(&datos);
    let mapa = datos.join("rsmium.map");
    let mut c = proceso::cargo(raiz);
    // Solo el ejecutable final recibe la opcion: las dependencias no se recompilan.
    c.args(["rustc", "--release", "--locked", "-p", "rsmium", "--bin", "rsmium", "--"]).arg(format!("-Clink-arg=/MAP:{}", mapa.display()));
    if !proceso::ejecutar("compilar rsmium en release con mapa", &mut c).0 {
        return Err("no compila en release".into());
    }
    let exe = dir_release(raiz).join("rsmium.exe");
    let tam = std::fs::metadata(&exe).map_err(|e| format!("{}: {e}", exe.display()))?.len();
    medidas.insert(("binario".into(), "rsmium.exe".into()), tam);
    let texto = std::fs::read(&mapa).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| format!("mapa: {e}"))?;
    let g = crate::grafo::Grafo::leer(raiz)?;
    let mut conocidos: Vec<String> = g.crates.keys().map(|c| c.replace('-', "_")).collect();
    conocidos.extend(["core", "alloc", "std", "compiler_builtins"].map(String::from));
    for (k, v) in leer_mapa(&texto, &conocidos) {
        if g.crates.contains_key(&k) {
            medidas.insert(("binario-crate".into(), k), v);
        }
    }
    Ok(())
}

/// Abre el navegador de release en cada pagina de referencia y lee su memoria.
pub fn medir_ram(raiz: &Path, medidas: &mut Tabla) -> Result<(), String> {
    let exe = dir_release(raiz).join("rsmium.exe");
    if !exe.is_file() {
        return Err("falta el ejecutable de release (se compila en la medida del binario)".into());
    }
    let carpeta = raiz.join(PAGINAS);
    let mut paginas: Vec<String> = std::fs::read_dir(&carpeta)
        .map_err(|e| format!("{PAGINAS}: {e}"))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".html"))
        .collect();
    paginas.sort();
    let puerto = servir(carpeta).ok_or("no se pudo abrir el servidor local")?;
    let datos = proceso::datos_locales(raiz).join("ram");
    for p in paginas {
        let nombre = p.trim_end_matches(".html").to_string();
        let dir = datos.join(&nombre);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("perfil")).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("guion.txt"), "esperar_carga\nesperar 3000\nmemoria memoria.txt\nsalir\n").map_err(|e| e.to_string())?;
        let mut c = proceso::programa(&exe.to_string_lossy());
        c.arg(format!("--perfil={}", dir.join("perfil").display()))
            .arg(format!("--prueba={}", dir.join("guion.txt").display()))
            .arg("--tamano=1024x768")
            // Sin esto se medirian los pixeles de la pantalla del equipo: al 200 %, cuatro veces mas bufer.
            .arg("--escala=1")
            .arg(format!("http://127.0.0.1:{puerto}/{p}"));
        let mut hijo = c.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
        let inicio = Instant::now();
        loop {
            if hijo.try_wait().ok().flatten().is_some() {
                break;
            }
            if inicio.elapsed() > Duration::from_secs(120) {
                let _ = hijo.kill();
                return Err(format!("{p}: el navegador no termino el guion en 120 s"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let informe = std::fs::read_to_string(dir.join("memoria.txt")).map_err(|e| format!("{p}: sin informe de memoria ({e})"))?;
        let (nav, rend) = leer_memoria(&informe).ok_or(format!("{p}: informe de memoria ilegible"))?;
        eprintln!("  {nombre}: navegador {:.1} MB, renderers {:.1} MB", nav as f64 / 1024.0, rend as f64 / 1024.0);
        medidas.insert(("ram".into(), format!("navegador-{nombre}")), nav);
        medidas.insert(("ram".into(), format!("renderers-{nombre}")), rend);
    }
    Ok(())
}

/// `cargo x presupuestos [--solo binario|ram] [--salida f]`.
pub fn ejecutar(raiz: &Path, solo: Option<&str>, salida: Option<&str>) -> bool {
    let maximos = match std::fs::read_to_string(raiz.join(ARCHIVO)).map_err(|e| e.to_string()).and_then(|t| minimos::leer(&t)) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{ARCHIVO}: {e}");
            return false;
        }
    };
    let mut medidas = Tabla::new();
    let mut ok = true;
    let falta_exe = !dir_release(raiz).join("rsmium.exe").is_file();
    if (solo.is_none_or(|s| s == "binario") || (solo == Some("ram") && falta_exe))
        && let Err(e) = medir_binario(raiz, &mut medidas)
    {
        eprintln!("binario: {e}");
        ok = false;
    }
    if solo.is_none_or(|s| s == "ram")
        && let Err(e) = medir_ram(raiz, &mut medidas)
    {
        eprintln!("ram: {e}");
        ok = false;
    }
    if let Some(p) = salida {
        let _ = std::fs::write(p, minimos::escribir(&medidas));
    }
    print!("{}", minimos::escribir(&medidas));
    let c = comparar(&maximos, &medidas);
    eprint!("{}", c.informe());
    let ok = ok && c.pasan.is_empty();
    eprintln!("presupuestos: {}", if ok { "nada se pasa" } else { "FALLO" });
    ok
}

#[cfg(test)]
mod pruebas {
    use super::*;

    const MAPA: &str = " rsmium

 Timestamp is 00000000

 Preferred load address is 0000000140000000

 Start         Length     Name                   Class
 0001:00000000 00100000H .text$mn                CODE

  Address         Publics by Value              Rva+Base               Lib:Object

 0000:00000000       ___safe_se_handler_table   0000000000000000     <absolute>
 0001:00000000       _ZN6rsm_js3run              0000000140001000 f   rsm_js-1a2b.rsm_js.3c4d-cgu.0.rcgu.o
 0001:00000100       _ZN6rsm_js4otra             0000000140001100 f   rsm_js-1a2b.rsm_js.3c4d-cgu.1.rcgu.o
 0001:00000300       _ZN3std2io                  0000000140001300 f   std-9f.std.aa-cgu.0.rcgu.o
 0001:00000400       memcpy                      0000000140001400 f   LIBVCRUNTIME:memcpy.obj
 0002:00000000       _ZN7rsm_css5DATOS           0000000140101000     librsm_css-77.rlib:rsm_css-77.rsm_css.x-cgu.0.rcgu.o
 0002:00000040       fin                         0000000140101040     rsmium-1.rsmium.y-cgu.0.rcgu.o
";

    #[test]
    fn mapa_del_enlazador() {
        let m = leer_mapa(MAPA, &[]);
        assert_eq!(m.get("rsm-js"), Some(&0x300));
        assert_eq!(m.get("std"), Some(&0x100));
        assert_eq!(m.get("rsm-css"), Some(&0x40));
        assert!(!m.contains_key("rsmium"), "el ultimo de cada seccion no tiene tamano conocido");
        assert_eq!(crate_de_objeto("LIBVCRUNTIME:memcpy.obj"), "LIBVCRUNTIME");
        assert_eq!(crate_de_objeto("<absolute>"), "otros");
    }

    #[test]
    fn crate_por_simbolo() {
        let k: Vec<String> = ["rsm_engine", "rsm_webapi", "core", "alloc", "rsmium"].map(String::from).to_vec();
        let s1 = "_RINvMsk_NtCsgnJKlIo1UCU_5alloc2rcINtB6_2RcSfE19allocate_for_layoutECs6Q2jeMFCLHv_10rsm_engine";
        assert_eq!(crate_de_simbolo(s1, &k).as_deref(), Some("rsm-engine"));
        let s2 = "_RNvXs6_NtNtCs5tl1yFn7Ubu_4core3net7ip_addrNtB5_8Ipv4AddrNtNtB9_3fmt7Display3fmt";
        assert_eq!(crate_de_simbolo(s2, &k).as_deref(), Some("core"));
        assert_eq!(crate_de_simbolo("anon.781ef.771", &k), None);
        assert_eq!(crate_de_simbolo("_ZN6rsm_js3run", &k), None);
    }

    #[test]
    fn informe_de_memoria() {
        let s = "[memoria.txt] pestanas=1 navegador: privada=20.5 MB, conjunto de trabajo=40.0 MB\n  renderer pid=1 sitio=x paginas=1: privada=30.0 MB, conjunto de trabajo=50.0 MB\n  renderer pid=2 sitio=y paginas=1: privada=10.0 MB, conjunto de trabajo=50.0 MB\n  indexeddb cargado=0.0 MB\n  total privada=60.5 MB\n";
        assert_eq!(leer_memoria(s), Some((20992, 40960)));
        assert_eq!(leer_memoria("nada"), None);
    }

    #[test]
    fn maximos() {
        let m = minimos::leer("binario rsmium.exe 1000\nram navegador-texto 100\nram renderers-texto 100\n").unwrap();
        let v = minimos::leer("binario rsmium.exe 1001\nram navegador-texto 50\nram renderers-texto 95\nbinario-crate rsm-js 10\n").unwrap();
        let c = comparar(&m, &v);
        assert_eq!(c.pasan.len(), 1);
        assert_eq!(c.sobran.len(), 1);
        assert_eq!(c.sin_presupuesto.len(), 1);
        let s = c.informe();
        assert!(s.contains("SE PASA   binario rsmium.exe: 1001 > presupuesto 1000"), "{s}");
        assert!(s.contains("conviene bajar el presupuesto: `ram navegador-texto 55`"), "{s}");
    }

    #[test]
    fn servidor_local_solo_sirve_su_carpeta() {
        let d = std::env::temp_dir().join(format!("rsm-paginas-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.html"), "<p>hola</p>").unwrap();
        let puerto = servir(d.clone()).unwrap();
        let pedir = |ruta: &str| -> String {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", puerto)).unwrap();
            write!(s, "GET {ruta} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut r = String::new();
            let _ = s.read_to_string(&mut r);
            r
        };
        let r = pedir("/a.html");
        assert!(r.starts_with("HTTP/1.1 200 OK") && r.contains("text/html") && r.ends_with("<p>hola</p>"), "{r}");
        assert!(pedir("/../Cargo.toml").starts_with("HTTP/1.1 404"));
        assert!(pedir("/sub/a.html").starts_with("HTTP/1.1 404"));
        // Una peticion que llega a trozos tambien se entiende (antes se leia solo el primero, y en
        // `probar completo`, con la maquina cargada, salia 404 a veces).
        let mut s = std::net::TcpStream::connect(("127.0.0.1", puerto)).unwrap();
        s.write_all(b"GET /a.h").unwrap();
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        s.write_all(b"tml HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut r = String::new();
        let _ = s.read_to_string(&mut r);
        assert!(r.starts_with("HTTP/1.1 200 OK") && r.ends_with("<p>hola</p>"), "{r}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
