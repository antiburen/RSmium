//! Codificador JPEG baseline (Huffman con las tablas estandar del anexo K, YCbCr 4:2:0, JFIF) para
//! `toDataURL('image/jpeg')` y `toBlob` del lienzo. Como Chrome: la calidad va de 0 a 1 (0,92 por
//! defecto) con la escala de tablas de IJG, y los pixeles transparentes se mezclan sobre negro.

use crate::Error;
use crate::jpeg::ZZ;
use crate::png_enc::PixelFormat;

/// Calidad de `toDataURL` y `toBlob` si el script no da una valida (la de Chrome).
pub const DEFAULT_JPEG_QUALITY: f64 = 0.92;

const LUMA_Q: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109,
    103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const CHROMA_Q: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

// Tablas de Huffman del anexo K.3: cuantos codigos hay de cada longitud (1 a 16) y sus valores.
const DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_LUMA_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42,
    0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35,
    0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67,
    0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98,
    0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
    0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4,
    0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];
const AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const AC_CHROMA_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1,
    0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a,
    0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66,
    0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4,
    0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];

/// Codigos de una tabla de Huffman: (codigo, longitud) por simbolo.
struct Codes([(u16, u8); 256]);

impl Codes {
    fn new(bits: &[u8; 16], vals: &[u8]) -> Codes {
        let mut out = [(0u16, 0u8); 256];
        let (mut code, mut k) = (0u16, 0usize);
        for (len, &n) in bits.iter().enumerate() {
            for _ in 0..n {
                out[vals[k] as usize] = (code, len as u8 + 1);
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Codes(out)
    }
}

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    fn put(&mut self, code: u32, len: u32) {
        self.acc = (self.acc << len) | (code & ((1 << len) - 1));
        self.n += len;
        while self.n >= 8 {
            self.n -= 8;
            let b = (self.acc >> self.n) as u8;
            self.out.push(b);
            if b == 0xff {
                self.out.push(0);
            }
        }
        self.acc &= (1 << self.n) - 1;
    }
    fn flush(&mut self) {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put((1 << pad) - 1, pad);
        }
    }
}

/// Tabla de cuantizacion de IJG para la calidad `q` (1 a 100), en orden natural.
fn scaled(base: &[u8; 64], q: u32) -> [u16; 64] {
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    base.map(|b| ((b as u32 * scale + 50) / 100).clamp(1, 255) as u16)
}

/// Cosenos de la DCT: `c[u][x] = a(u) cos((2x+1) u pi / 16) / 2`.
fn cosines() -> [[f32; 8]; 8] {
    let mut c = [[0f32; 8]; 8];
    for (u, row) in c.iter_mut().enumerate() {
        let a = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
        for (x, v) in row.iter_mut().enumerate() {
            *v = a * ((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI / 16.0).cos() / 2.0;
        }
    }
    c
}

struct Encoder {
    bits: Bits,
    cos: [[f32; 8]; 8],
    /// Divisores por coeficiente en orden natural.
    q: [[f32; 64]; 2],
    dc: [Codes; 2],
    ac: [Codes; 2],
}

impl Encoder {
    /// Transforma, cuantiza y escribe un bloque (muestras de 0 a 255) de la tabla `t`.
    fn block(&mut self, px: &[f32; 64], t: usize, pred: &mut i32) {
        let c = &self.cos;
        let mut tmp = [0f32; 64];
        for y in 0..8 {
            for u in 0..8 {
                tmp[y * 8 + u] = (0..8).map(|x| c[u][x] * (px[y * 8 + x] - 128.0)).sum();
            }
        }
        let mut coef = [0i32; 64];
        for v in 0..8 {
            for u in 0..8 {
                let s: f32 = (0..8).map(|y| c[v][y] * tmp[y * 8 + u]).sum();
                coef[v * 8 + u] = (s / self.q[t][v * 8 + u]).round() as i32;
            }
        }
        let diff = coef[0] - *pred;
        *pred = coef[0];
        let (n, v) = magnitude(diff);
        let (code, len) = self.dc[t].0[n as usize];
        self.bits.put(code as u32, len as u32);
        self.bits.put(v, n);
        let mut run = 0;
        for k in 1..64 {
            let a = coef[ZZ[k] as usize];
            if a == 0 {
                run += 1;
                continue;
            }
            while run > 15 {
                let (code, len) = self.ac[t].0[0xf0];
                self.bits.put(code as u32, len as u32);
                run -= 16;
            }
            let (n, v) = magnitude(a);
            let (code, len) = self.ac[t].0[(run << 4 | n) as usize];
            self.bits.put(code as u32, len as u32);
            self.bits.put(v, n);
            run = 0;
        }
        if run > 0 {
            let (code, len) = self.ac[t].0[0];
            self.bits.put(code as u32, len as u32);
        }
    }
}

/// Categoria de un coeficiente y sus bits (complemento a uno si es negativo).
fn magnitude(a: i32) -> (u32, u32) {
    let n = 32 - a.unsigned_abs().leading_zeros();
    let v = if a < 0 { (a - 1) as u32 } else { a as u32 };
    (n, v & ((1u32 << n) - 1))
}

fn segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
}

/// Codifica `rgba` (`width * height * 4` bytes) como JPEG con calidad `quality` (0 a 1). El
/// alfa se mezcla sobre negro.
pub fn encode_jpeg(width: u32, height: u32, rgba: &[u8], format: PixelFormat, quality: f64) -> Result<Vec<u8>, Error> {
    if width == 0 || height == 0 || width > 0xffff || height > 0xffff {
        return Err(Error::Corrupt("dimensiones"));
    }
    let (w, h) = (width as usize, height as usize);
    if w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(rgba.len()) {
        return Err(Error::Corrupt("tamano del buffer"));
    }
    let q = if quality.is_finite() { (quality.clamp(0.0, 1.0) * 100.0).round() as u32 } else { 92 }.max(1);
    let (ql, qc) = (scaled(&LUMA_Q, q), scaled(&CHROMA_Q, q));
    // La DCT de `cosines` es la del estandar (factor 1/4): se divide directamente por la tabla.
    let div = |t: &[u16; 64]| t.map(|v| v as f32);
    let mut e = Encoder {
        bits: Bits { out: Vec::with_capacity(w * h / 4 + 1024), acc: 0, n: 0 },
        cos: cosines(),
        q: [div(&ql), div(&qc)],
        dc: [Codes::new(&DC_LUMA_BITS, &DC_VALS), Codes::new(&DC_CHROMA_BITS, &DC_VALS)],
        ac: [Codes::new(&AC_LUMA_BITS, &AC_LUMA_VALS), Codes::new(&AC_CHROMA_BITS, &AC_CHROMA_VALS)],
    };

    // Cabeceras: SOI, JFIF, tablas, marco y barrido.
    let mut out = vec![0xff, 0xd8];
    segment(&mut out, 0xe0, &[b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0]);
    for (id, t) in [(0u8, &ql), (1, &qc)] {
        let mut b = vec![id];
        b.extend((0..64).map(|k| t[ZZ[k] as usize] as u8));
        segment(&mut out, 0xdb, &b);
    }
    let mut sof = vec![8];
    sof.extend_from_slice(&(height as u16).to_be_bytes());
    sof.extend_from_slice(&(width as u16).to_be_bytes());
    sof.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    segment(&mut out, 0xc0, &sof);
    for (class_id, bits, vals) in [
        (0x00u8, &DC_LUMA_BITS, &DC_VALS[..]),
        (0x10, &AC_LUMA_BITS, &AC_LUMA_VALS[..]),
        (0x01, &DC_CHROMA_BITS, &DC_VALS[..]),
        (0x11, &AC_CHROMA_BITS, &AC_CHROMA_VALS[..]),
    ] {
        let mut b = vec![class_id];
        b.extend_from_slice(bits);
        b.extend_from_slice(vals);
        segment(&mut out, 0xc4, &b);
    }
    segment(&mut out, 0xda, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);

    // Pixel (x, y) con los bordes repetidos, mezclado sobre negro, en YCbCr.
    let ycc = |x: usize, y: usize| -> [f32; 3] {
        let i = (y.min(h - 1) * w + x.min(w - 1)) * 4;
        let (a, p) = (rgba[i + 3] as f32, &rgba[i..i + 3]);
        let k = if format == PixelFormat::Premultiplied { 1.0 } else { a / 255.0 };
        let (r, g, b) = (p[0] as f32 * k, p[1] as f32 * k, p[2] as f32 * k);
        [0.299 * r + 0.587 * g + 0.114 * b, 128.0 - 0.168_735_9 * r - 0.331_264_1 * g + 0.5 * b, 128.0 + 0.5 * r - 0.418_687_6 * g - 0.081_312_4 * b]
    };
    let mut pred = [0i32; 3];
    let mut blk = [[0f32; 64]; 6];
    for my in (0..h).step_by(16) {
        for mx in (0..w).step_by(16) {
            let mut cb = [0f32; 64];
            let mut cr = [0f32; 64];
            for y in 0..16 {
                for x in 0..16 {
                    let [l, b, r] = ycc(mx + x, my + y);
                    blk[(y / 8) * 2 + x / 8][(y % 8) * 8 + x % 8] = l;
                    let j = (y / 2) * 8 + x / 2;
                    cb[j] += b / 4.0;
                    cr[j] += r / 4.0;
                }
            }
            blk[4] = cb;
            blk[5] = cr;
            for (k, b) in blk.iter().enumerate() {
                let (t, p) = match k {
                    0..4 => (0, 0),
                    4 => (1, 1),
                    _ => (1, 2),
                };
                e.block(b, t, &mut pred[p]);
            }
        }
    }
    e.bits.flush();
    out.extend_from_slice(&e.bits.out);
    out.extend_from_slice(&[0xff, 0xd9]);
    Ok(out)
}
