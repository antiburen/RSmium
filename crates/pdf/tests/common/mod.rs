//! Utilidades de las pruebas: un escritor de PDF minimo (los documentos de prueba se generan aqui,
//! no se guardan en el repositorio), un generador pseudoaleatorio fijo y el corpus externo.
#![allow(dead_code)]

pub mod enc;
pub mod fonts;
pub mod raster;
pub mod walk;

use std::path::PathBuf;

/// Escribe un PDF con tabla xref clasica. Los objetos se numeran a mano para poder construir
/// tambien documentos rotos a proposito.
pub struct PdfWriter {
    pub buf: Vec<u8>,
    offsets: Vec<(u32, usize)>,
}

impl PdfWriter {
    pub fn new(version: &str) -> PdfWriter {
        let mut buf = format!("%PDF-{version}\n").into_bytes();
        // Comentario binario, como recomienda 7.5.2.
        buf.extend_from_slice(b"%\xe2\xe3\xcf\xd3\n");
        PdfWriter { buf, offsets: Vec::new() }
    }

    /// `num 0 obj <cuerpo> endobj`.
    pub fn obj(&mut self, num: u32, body: &str) -> &mut Self {
        self.offsets.push((num, self.buf.len()));
        self.buf.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
        self
    }

    /// Objeto stream con `/Length` exacto; `extra` va dentro del diccionario.
    pub fn stream(&mut self, num: u32, extra: &str, data: &[u8]) -> &mut Self {
        self.offsets.push((num, self.buf.len()));
        self.buf.extend_from_slice(format!("{num} 0 obj\n<< /Length {} {extra} >>\nstream\n", data.len()).as_bytes());
        self.buf.extend_from_slice(data);
        self.buf.extend_from_slice(b"\nendstream\nendobj\n");
        self
    }

    /// Objeto `num` escrito tal cual (con su `obj` y `endobj`).
    pub fn raw(&mut self, num: u32, bytes: &[u8]) -> &mut Self {
        self.offsets.push((num, self.buf.len()));
        self.buf.extend_from_slice(bytes);
        self
    }

    /// Tabla xref, trailer y `startxref`. `trailer` es el contenido extra del diccionario.
    pub fn finish(&mut self, trailer: &str) -> Vec<u8> {
        let size = self.offsets.iter().map(|&(n, _)| n).max().unwrap_or(0) + 1;
        let xref = self.buf.len();
        let mut t = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for n in 1..size {
            match self.offsets.iter().find(|&&(m, _)| m == n) {
                Some(&(_, off)) => t.push_str(&format!("{off:010} 00000 n \n")),
                None => t.push_str("0000000000 00000 f \n"),
            }
        }
        t.push_str(&format!("trailer\n<< /Size {size} {trailer} >>\nstartxref\n{xref}\n%%EOF\n"));
        self.buf.extend_from_slice(t.as_bytes());
        std::mem::take(&mut self.buf)
    }
}

impl PdfWriter {
    /// Object stream `num` con los objetos dados (sin `obj`/`endobj`), comprimido con Flate.
    pub fn objstm(&mut self, num: u32, objs: &[(u32, &str)]) -> &mut Self {
        let mut head = String::new();
        let mut body = String::new();
        for (n, o) in objs {
            head.push_str(&format!("{n} {} ", body.len()));
            body.push_str(o);
            body.push('\n');
        }
        let data = format!("{head}{body}");
        let z = rsm_codec::deflate::zlib_compress(data.as_bytes());
        self.stream(num, &format!("/Type /ObjStm /N {} /First {} /Filter /FlateDecode", objs.len(), head.len()), &z)
    }

    /// Termina con un stream de xref (objeto `num`) en vez de tabla. `compressed` dice que objetos
    /// estan en que object stream: (objeto, stream, indice).
    pub fn finish_xref_stream(&mut self, num: u32, compressed: &[(u32, u32, u32)], trailer: &str) -> Vec<u8> {
        let size = self.offsets.iter().map(|&(n, _)| n).chain(compressed.iter().map(|c| c.0)).chain([num]).max().unwrap_or(0) + 1;
        let xref = self.buf.len();
        let mut rows = Vec::new();
        for n in 0..size {
            if n == num {
                rows.extend_from_slice(&[1]);
                rows.extend_from_slice(&(xref as u32).to_be_bytes());
                rows.push(0);
            } else if let Some(&(_, off)) = self.offsets.iter().find(|&&(m, _)| m == n) {
                rows.push(1);
                rows.extend_from_slice(&(off as u32).to_be_bytes());
                rows.push(0);
            } else if let Some(&(_, st, ix)) = compressed.iter().find(|c| c.0 == n) {
                rows.push(2);
                rows.extend_from_slice(&st.to_be_bytes());
                rows.push(ix as u8);
            } else {
                rows.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            }
        }
        let z = rsm_codec::deflate::zlib_compress(&rows);
        self.buf.extend_from_slice(
            format!("{num} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 1] /Filter /FlateDecode /Length {} {trailer} >>\nstream\n", z.len()).as_bytes(),
        );
        self.buf.extend_from_slice(&z);
        self.buf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        std::mem::take(&mut self.buf)
    }
}

/// Documento sencillo de `pages` paginas con un stream de contenido por pagina.
pub fn simple_pdf(pages: u32) -> Vec<u8> {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
    w.obj(2, &format!("<< /Type /Pages /Kids [{}] /Count {pages} /MediaBox [0 0 612 792] >>", kids.join(" ")));
    for i in 0..pages {
        let p = 3 + 2 * i;
        w.obj(p, &format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R >>", p + 1));
        let content = format!("BT /F1 12 Tf 72 720 Td (Pagina {}) Tj ET 0 0 1 rg 10 10 100 50 re f", i + 1);
        w.stream(p + 1, "", content.as_bytes());
    }
    w.finish("/Root 1 0 R")
}

/// Generador fijo (xorshift) para que el fuzz sea reproducible.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Mutaciones de un documento: bits, bytes, cortes, duplicados y numeros cambiados.
pub fn mutate(rng: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut m = data.to_vec();
    if m.is_empty() {
        return m;
    }
    match rng.next() % 6 {
        0 | 1 => {
            for _ in 0..1 + rng.next() % 4 {
                let p = rng.next() as usize % m.len();
                m[p] ^= 1 << (rng.next() % 8);
            }
        }
        2 => m.truncate(rng.next() as usize % m.len()),
        3 => {
            let p = rng.next() as usize % m.len();
            m[p] = b"()<>[]{}/%0123456789 \nRobjstream"[rng.next() as usize % 32];
        }
        4 => {
            // Trozo duplicado en otro sitio.
            let a = rng.next() as usize % m.len();
            let len = (rng.next() as usize % 64).min(m.len() - a);
            let chunk = m[a..a + len].to_vec();
            let p = rng.next() as usize % m.len();
            m.splice(p..p, chunk);
        }
        _ => {
            // Un numero cualquiera pasa a ser enorme o negativo.
            let digits: Vec<usize> = (0..m.len()).filter(|&i| m[i].is_ascii_digit()).collect();
            if let Some(&p) = digits.get(rng.next() as usize % digits.len().max(1)) {
                let big: &[u8] = if rng.next().is_multiple_of(2) { b"99999999999" } else { b"-1" };
                m.splice(p..p + 1, big.iter().copied());
            }
        }
    }
    m
}

/// Carpeta del corpus externo de pdf.js (`test/pdfs`, ver `pruebas/suites.txt`), si se dio.
pub fn corpus_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var_os("RSM_PDFJS_DIR")?).join("test").join("pdfs");
    d.is_dir().then_some(d)
}

/// Los PDF del corpus, ordenados.
pub fn corpus_files() -> Vec<PathBuf> {
    let Some(d) = corpus_dir() else { return Vec::new() };
    let mut v: Vec<PathBuf> = std::fs::read_dir(d)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf"))).collect())
        .unwrap_or_default();
    v.sort();
    v
}
