//! `cargo x codificaciones <carpeta> [--comprobar]`: datos de `rsm-encoding` a partir de los
//! archivos del Encoding Standard de WHATWG.
//!
//! La carpeta contiene, descargados de <https://encoding.spec.whatwg.org/>, `encodings.json` y los
//! `index-*.txt`. Se escriben `crates/encoding/src/tables.rs` (etiquetas e indices de un byte) y
//! `crates/encoding/data/indices.bin` (indices de varios bytes, formato descrito abajo y leido por
//! `crates/encoding/src/index.rs`). Con `--comprobar` no se escribe nada: falla si lo del repositorio
//! no es exactamente lo que se generaria.
//!
//! Formato de `indices.bin` (enteros en little-endian):
//! - `RSMIDX01`, y un `u16` con el numero de indices (orden: [`MULTIBYTE`]).
//! - Por indice: `u32` con la longitud del bloque y el bloque: `u16` tramos, `u16` literales, `u8`
//!   banderas (bit 0: hay un bit por literal que suma 0x10000 al valor), `u8` de relleno; los tramos
//!   (`u16` primer puntero, `u16` longitud, `u32` valor), los literales (`u16`) y los bits.
//!   Un tramo con el bit 31 del valor es de literales (el resto es su primer literal; 0 = sin asignar);
//!   sin el, es una serie de puntos de codigo consecutivos que empieza en el valor. Los punteros que
//!   no cubre ningun tramo no estan asignados.
//! - `u16` con el numero de rangos de gb18030 y los pares (`u32` puntero, `u32` punto de codigo).

use crate::json::{self, Json};
use std::collections::BTreeMap;
use std::path::Path;

const TABLAS: &str = "crates/encoding/src/tables.rs";
const INDICES: &str = "crates/encoding/data/indices.bin";

/// Nombre del estandar y variante de `rsm_encoding::Encoding`.
const VARIANTES: &[(&str, &str)] = &[
    ("UTF-8", "Utf8"),
    ("UTF-16LE", "Utf16Le"),
    ("UTF-16BE", "Utf16Be"),
    ("replacement", "Replacement"),
    ("x-user-defined", "XUserDefined"),
    ("IBM866", "Ibm866"),
    ("ISO-8859-2", "Iso8859_2"),
    ("ISO-8859-3", "Iso8859_3"),
    ("ISO-8859-4", "Iso8859_4"),
    ("ISO-8859-5", "Iso8859_5"),
    ("ISO-8859-6", "Iso8859_6"),
    ("ISO-8859-7", "Iso8859_7"),
    ("ISO-8859-8", "Iso8859_8"),
    ("ISO-8859-8-I", "Iso8859_8I"),
    ("ISO-8859-10", "Iso8859_10"),
    ("ISO-8859-13", "Iso8859_13"),
    ("ISO-8859-14", "Iso8859_14"),
    ("ISO-8859-15", "Iso8859_15"),
    ("ISO-8859-16", "Iso8859_16"),
    ("KOI8-R", "Koi8R"),
    ("KOI8-U", "Koi8U"),
    ("macintosh", "Macintosh"),
    ("windows-874", "Windows874"),
    ("windows-1250", "Windows1250"),
    ("windows-1251", "Windows1251"),
    ("windows-1252", "Windows1252"),
    ("windows-1253", "Windows1253"),
    ("windows-1254", "Windows1254"),
    ("windows-1255", "Windows1255"),
    ("windows-1256", "Windows1256"),
    ("windows-1257", "Windows1257"),
    ("windows-1258", "Windows1258"),
    ("x-mac-cyrillic", "XMacCyrillic"),
    ("GBK", "Gbk"),
    ("gb18030", "Gb18030"),
    ("Big5", "Big5"),
    ("EUC-JP", "EucJp"),
    ("ISO-2022-JP", "Iso2022Jp"),
    ("Shift_JIS", "ShiftJis"),
    ("EUC-KR", "EucKr"),
];

/// Indices de varios bytes, en el orden del archivo.
pub const MULTIBYTE: &[&str] = &["jis0208", "jis0212", "gb18030", "big5", "euc-kr", "iso-2022-jp-katakana"];

/// Longitud minima de una serie consecutiva o de un hueco para que corte los literales.
const TRAMO_MINIMO: usize = 8;

/// Un indice: punteros y puntos de codigo, con su identificador y su fecha.
struct Indice {
    entradas: BTreeMap<u32, u32>,
    cabecera: String,
}

fn leer_indice(carpeta: &Path, nombre: &str) -> Result<Indice, String> {
    let ruta = carpeta.join(format!("index-{nombre}.txt"));
    let texto = std::fs::read_to_string(&ruta).map_err(|e| format!("{}: {e}", ruta.display()))?;
    let mut entradas = BTreeMap::new();
    let (mut id, mut fecha) = (String::new(), String::new());
    for linea in texto.split('\n') {
        if let Some(c) = linea.strip_prefix('#') {
            let c = c.trim();
            if let Some(v) = c.strip_prefix("Identifier:") {
                id = v.trim().to_string();
            } else if let Some(v) = c.strip_prefix("Date:") {
                fecha = v.trim().to_string();
            }
            continue;
        }
        if linea.is_empty() {
            continue;
        }
        let mut partes = linea.split('\t');
        let p = partes.next().unwrap_or("").trim();
        let c = partes.next().unwrap_or("").trim();
        let p: u32 = p.parse().map_err(|_| format!("{nombre}: puntero no valido: {linea:?}"))?;
        let c = u32::from_str_radix(c.trim_start_matches("0x"), 16).map_err(|_| format!("{nombre}: punto de codigo no valido: {linea:?}"))?;
        if c == 0 || c > 0x10FFFF || entradas.insert(p, c).is_some() {
            return Err(format!("{nombre}: entrada no valida o repetida: {linea:?}"));
        }
    }
    if id.is_empty() || fecha.is_empty() || entradas.is_empty() {
        return Err(format!("{nombre}: falta el identificador, la fecha o las entradas"));
    }
    Ok(Indice { entradas, cabecera: format!("index-{nombre}.txt: Identifier {id}, Date {fecha}") })
}

/// Etiquetas ordenadas y nombres de las codificaciones de un byte, de `encodings.json`.
/// Etiquetas con su variante y codificaciones de un byte (nombre y variante).
type Etiquetas = (Vec<(String, &'static str)>, Vec<(&'static str, &'static str)>);

fn leer_etiquetas(carpeta: &Path) -> Result<Etiquetas, String> {
    let ruta = carpeta.join("encodings.json");
    let texto = std::fs::read_to_string(&ruta).map_err(|e| format!("{}: {e}", ruta.display()))?;
    let j = json::leer(&texto).ok_or("encodings.json: JSON no valido")?;
    let mut etiquetas = Vec::new();
    let mut un_byte = Vec::new();
    for grupo in j.arr() {
        let titulo = grupo.get("heading").and_then(Json::cad).unwrap_or("");
        for e in grupo.get("encodings").map_or(&[][..], Json::arr) {
            let nombre = e.get("name").and_then(Json::cad).ok_or("encodings.json: codificacion sin nombre")?;
            let &(n, v) = VARIANTES.iter().find(|(n, _)| *n == nombre).ok_or_else(|| format!("encodings.json: codificacion desconocida {nombre}"))?;
            for l in e.get("labels").map_or(&[][..], Json::arr) {
                etiquetas.push((l.cad().ok_or("encodings.json: etiqueta no valida")?.to_string(), v));
            }
            if titulo == "Legacy single-byte encodings" && n != "ISO-8859-8-I" {
                un_byte.push((n, v));
            }
        }
    }
    etiquetas.sort();
    if etiquetas.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err("encodings.json: etiqueta repetida".into());
    }
    Ok((etiquetas, un_byte))
}

fn generar_tablas(carpeta: &Path, cabeceras: &[String]) -> Result<String, String> {
    let (etiquetas, un_byte) = leer_etiquetas(carpeta)?;
    let mut o = String::new();
    o.push_str("//! Datos generados por `cargo x codificaciones` a partir del Encoding Standard (etiquetas e\n");
    o.push_str("//! indices de un byte). No editar a mano. Procedencia y licencia: `data/AVISO.txt`.\n//!\n");
    for c in cabeceras {
        o.push_str(&format!("//! {c}\n"));
    }
    o.push_str("\nuse crate::Encoding;\n\n/// Etiquetas en minusculas, ordenadas para busqueda binaria.\npub(crate) static LABELS: &[(&str, Encoding)] = &[\n");
    for (l, v) in &etiquetas {
        o.push_str(&format!("    (\"{l}\", Encoding::{v}),\n"));
    }
    o.push_str("];\n\n/// Puntos de codigo de los bytes 0x80..=0xFF; 0 = sin asignar.\n");
    for (n, v) in un_byte {
        let ruta = carpeta.join(format!("index-{}.txt", n.to_ascii_lowercase()));
        let texto = std::fs::read_to_string(&ruta).map_err(|e| format!("{}: {e}", ruta.display()))?;
        let mut t = [0u32; 128];
        for linea in texto.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut p = linea.split_whitespace();
            let i: usize = p.next().and_then(|x| x.parse().ok()).filter(|&i| i < 128).ok_or_else(|| format!("{n}: linea no valida {linea:?}"))?;
            t[i] = p
                .next()
                .and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok())
                .filter(|&c| c <= 0xFFFF)
                .ok_or_else(|| format!("{n}: linea no valida {linea:?}"))?;
        }
        o.push_str(&format!("pub(crate) static {}: [u16; 128] = [\n", v.to_ascii_uppercase()));
        for fila in t.chunks(8) {
            let f: Vec<String> = fila.iter().map(|x| format!("0x{x:04X},")).collect();
            o.push_str(&format!("    {}\n", f.join(" ")));
        }
        o.push_str("];\n");
    }
    Ok(o)
}

fn bloque(ind: &Indice) -> Result<Vec<u8>, String> {
    let primero = *ind.entradas.keys().next().unwrap_or(&0);
    let ultimo = *ind.entradas.keys().next_back().unwrap_or(&0);
    if ultimo > u32::from(u16::MAX) {
        return Err("puntero fuera de u16".into());
    }
    let valor = |p: u32| ind.entradas.get(&p).copied();
    // (inicio, longitud, Some(serie) | None = literales)
    let mut tramos: Vec<(u32, u32, Option<u32>)> = Vec::new();
    let mut literales: Vec<u32> = Vec::new();
    let mut p = primero;
    while p <= ultimo {
        let mut q = p;
        let largo = match valor(p) {
            None => {
                while q < ultimo && valor(q + 1).is_none() {
                    q += 1;
                }
                q - p + 1
            }
            Some(c) => {
                while q < ultimo && valor(q + 1) == Some(c + (q + 1 - p)) {
                    q += 1;
                }
                q - p + 1
            }
        };
        if largo as usize >= TRAMO_MINIMO {
            if let Some(c) = valor(p) {
                tramos.push((p, largo, Some(c)));
            }
        } else {
            let pegado = matches!(tramos.last(), Some(&(i, l, None)) if i + l == p);
            if !pegado {
                tramos.push((p, 0, None));
            }
            if let Some(t) = tramos.last_mut() {
                t.1 += largo;
            }
            for x in p..=q {
                literales.push(valor(x).unwrap_or(0));
            }
        }
        p = q + 1;
    }
    // Los literales son `u16`; los del plano 2 (Big5) llevan un bit aparte.
    if literales.iter().any(|&c| c > 0xFFFF && c >> 16 != 2) {
        return Err("literal fuera de los planos 0 y 2".into());
    }
    let planos = literales.iter().any(|&c| c > 0xFFFF);
    let mut b = Vec::new();
    b.extend_from_slice(&u16::try_from(tramos.len()).map_err(|_| "demasiados tramos")?.to_le_bytes());
    b.extend_from_slice(&u16::try_from(literales.len()).map_err(|_| "demasiados literales")?.to_le_bytes());
    b.push(u8::from(planos));
    b.push(0);
    let mut lit = 0u32;
    for &(i, l, serie) in &tramos {
        b.extend_from_slice(&(i as u16).to_le_bytes());
        b.extend_from_slice(&(l as u16).to_le_bytes());
        let v = match serie {
            Some(c) => c,
            None => {
                let v = 0x8000_0000 | lit;
                lit += l;
                v
            }
        };
        b.extend_from_slice(&v.to_le_bytes());
    }
    for &c in &literales {
        b.extend_from_slice(&((c & 0xFFFF) as u16).to_le_bytes());
    }
    if planos {
        let mut bits = vec![0u8; literales.len().div_ceil(8)];
        for (i, &c) in literales.iter().enumerate() {
            if c > 0xFFFF {
                bits[i / 8] |= 1 << (i % 8);
            }
        }
        b.extend_from_slice(&bits);
    }
    Ok(b)
}

fn generar_indices(carpeta: &Path) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut b = b"RSMIDX01".to_vec();
    b.extend_from_slice(&(MULTIBYTE.len() as u16).to_le_bytes());
    let mut cabeceras = Vec::new();
    for n in MULTIBYTE {
        let ind = leer_indice(carpeta, n)?;
        let blq = bloque(&ind).map_err(|e| format!("{n}: {e}"))?;
        b.extend_from_slice(&(blq.len() as u32).to_le_bytes());
        b.extend_from_slice(&blq);
        cabeceras.push(ind.cabecera);
    }
    let rangos = leer_indice(carpeta, "gb18030-ranges")?;
    b.extend_from_slice(&(rangos.entradas.len() as u16).to_le_bytes());
    for (p, c) in &rangos.entradas {
        b.extend_from_slice(&p.to_le_bytes());
        b.extend_from_slice(&c.to_le_bytes());
    }
    cabeceras.push(rangos.cabecera);
    Ok((b, cabeceras))
}

/// Genera (o con `comprobar`, compara) los datos de `rsm-encoding`.
pub fn ejecutar(raiz: &Path, carpeta: Option<&String>, comprobar: bool) -> bool {
    let Some(carpeta) = carpeta.filter(|c| !c.starts_with("--")) else {
        eprintln!("uso: cargo x codificaciones <carpeta con encodings.json e index-*.txt> [--comprobar]");
        return false;
    };
    let carpeta = Path::new(carpeta);
    let r = generar_indices(carpeta).and_then(|(bin, cab)| Ok((bin, generar_tablas(carpeta, &cab)?)));
    let (bin, tablas) = match r {
        Ok(x) => x,
        Err(e) => {
            eprintln!("codificaciones: {e}");
            return false;
        }
    };
    let archivos: [(&str, &[u8]); 2] = [(INDICES, &bin), (TABLAS, tablas.as_bytes())];
    let mut ok = true;
    for (ruta, datos) in archivos {
        let destino = raiz.join(ruta);
        if comprobar {
            let actual = std::fs::read(&destino).unwrap_or_default();
            if actual != datos {
                eprintln!("{ruta}: no coincide con lo generado a partir de {}", carpeta.display());
                ok = false;
            } else {
                println!("{ruta}: coincide ({} bytes)", datos.len());
            }
        } else if let Err(e) = std::fs::write(&destino, datos) {
            eprintln!("{ruta}: {e}");
            ok = false;
        } else {
            println!("{ruta}: {} bytes", datos.len());
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indice(pares: &[(u32, u32)]) -> Indice {
        Indice { entradas: pares.iter().copied().collect(), cabecera: String::new() }
    }

    #[test]
    fn tramos_y_literales() {
        // Serie de 10 consecutivos, hueco largo y dos literales con un hueco corto entre ellos.
        let mut p: Vec<(u32, u32)> = (0..10).map(|i| (i, 0x4E00 + i)).collect();
        p.push((30, 0x20001));
        p.push((32, 0x3000));
        let b = bloque(&indice(&p)).unwrap();
        assert_eq!(u16::from_le_bytes([b[0], b[1]]), 2, "una serie y un tramo de literales");
        assert_eq!(u16::from_le_bytes([b[2], b[3]]), 3, "literales con el hueco corto");
        assert_eq!(b[4], 1, "hay un plano 2");
        // Serie: inicio 0, longitud 10, valor 0x4E00.
        assert_eq!(&b[6..14], &[0, 0, 10, 0, 0x00, 0x4E, 0, 0]);
        // Literales: inicio 30, longitud 3, primer literal 0.
        assert_eq!(&b[14..22], &[30, 0, 3, 0, 0, 0, 0, 0x80]);
        assert_eq!(&b[22..28], &[0x01, 0x00, 0, 0, 0x00, 0x30]);
        assert_eq!(b[28], 0b001);
    }

    #[test]
    fn rechaza_planos_raros() {
        assert!(bloque(&indice(&[(0, 0x10000)])).is_err());
        // Una serie lleva el punto de codigo entero.
        let serie: Vec<(u32, u32)> = (0..10).map(|i| (i, 0x10000 + i)).collect();
        assert!(bloque(&indice(&serie)).is_ok());
    }
}
