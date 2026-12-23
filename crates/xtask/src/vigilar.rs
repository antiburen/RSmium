//! `cargo x vigilar-pruebas`: senala en un diff lo que puede debilitar las pruebas (RULES, regla 8).
//!
//! No decide si el cambio es legitimo: lo senala para que se declare y se justifique. Busca pocos
//! falsos positivos: solo mira codigo de prueba (archivos de `tests/`, modulos `#[cfg(test)]` y
//! trozos con `#[test]`), ignora comentarios y da por buenos los movimientos (lo quitado que vuelve
//! a aparecer igual en el diff).

use crate::diff::{Archivo, Linea, Tipo};
use crate::rust;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hallazgo {
    pub ruta: String,
    pub linea: usize,
    pub codigo: &'static str,
    pub mensaje: String,
    pub texto: String,
}

/// Listas del repositorio que solo pueden ir en un sentido.
const MINIMOS: &str = "pruebas/minimos.txt";
const HUMO: &str = "pruebas/humo.txt";
const FORMATO_PENDIENTE: &str = "pruebas/formato-pendiente.txt";
const OMITIDAS: &str = crate::omitidas::ARCHIVO;

/// Palabras que indican plazos, limites o tolerancias en una linea de prueba.
const MAGNITUDES: &[&str] = &[
    "duration",
    "from_secs",
    "from_millis",
    "from_micros",
    "from_nanos",
    "timeout",
    "time_out",
    "plazo",
    "sleep",
    "espera",
    "wait",
    "deadline",
    "limit",
    "limite",
    "max",
    "toleran",
    "epsilon",
    "eps",
    "margen",
    "margin",
    "budget",
    "presupuesto",
    "intentos",
    "retries",
    "iter",
    "0..",
    "tick",
];

/// Palabras de bucles de reintento.
const REINTENTOS: &[&str] = &["retry", "retries", "reintent", "intento", "attempt"];

/// Las unidades con que se puede leer una duracion y los segundos que vale cada una.
const UNIDADES: &[(&str, f64)] = &[("secs_f64", 1.0), ("secs_f32", 1.0), ("secs", 1.0), ("millis", 1e-3), ("micros", 1e-6), ("nanos", 1e-9), ("mins", 60.0)];
/// Por debajo de este tope (segundos), comparar con el reloj de pared es medir la carga del equipo.
const TOPE_RELOJ: f64 = 60.0;

/// Los segundos de la unidad con la que empieza `s`, y lo que sigue a ella.
fn unidad(s: &str) -> Option<(f64, &str)> {
    UNIDADES.iter().find_map(|&(n, v)| s.strip_prefix(n).map(|resto| (v, resto)))
}

/// Si justo despues de `elapsed()` (`resto`) se lee en una unidad, cual.
fn leido_en(resto: &str) -> (Option<f64>, &str) {
    match resto.strip_prefix(".as_").and_then(unidad) {
        Some((v, r)) => (Some(v), r.strip_prefix("()").unwrap_or(r)),
        None => (None, resto),
    }
}

/// El nombre que una linea `let` da a lo que sale de `elapsed()`, y la unidad en que lo lee.
fn medida(c: &str) -> Option<(String, Option<f64>)> {
    let resto = c.trim().strip_prefix("let ")?.trim_start_matches("mut ");
    let nombre: String = resto.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let (_, despues) = c.split_once("elapsed()")?;
    let (en, fin) = leido_en(despues);
    (!nombre.is_empty() && fin.trim() == ";").then_some((nombre, en))
}

/// Si `resto` (lo que sigue a un tiempo medido, leido en `en`) lo quiere por debajo de un tope
/// escrito de menos de [`TOPE_RELOJ`].
fn tope_corto(resto: &str, en: Option<f64>) -> bool {
    let Some(tope) = resto.trim_start().strip_prefix('<').filter(|t| !t.starts_with('<')) else { return false };
    let tope = tope.strip_prefix('=').unwrap_or(tope).trim_start();
    let primero = |s: &str| s.starts_with(|c: char| c.is_ascii_digit()).then(|| numeros(s).first().copied()).flatten();
    let segundos = match en {
        Some(u) => primero(tope).map(|n| n * u),
        None => tope
            .split_once("Duration::from_")
            .filter(|(ruta, _)| ruta.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':'))
            .and_then(|(_, t)| unidad(t))
            .and_then(|(u, t)| t.strip_prefix('(').and_then(primero).map(|n| n * u)),
    };
    segundos.is_some_and(|s| s < TOPE_RELOJ)
}

/// Una comprobacion que exige al reloj de pared (`elapsed()`, o un nombre sacado de el) menos de
/// [`TOPE_RELOJ`]: con el equipo cargado falla sin que nada se haya roto (RULES, regla 9).
fn reloj_como_prueba(c: &str, medidas: &BTreeMap<String, Option<f64>>) -> bool {
    let directo = c.split("elapsed()").skip(1).any(|resto| {
        let (en, resto) = leido_en(resto);
        tope_corto(resto, en)
    });
    let palabra = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    directo || medidas.iter().any(|(n, &en)| c.match_indices(n.as_str()).any(|(i, _)| !c[..i].ends_with(palabra) && tope_corto(&c[i + n.len()..], en)))
}

pub fn es_archivo_de_prueba(ruta: &str) -> bool {
    let r = ruta.replace('\\', "/");
    let nombre = r.rsplit('/').next().unwrap_or(&r);
    r.contains("/tests/")
        || r.starts_with("tests/")
        || r.contains("/benches/")
        || nombre == "tests.rs"
        || nombre.ends_with("_tests.rs")
        || nombre.ends_with("_test.rs")
        || nombre.starts_with("test_")
}

fn es_rust(ruta: &str) -> bool {
    ruta.ends_with(".rs")
}

/// Una linea suelta sin su comentario `//` (respetando las cadenas).
fn codigo(l: &str) -> String {
    let b = l.as_bytes();
    let mut en_cadena = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if en_cadena => i += 1,
            b'"' => en_cadena = !en_cadena,
            b'/' if !en_cadena && b.get(i + 1) == Some(&b'/') => return l[..i].to_string(),
            _ => {}
        }
        i += 1;
    }
    l.to_string()
}

fn normal(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn es_assert(c: &str) -> bool {
    ["assert!(", "assert_eq!(", "assert_ne!(", "assert_matches!(", "debug_assert!(", "debug_assert_eq!(", "debug_assert_ne!("]
        .iter()
        .any(|m| c.match_indices(m).any(|(i, _)| i == 0 || !c.as_bytes()[i - 1].is_ascii_alphanumeric() && c.as_bytes()[i - 1] != b'_'))
}

/// Si el byte `i` continua un literal numerico (`1_000`, `0x1f`, `2.5`, `1e-3`, sin tragarse `..`).
fn sigue_numero(b: &[u8], i: usize) -> bool {
    match b[i] {
        c if c.is_ascii_alphanumeric() || c == b'_' => true,
        b'.' => b.get(i + 1).is_some_and(u8::is_ascii_digit) && b[i - 1] != b'.',
        b'-' | b'+' => matches!(b[i - 1], b'e' | b'E') && b.get(i + 1).is_some_and(u8::is_ascii_digit),
        _ => false,
    }
}

/// Esqueleto de una linea: los numeros cambiados por `#` y los espacios normalizados.
fn esqueleto(l: &str) -> String {
    let mut out = String::new();
    let b = l.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            while i < b.len() && sigue_numero(b, i) {
                i += 1;
            }
            out.push('#');
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    normal(&out)
}

/// Numeros de una linea, en orden.
fn numeros(l: &str) -> Vec<f64> {
    let b = l.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let ini = i;
            while i < b.len() && sigue_numero(b, i) {
                i += 1;
            }
            let t: String = l[ini..i].chars().filter(|&c| c != '_').collect();
            let t = t.trim_end_matches('.');
            let v = if let Some(h) = t.strip_prefix("0x") {
                u64::from_str_radix(h.trim_end_matches(|c: char| !c.is_ascii_hexdigit()), 16).ok().map(|x| x as f64)
            } else {
                let fin = t.find(['u', 'i', 'f']).unwrap_or(t.len());
                t[..fin].parse::<f64>().ok()
            };
            out.push(v.unwrap_or(0.0));
        } else {
            i += 1;
        }
    }
    out
}

fn contiene_alguna(l: &str, palabras: &[&str]) -> bool {
    let l = l.to_lowercase();
    palabras.iter().any(|p| l.contains(p))
}

/// Primera linea de la region de pruebas de un archivo Rust (`#[cfg(test)]` seguido de `mod`).
fn inicio_region_pruebas(texto: &str) -> Option<usize> {
    let lineas: Vec<&str> = texto.lines().collect();
    for (i, l) in lineas.iter().enumerate() {
        if l.trim() == "#[cfg(test)]" {
            let sig = lineas[i + 1..].iter().find(|x| !x.trim().is_empty() && !x.trim().starts_with("#["));
            if sig
                .is_some_and(|s| s.trim_start().starts_with("mod ") || s.trim_start().starts_with("pub mod ") || s.trim_start().starts_with("pub(crate) mod "))
            {
                return Some(i + 1);
            }
        }
    }
    None
}

/// Lineas de un lado del trozo (viejo o nuevo) que estan dentro de una llamada a `assert...!(`.
fn dentro_de_assert<'a>(lineas: impl Iterator<Item = &'a Linea>) -> BTreeSet<(usize, Tipo)> {
    let mut out = BTreeSet::new();
    let mut prof: i32 = 0;
    for l in lineas {
        let c = rust::solo_codigo(&l.texto);
        let c = c.split("//").next().unwrap_or("");
        if prof > 0 {
            out.insert((l.num, l.tipo));
        }
        let mut cuenta = prof > 0;
        if es_assert(c) {
            out.insert((l.num, l.tipo));
            cuenta = true;
            prof = 0;
        }
        if cuenta {
            for ch in c.chars() {
                match ch {
                    '(' | '[' | '{' => prof += 1,
                    ')' | ']' | '}' => prof -= 1,
                    _ => {}
                }
            }
            if prof < 0 {
                prof = 0;
            }
        }
    }
    out
}

/// Analiza un diff. `leer` da el contenido actual de un archivo (para saber donde empiezan sus
/// modulos de prueba); puede devolver `None`.
pub fn vigilar(archivos: &[Archivo], leer: &dyn Fn(&str) -> Option<String>) -> Vec<Hallazgo> {
    let mut out = Vec::new();
    // Lineas anadidas en todo el diff (normalizadas), para reconocer movimientos.
    let anadidas: BTreeSet<String> =
        archivos.iter().flat_map(|a| a.lineas.iter()).filter(|l| l.tipo == Tipo::Anadida).map(|l| normal(&codigo(&l.texto))).collect();
    let pruebas_anadidas = nombres_de_pruebas(archivos, Tipo::Anadida);
    let quitadas_en_todo: BTreeSet<String> =
        archivos.iter().flat_map(|a| a.lineas.iter()).filter(|l| l.tipo == Tipo::Quitada).map(|l| normal(&codigo(&l.texto))).collect();

    for a in archivos {
        let ruta = a.ruta().to_string();
        let h = |linea: usize, codigo: &'static str, mensaje: String, texto: &str| Hallazgo {
            ruta: ruta.clone(),
            linea,
            codigo,
            mensaje,
            texto: texto.trim().to_string(),
        };

        if ruta == MINIMOS || ruta.ends_with(&format!("/{MINIMOS}")) {
            out.extend(minimos(a, false));
            continue;
        }
        if ruta == crate::presupuestos::ARCHIVO || ruta.ends_with(&format!("/{}", crate::presupuestos::ARCHIVO)) {
            out.extend(minimos(a, true));
            continue;
        }
        if ruta.ends_with(FORMATO_PENDIENTE) {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida && !l.texto.trim().is_empty() && !l.texto.trim_start().starts_with('#')) {
                if !a.lineas.iter().any(|q| q.tipo == Tipo::Quitada && q.texto.trim() == l.texto.trim()) {
                    out.push(h(l.num, "formato-pendiente", "se anade un archivo a la lista de pendientes de formato (solo debe encoger)".into(), &l.texto));
                }
            }
            continue;
        }
        if ruta.ends_with(crate::asignaciones::LISTA) {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida && !l.texto.trim().is_empty() && !l.texto.trim_start().starts_with('#')) {
                if !a.lineas.iter().any(|q| q.tipo == Tipo::Quitada && q.texto.trim() == l.texto.trim()) {
                    out.push(h(l.num, "asignacion-permitida", "se admite un [[Set]] mas sobre un objeto".into(), &l.texto));
                }
            }
            continue;
        }
        if ruta.ends_with(crate::guiones::LISTA) {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida && !l.texto.starts_with('#') && l.texto.contains(" | - | ")) {
                if !a.lineas.iter().any(|q| q.tipo == Tipo::Quitada && q.texto.trim() == l.texto.trim()) {
                    out.push(h(l.num, "guion-sin-trampas", "se admite un guion interno sin prueba de trampas".into(), &l.texto));
                }
            }
            continue;
        }
        if ruta.ends_with(OMITIDAS) {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida && !l.texto.trim().is_empty() && !l.texto.trim_start().starts_with('#')) {
                if !a.lineas.iter().any(|q| q.tipo == Tipo::Quitada && q.texto.trim() == l.texto.trim()) {
                    out.push(h(l.num, "omision-esperada", "se admite una prueba omitida mas".into(), &l.texto));
                }
            }
            continue;
        }
        if ruta.ends_with(HUMO) {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Quitada && !l.texto.trim().is_empty() && !l.texto.trim_start().starts_with('#')) {
                if !anadidas.contains(&normal(&l.texto)) {
                    out.push(h(l.num, "humo-reducido", "se quita una prueba del nivel de humo".into(), &l.texto));
                }
            }
            continue;
        }
        if ruta.ends_with("clippy.toml") {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Quitada && !l.texto.trim().is_empty() && !l.texto.trim_start().starts_with('#')) {
                out.push(h(l.num, "lints-relajados", "se quita una regla de clippy.toml".into(), &l.texto));
            }
            continue;
        }
        if ruta.ends_with("Cargo.toml") {
            for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida) {
                let t = l.texto.replace(' ', "");
                if t.contains("=\"allow\"") || t.contains("level=\"allow\"") || t.contains("=\"warn\"") {
                    out.push(h(l.num, "lints-relajados", "se relaja un lint en el manifiesto".into(), &l.texto));
                }
            }
            continue;
        }
        if !es_rust(&ruta) {
            // Datos de prueba: cambiar un esperado existente es cambiar el valor esperado.
            if es_archivo_de_prueba(&ruta) && a.viejo.is_some() && a.lineas.iter().any(|l| l.tipo != Tipo::Contexto) {
                let primera = a.lineas.iter().find(|l| l.tipo != Tipo::Contexto).map_or(1, |l| l.num);
                let que = if a.borrado() { "se borra un archivo de datos de prueba" } else { "cambian datos o resultados esperados de una prueba" };
                out.push(h(primera, "esperado-cambiado", que.into(), ""));
            }
            continue;
        }

        let archivo_prueba = es_archivo_de_prueba(&ruta);
        let region = if archivo_prueba { Some(1) } else { a.nuevo.as_deref().and_then(leer).and_then(|t| inicio_region_pruebas(&t)) };
        let trozos = a.contextos.len();
        // Que trozos son de prueba.
        let mut trozo_de_prueba = vec![false; trozos.max(1)];
        for (t, ctx) in a.contextos.iter().enumerate() {
            let en_trozo = a.lineas.iter().filter(|l| l.trozo == t);
            let marca = |s: &str| {
                s.contains("#[test]") || s.contains("#[cfg(test)]") || s.contains("mod tests") || s.contains("mod pruebas") || s.contains("mod test ")
            };
            trozo_de_prueba[t] =
                archivo_prueba || marca(ctx) || en_trozo.clone().any(|l| marca(&l.texto)) || region.is_some_and(|r| a.inicios.get(t).is_some_and(|&i| i >= r));
        }
        let es_prueba = |l: &Linea| -> bool { trozo_de_prueba.get(l.trozo).copied().unwrap_or(false) || region.is_some_and(|r| l.pos_nueva >= r) };

        // Reglas sobre lineas anadidas en cualquier codigo.
        for l in a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida) {
            let c = codigo(&l.texto);
            let cs = rust::solo_codigo(&c);
            if cs.contains("#[ignore") {
                out.push(h(l.num, "ignore", "se anade #[ignore]".into(), &l.texto));
            }
            if cs.contains("#[should_panic") {
                out.push(h(l.num, "should-panic", "se anade #[should_panic]".into(), &l.texto));
            }
            if cs.contains("cfg_attr(") && cs.contains("ignore") {
                out.push(h(l.num, "cfg-excluye", "se ignora la prueba segun la configuracion".into(), &l.texto));
            }
            let lint = (cs.contains("allow(") || cs.contains("expect(")) && (cs.contains("#[") || cs.contains("#!["));
            if lint && (c.contains("clippy::") || c.contains("warnings") || c.contains("unsafe_code") || c.contains("unused_must_use")) {
                out.push(h(l.num, "allow-nuevo", "se silencia un lint".into(), &l.texto));
            }
        }

        // Pruebas borradas o desactivadas.
        let quitadas = pruebas_de(a, Tipo::Quitada);
        for (nombre, (num, fn_quitada)) in &quitadas {
            if *fn_quitada && pruebas_anadidas.contains(nombre) {
                continue;
            }
            let msg = if *fn_quitada { format!("se borra la prueba `{nombre}`") } else { format!("`{nombre}` deja de ser una prueba (se quita #[test])") };
            out.push(h(*num, "prueba-borrada", msg, ""));
        }

        // Asserts quitados o cambiados, valores esperados, plazos y limites.
        for t in 0..trozos.max(1) {
            let lineas: Vec<&Linea> = a.lineas.iter().filter(|l| l.trozo == t).collect();
            let viejo = dentro_de_assert(lineas.iter().copied().filter(|l| l.tipo != Tipo::Anadida));
            let nuevo = dentro_de_assert(lineas.iter().copied().filter(|l| l.tipo != Tipo::Quitada));
            let quit: Vec<&Linea> = lineas.iter().copied().filter(|l| l.tipo == Tipo::Quitada && es_prueba(l)).collect();
            let anad: Vec<&Linea> = lineas.iter().copied().filter(|l| l.tipo == Tipo::Anadida && es_prueba(l)).collect();
            let mut emparejadas: BTreeSet<usize> = BTreeSet::new();
            for q in &quit {
                let cq = codigo(&q.texto);
                if normal(&cq).is_empty() {
                    continue;
                }
                let en_assert = viejo.contains(&(q.num, Tipo::Quitada));
                // Misma forma con otros numeros: cambio de valor.
                let par = anad.iter().position(|n| !emparejadas.contains(&n.num) && esqueleto(&codigo(&n.texto)) == esqueleto(&cq));
                if let Some(k) = par {
                    let n = anad[k];
                    emparejadas.insert(n.num);
                    let cn = codigo(&n.texto);
                    if normal(&cn) == normal(&cq) {
                        continue;
                    }
                    if en_assert || nuevo.contains(&(n.num, Tipo::Anadida)) {
                        out.push(h(n.num, "esperado-cambiado", format!("cambia un valor comprobado (antes: `{}`)", q.texto.trim()), &n.texto));
                    } else if contiene_alguna(&cn, MAGNITUDES) && numeros(&cn).iter().zip(numeros(&cq)).any(|(nv, vv)| *nv > vv) {
                        out.push(h(n.num, "limite-aumentado", format!("sube un plazo, limite o tolerancia (antes: `{}`)", q.texto.trim()), &n.texto));
                    }
                    continue;
                }
                if en_assert && es_assert(&rust::solo_codigo(&cq)) {
                    if anadidas.contains(&normal(&cq)) {
                        continue;
                    }
                    let cambiado = anad.iter().find(|n| !emparejadas.contains(&n.num) && nuevo.contains(&(n.num, Tipo::Anadida)));
                    match cambiado {
                        Some(n) => {
                            emparejadas.insert(n.num);
                            out.push(h(n.num, "assert-cambiado", format!("se cambia una comprobacion (antes: `{}`)", q.texto.trim()), &n.texto));
                        }
                        None => out.push(h(q.num, "assert-quitado", "se quita una comprobacion".into(), &q.texto)),
                    }
                } else if en_assert && !anadidas.contains(&normal(&cq)) && !anad.iter().any(|n| nuevo.contains(&(n.num, Tipo::Anadida))) {
                    out.push(h(q.num, "assert-quitado", "se quita parte de una comprobacion".into(), &q.texto));
                }
            }
            // Lo anadido en codigo de prueba.
            let medidas: BTreeMap<String, Option<f64>> =
                lineas.iter().filter(|l| l.tipo != Tipo::Quitada).filter_map(|l| medida(&rust::solo_codigo(&codigo(&l.texto)))).collect();
            for n in &anad {
                let c = codigo(&n.texto);
                let cs = rust::solo_codigo(&c);
                if nuevo.contains(&(n.num, Tipo::Anadida)) && reloj_como_prueba(&cs, &medidas) && !quitadas_en_todo.contains(&normal(&c)) {
                    let msg = "exige menos de 60 s al reloj de pared, que depende de la carga: medir CPU o contar trabajo (regla 9)";
                    out.push(h(n.num, "reloj-como-prueba", msg.into(), &n.texto));
                }
                if contiene_alguna(&cs, REINTENTOS) {
                    out.push(h(n.num, "reintento", "posible bucle de reintento en una prueba".into(), &n.texto));
                }
                let cfg = cs.contains("#[cfg(") || cs.contains("cfg!(");
                if cfg && cs.replace(' ', "") != "#[cfg(test)]" {
                    out.push(h(n.num, "cfg-excluye", "se condiciona codigo de prueba a la plataforma o la configuracion".into(), &n.texto));
                }
                let t = cs.replace(' ', "");
                if t.contains("return;") || t.contains("return}") || t.ends_with("return") {
                    out.push(h(n.num, "salida-temprana", "posible salto de un caso (return sin valor en una prueba)".into(), &n.texto));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Pruebas (`#[test]` seguido de `fn nombre`) con lineas del tipo dado: nombre -> (linea, si la `fn` tambien es de ese tipo).
fn pruebas_de(a: &Archivo, tipo: Tipo) -> BTreeMap<String, (usize, bool)> {
    let mut out = BTreeMap::new();
    let lado: Vec<&Linea> = a.lineas.iter().filter(|l| l.tipo == tipo || l.tipo == Tipo::Contexto).collect();
    for (i, l) in lado.iter().enumerate() {
        if l.tipo != tipo || rust::solo_codigo(&codigo(&l.texto)).trim() != "#[test]" {
            continue;
        }
        for sig in lado.iter().skip(i + 1).take(6) {
            if let Some(n) = nombre_fn(&sig.texto) {
                out.insert(n, (l.num, sig.tipo == tipo));
                break;
            }
        }
    }
    out
}

fn nombres_de_pruebas(archivos: &[Archivo], tipo: Tipo) -> BTreeSet<String> {
    archivos.iter().flat_map(|a| pruebas_de(a, tipo).into_iter().filter(|(_, (_, f))| *f).map(|(n, _)| n)).collect()
}

fn nombre_fn(l: &str) -> Option<String> {
    let c = rust::solo_codigo(l);
    let i = rust::palabras(&c, "fn").next()?;
    let resto = c[i + 2..].trim_start();
    let n: String = resto.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    (!n.is_empty()).then_some(n)
}

/// Minimos (no pueden bajar) o, con `maximos`, presupuestos (no pueden subir).
fn minimos(a: &Archivo, maximos: bool) -> Vec<Hallazgo> {
    let (quitado, empeora, que) =
        if maximos { ("presupuesto-quitado", "presupuesto-subido", "presupuesto") } else { ("minimo-quitado", "minimo-bajado", "minimo") };
    let leer = |tipo: Tipo| -> BTreeMap<(String, String), (u64, usize, String)> {
        a.lineas
            .iter()
            .filter(|l| l.tipo == tipo)
            .filter_map(|l| crate::minimos::linea(&l.texto).ok().flatten().map(|(s, k, v)| ((s, k), (v, l.num, l.texto.clone()))))
            .collect()
    };
    let (antes, despues) = (leer(Tipo::Quitada), leer(Tipo::Anadida));
    let mut out = Vec::new();
    for (k, (v, num, texto)) in &antes {
        match despues.get(k) {
            None => out.push(Hallazgo {
                ruta: a.ruta().into(),
                linea: *num,
                codigo: quitado,
                mensaje: format!("se quita el {que} de {} {}", k.0, k.1),
                texto: texto.trim().into(),
            }),
            Some((n, num2, t2)) if (n < v) != maximos && n != v => out.push(Hallazgo {
                ruta: a.ruta().into(),
                linea: *num2,
                codigo: empeora,
                mensaje: format!("{} el {que} de {} {} de {v} a {n}", if maximos { "sube" } else { "baja" }, k.0, k.1),
                texto: t2.trim().into(),
            }),
            _ => {}
        }
    }
    out
}

/// Texto para la terminal.
pub fn informe(h: &[Hallazgo]) -> String {
    let mut s = String::new();
    for x in h {
        s.push_str(&format!("{}:{}: [{}] {}\n", x.ruta, x.linea, x.codigo, x.mensaje));
        if !x.texto.is_empty() {
            s.push_str(&format!("    {}\n", x.texto));
        }
    }
    if h.is_empty() {
        s.push_str("vigilar-pruebas: nada que senalar.\n");
    } else {
        s.push_str(&format!(
            "\nvigilar-pruebas: {} hallazgo(s). Cada uno se corrige o se declara y justifica en el informe de la entrega (docs/RULES.md, regla 8).\n",
            h.len()
        ));
    }
    s
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::diff;

    fn analizar(d: &str) -> Vec<Hallazgo> {
        vigilar(&diff::leer(d), &|_| None)
    }

    fn codigos(d: &str) -> Vec<&'static str> {
        analizar(d).iter().map(|h| h.codigo).collect()
    }

    /// Diff de un archivo con un trozo; `cuerpo` son las lineas con su prefijo.
    fn d(ruta: &str, cuerpo: &str) -> String {
        let v = cuerpo.lines().filter(|l| !l.starts_with('+')).count();
        let n = cuerpo.lines().filter(|l| !l.starts_with('-')).count();
        format!("diff --git a/{ruta} b/{ruta}\n--- a/{ruta}\n+++ b/{ruta}\n@@ -10,{v} +10,{n} @@\n{cuerpo}\n")
    }

    #[test]
    fn assert_quitado_en_prueba() {
        let x = d("crates/a/tests/t.rs", " #[test]\n fn f() {\n     let x = g();\n-    assert_eq!(x, 3);\n }");
        let h = analizar(&x);
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!((h[0].codigo, h[0].linea, h[0].ruta.as_str()), ("assert-quitado", 13, "crates/a/tests/t.rs"));
    }

    #[test]
    fn assert_comentado_cuenta_como_quitado() {
        let x = d("crates/a/tests/t.rs", " fn f() {\n-    assert!(ok);\n+    // assert!(ok);\n }");
        assert_eq!(codigos(&x), ["assert-quitado"]);
    }

    #[test]
    fn valor_esperado_cambiado() {
        let x = d("crates/a/tests/t.rs", " fn f() {\n-    assert_eq!(cuenta(), 40193);\n+    assert_eq!(cuenta(), 40000);\n }");
        assert_eq!(codigos(&x), ["esperado-cambiado"]);
        // En varias lineas: el valor esta dentro de la llamada.
        let y = d("crates/a/tests/t.rs", "     assert_eq!(\n         cuenta(),\n-        7,\n+        8,\n     );");
        assert_eq!(codigos(&y), ["esperado-cambiado"]);
    }

    #[test]
    fn assert_relajado() {
        let x = d("crates/a/tests/t.rs", " fn f() {\n-    assert_eq!(v, 10);\n+    assert!(v >= 5);\n }");
        assert_eq!(codigos(&x), ["assert-cambiado"]);
    }

    #[test]
    fn mover_un_assert_no_es_hallazgo() {
        let x = d("crates/a/tests/t.rs", " fn f() {\n-    assert_eq!(v, 10);\n     let w = 2;\n+    assert_eq!(v, 10);\n }");
        assert!(analizar(&x).is_empty(), "{:?}", analizar(&x));
        // Tambien entre archivos.
        let y = format!("{}{}", d("crates/a/tests/t.rs", "-    assert!(a.ok());"), d("crates/a/tests/u.rs", "+    assert!(a.ok());"));
        assert!(analizar(&y).is_empty());
    }

    #[test]
    fn anadir_pruebas_y_asserts_no_es_hallazgo() {
        let x = d("crates/a/tests/t.rs", " }\n+\n+#[test]\n+fn nueva() {\n+    assert_eq!(f(1), 2);\n+    assert!(g());\n+}");
        assert!(analizar(&x).is_empty(), "{:?}", analizar(&x));
    }

    #[test]
    fn ignore_y_should_panic() {
        let x = d("crates/a/tests/t.rs", "+#[ignore]\n #[test]\n fn f() {}\n+#[should_panic]\n #[test]\n fn g() {}");
        assert_eq!(codigos(&x), ["ignore", "should-panic"]);
        // En comentarios o cadenas no cuenta.
        let y = d("crates/a/src/lib.rs", "+// no usar #[ignore]\n+let s = \"#[ignore]\";");
        assert!(analizar(&y).is_empty());
    }

    #[test]
    fn plazos_y_limites() {
        let x = d("crates/a/tests/t.rs", "-    let fin = Instant::now() + Duration::from_secs(5);\n+    let fin = Instant::now() + Duration::from_secs(50);");
        assert_eq!(codigos(&x), ["limite-aumentado"]);
        let y = d("crates/a/tests/t.rs", "-    for i in 0..600 {\n+    for i in 0..6000 {");
        assert_eq!(codigos(&y), ["limite-aumentado"]);
        let z = d("crates/a/tests/t.rs", "-    const TOLERANCIA: f64 = 1e-9;\n+    const TOLERANCIA: f64 = 1e-3;");
        assert_eq!(codigos(&z), ["limite-aumentado"]);
        // Bajar un plazo o cambiar un dato sin magnitud no se senala.
        let w = d(
            "crates/a/tests/t.rs",
            "-    sleep(Duration::from_millis(50));\n+    sleep(Duration::from_millis(5));\n-    let v = vec![1, 2];\n+    let v = vec![1, 3];",
        );
        assert!(analizar(&w).is_empty(), "{:?}", analizar(&w));
        // En codigo de producto no se mira.
        let p = d("crates/a/src/red.rs", "-    const TIMEOUT: u64 = 5;\n+    const TIMEOUT: u64 = 50;");
        assert!(analizar(&p).is_empty());
    }

    #[test]
    fn region_de_pruebas_en_src() {
        let x = d("crates/a/src/lib.rs", "-    const TIMEOUT: u64 = 5;\n+    const TIMEOUT: u64 = 50;");
        let texto = "fn a() {}\n".repeat(5) + "#[cfg(test)]\nmod tests {\n" + &"\n".repeat(20);
        let h = vigilar(&diff::leer(&x), &|_| Some(texto.clone()));
        assert_eq!(h.iter().map(|h| h.codigo).collect::<Vec<_>>(), ["limite-aumentado"]);
        let y = d("crates/a/src/lib.rs", " mod tests {\n     fn f() {\n-        assert!(x);\n     }");
        assert_eq!(codigos(&y), ["assert-quitado"]);
    }

    #[test]
    fn reintentos_cfg_y_salidas() {
        let x = d("crates/a/tests/t.rs", "+    for intento in 0..3 {\n+    #[cfg(not(windows))]\n+    let Ok(dir) = std::env::var(\"X\") else { return };");
        assert_eq!(codigos(&x), ["reintento", "cfg-excluye", "salida-temprana"]);
        let y = d("crates/a/src/lib.rs", "+#[cfg(test)]\n+mod tests;");
        assert!(analizar(&y).is_empty());
        let z = d("crates/a/src/lib.rs", "+#[cfg_attr(windows, ignore)]");
        assert_eq!(codigos(&z), ["cfg-excluye"]);
    }

    #[test]
    fn pruebas_borradas() {
        let x = d("crates/a/tests/t.rs", "-#[test]\n-fn vieja() {\n-    f();\n-}\n fn otra() {}");
        assert_eq!(codigos(&x), ["prueba-borrada"]);
        // Desactivada: se quita #[test] pero queda la funcion.
        let y = d("crates/a/tests/t.rs", "-#[test]\n fn vieja() {\n     f();\n }");
        let h = analizar(&y);
        assert_eq!(h[0].codigo, "prueba-borrada");
        assert!(h[0].mensaje.contains("deja de ser"));
        // Movida a otro archivo: no es hallazgo.
        let z = format!("{}{}", x, d("crates/a/tests/u.rs", "+#[test]\n+fn vieja() {\n+    f();\n+}"));
        assert!(analizar(&z).is_empty(), "{:?}", analizar(&z));
        // Archivo de pruebas borrado entero.
        let w = "diff --git a/crates/a/tests/t.rs b/crates/a/tests/t.rs\ndeleted file mode 100644\n--- a/crates/a/tests/t.rs\n+++ /dev/null\n@@ -1,4 +0,0 @@\n-#[test]\n-fn una() {\n-    assert!(true);\n-}\n";
        assert_eq!(codigos(w), ["prueba-borrada", "assert-quitado"]);
    }

    #[test]
    fn lints_silenciados() {
        let x = d("crates/a/src/lib.rs", "+#[allow(clippy::too_many_arguments)]\n+#![expect(clippy::all)]\n+#[allow(dead_code)]");
        assert_eq!(codigos(&x), ["allow-nuevo", "allow-nuevo"]);
        let y = d("Cargo.toml", "+unsafe_code = \"allow\"");
        assert_eq!(codigos(&y), ["lints-relajados"]);
        let z = d("clippy.toml", "-disallowed-methods = []");
        assert_eq!(codigos(&z), ["lints-relajados"]);
    }

    #[test]
    fn minimos_a_la_baja() {
        let x = d("pruebas/minimos.txt", "-test262 aplicables 40193\n+test262 aplicables 40100\n-wpt-webapi IndexedDB 1328\n test262 intl402 1007");
        let h = analizar(&x);
        assert_eq!(h.iter().map(|h| h.codigo).collect::<Vec<_>>(), ["minimo-bajado", "minimo-quitado"]);
        assert!(h[0].mensaje.contains("de 40193 a 40100"));
        let subir = d("pruebas/minimos.txt", "-test262 aplicables 40193\n+test262 aplicables 40200\n+html5lib arbol 1788");
        assert!(analizar(&subir).is_empty());
    }

    #[test]
    fn presupuestos_al_alza() {
        let x = d("pruebas/presupuestos.txt", "-binario rsmium.exe 1000\n+binario rsmium.exe 1200\n-ram navegador-texto 50000\n");
        assert_eq!(codigos(&x), ["presupuesto-subido", "presupuesto-quitado"]);
        let bajar = d("pruebas/presupuestos.txt", "-binario rsmium.exe 1000\n+binario rsmium.exe 900");
        assert!(analizar(&bajar).is_empty());
    }

    #[test]
    fn listas_de_un_solo_sentido() {
        let x = d("pruebas/formato-pendiente.txt", "+crates/a/src/nuevo.rs\n-crates/a/src/viejo.rs");
        assert_eq!(codigos(&x), ["formato-pendiente"]);
        let y = d("pruebas/humo.txt", "-rsm-js --test lang");
        assert_eq!(codigos(&y), ["humo-reducido"]);
        let z = d("pruebas/omitidas.txt", "+a | sin GPU | CI\n+# comentario\n-b | x | y");
        assert_eq!(codigos(&z), ["omision-esperada"]);
    }

    #[test]
    fn datos_esperados_cambiados() {
        let x = d("crates/layout/tests/cases/a.expected", "-caja 10 20\n+caja 10 21");
        assert_eq!(codigos(&x), ["esperado-cambiado"]);
        // Un archivo de datos nuevo no lo es.
        let y = "diff --git a/crates/a/tests/data/n.bin b/crates/a/tests/data/n.bin\nnew file mode 100644\n--- /dev/null\n+++ b/crates/a/tests/data/n.bin\n@@ -0,0 +1 @@\n+x\n";
        assert!(analizar(y).is_empty());
    }

    #[test]
    fn reloj_de_pared_como_prueba() {
        for linea in [
            "+    assert!(t.elapsed() < Duration::from_secs(5), \"tarda\");",
            "+    assert!(start.elapsed() <= std::time::Duration::from_millis(500));",
            "+    assert!(t.elapsed().as_secs_f64() < 2.5);",
            "+    assert!(\n+        t.elapsed() < Duration::from_secs(59),\n+        \"{t:?}\"\n+    );",
            "+    let took = t.elapsed();\n+    assert!(took < Duration::from_secs(2));",
            " let ms = t.elapsed().as_millis();\n+    assert!(ok && ms < 1_500);",
        ] {
            assert_eq!(codigos(&d("crates/a/tests/t.rs", linea)), ["reloj-como-prueba"], "{linea}");
        }
        for linea in [
            // Topes contra cuelgues, cotas inferiores, CPU y lo que no es una comprobacion.
            "+    assert!(t.elapsed() < Duration::from_secs(60));",
            "+    assert!(t.elapsed() < Duration::from_secs(600));",
            "+    assert!(t.elapsed().as_millis() < 90_000);",
            "+    assert!(t.elapsed() >= Duration::from_secs(1));",
            "+    assert!(cpu() - antes < Duration::from_secs(5));",
            "+    while t.elapsed() < Duration::from_secs(5) {}",
            "+    assert!(n < 5, \"t.elapsed() < Duration::from_secs(1)\");",
            "+    let took = t.elapsed();\n+    assert!(mistook < 5);",
            // Movida de sitio, no nueva.
            "-    assert!(t.elapsed() < Duration::from_secs(5));\n     f();\n+    assert!(t.elapsed() < Duration::from_secs(5));",
        ] {
            let h = codigos(&d("crates/a/tests/t.rs", linea));
            assert!(!h.contains(&"reloj-como-prueba"), "{linea}: {h:?}");
        }
        assert!(analizar(&d("crates/a/src/red.rs", "+    assert!(t.elapsed() < Duration::from_secs(1));")).is_empty());
    }

    #[test]
    fn codigo_de_producto_no_se_mira() {
        let x = d("crates/a/src/red.rs", "-    assert!(n < 10);\n+    debug_assert!(n < 10);\n-    for intento in 0..3 {}\n+    for intento in 0..5 {}");
        assert!(analizar(&x).is_empty(), "{:?}", analizar(&x));
    }

    #[test]
    fn informe_legible() {
        let h = analizar(&d("crates/a/tests/t.rs", "+#[ignore]"));
        let s = informe(&h);
        assert!(s.starts_with("crates/a/tests/t.rs:10: [ignore] se anade #[ignore]\n    #[ignore]\n"), "{s}");
        assert!(informe(&[]).contains("nada que senalar"));
    }
}
