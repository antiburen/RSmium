//! Flujos HEVC sinteticos (conjuntos de parametros y cabeceras de corte escritos aqui bit a
//! bit) para comprobar POC, referencias, superficies y orden de salida; y entradas mutadas.

use super::*;

/// Escritor de bits con Exp-Golomb, para construir RBSP.
#[derive(Default)]
struct BW {
    bytes: Vec<u8>,
    bit: u32,
}

impl BW {
    fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.bit.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (v >> i) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.bit % 8);
            }
            self.bit += 1;
        }
    }
    fn ue(&mut self, v: u32) {
        let x = v + 1;
        let n = 32 - x.leading_zeros();
        self.put(0, n - 1);
        self.put(x, n);
    }
    fn se(&mut self, v: i32) {
        self.ue(if v > 0 { (2 * v - 1) as u32 } else { (-2 * v) as u32 });
    }
    /// Bit de parada y relleno; prevencion de emulacion; cabecera de NAL y codigo de inicio.
    fn nal(mut self, kind: u8) -> Vec<u8> {
        self.put(1, 1);
        while !self.bit.is_multiple_of(8) {
            self.put(0, 1);
        }
        let mut out = vec![0, 0, 0, 1, kind << 1, 1];
        let mut zeros = 0;
        for b in self.bytes {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            out.push(b);
        }
        out
    }
}

fn sps(reorder: u32, dpb: u32) -> Vec<u8> {
    sps_with(reorder, dpb, 1)
}

fn sps_with(reorder: u32, dpb: u32, chroma: u32) -> Vec<u8> {
    sps_vui(reorder, dpb, chroma, None)
}

/// Con `vui`, una VUI que escribe ella (despues de su bandera; sin extensiones detras si no las
/// escribe).
fn sps_vui(reorder: u32, dpb: u32, chroma: u32, vui: Option<&dyn Fn(&mut BW)>) -> Vec<u8> {
    let mut w = BW::default();
    w.put(0, 4);
    w.put(0, 3);
    w.put(1, 1);
    w.put(0, 2);
    w.put(0, 1);
    w.put(1, 5);
    w.put(0x6000_0000, 32);
    w.put(0b1001, 4);
    w.put(0, 32);
    w.put(0, 11);
    w.put(0, 1);
    w.put(93, 8);
    w.ue(0);
    w.ue(chroma);
    if chroma == 3 {
        w.put(0, 1);
    }
    w.ue(64);
    w.ue(64);
    w.put(0, 1);
    w.ue(0);
    w.ue(0);
    w.ue(4);
    w.put(1, 1);
    w.ue(dpb);
    w.ue(reorder);
    w.ue(0);
    w.ue(0);
    w.ue(3);
    w.ue(0);
    w.ue(3);
    w.ue(1);
    w.ue(1);
    w.put(0, 1);
    w.put(1, 1);
    w.put(1, 1);
    w.put(0, 1);
    w.ue(0);
    w.put(0, 1);
    w.put(1, 1);
    w.put(1, 1);
    match vui {
        Some(f) => {
            w.put(1, 1);
            f(&mut w);
        }
        None => {
            w.put(0, 1); // vui
            w.put(0, 1); // extensiones
        }
    }
    w.nal(33)
}

fn pps() -> Vec<u8> {
    let mut w = BW::default();
    w.ue(0);
    w.ue(0);
    w.put(0, 1);
    w.put(0, 1);
    w.put(0, 3);
    w.put(0, 1);
    w.put(0, 1);
    w.ue(0);
    w.ue(0);
    w.se(0);
    w.put(0, 3);
    w.se(0);
    w.se(0);
    w.put(0, 6);
    w.put(1, 1);
    w.put(0, 1);
    w.put(0, 1);
    w.put(0, 1);
    w.ue(0);
    w.put(0, 2);
    w.nal(34)
}

/// Corte: tipo de NAL, tipo de corte, bits bajos del POC y conjunto corto en la cabecera
/// (deltas negativas y positivas, todas usadas).
fn slice(kind: u8, slice_type: u32, lsb: u32, neg: &[i32], pos: &[i32]) -> Vec<u8> {
    let mut w = BW::default();
    w.put(1, 1);
    if (16..=23).contains(&kind) {
        w.put(0, 1);
    }
    w.ue(0);
    w.ue(slice_type);
    if kind != 19 && kind != 20 {
        w.put(lsb, 8);
        w.put(0, 1);
        w.ue(neg.len() as u32);
        w.ue(pos.len() as u32);
        let mut prev = 0;
        for d in neg {
            w.ue((prev - d - 1) as u32);
            w.put(1, 1);
            prev = *d;
        }
        prev = 0;
        for d in pos {
            w.ue((d - prev - 1) as u32);
            w.put(1, 1);
            prev = *d;
        }
    }
    w.put(0xABCD, 16); // datos del corte (al hardware le dan igual aqui)
    w.nal(kind)
}

fn au(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

fn outputs(ev: &[Event]) -> Vec<i64> {
    ev.iter().filter_map(|e| if let Event::Output { time, .. } = e { Some(*time) } else { None }).collect()
}

#[test]
fn decodes_in_order_and_outputs_by_poc() {
    let mut d = Decoder::new();
    let mut out = Vec::new();
    // Orden de decodificacion con imagenes B: 0 (IDR), 4 (P), 2 (B), 1, 3, 8 (P), 6 (B), 5, 7.
    let first = au(&[sps(2, 4), pps(), slice(19, 2, 0, &[], &[])]);
    out.extend(d.feed(&first, 0, 1).unwrap());
    assert!(matches!(out[0], Event::Configure { width: 64, height: 64, ten_bit: false, surfaces: 8 }));
    let gop: [(u32, &[i32], &[i32]); 8] = [
        (4, &[-4], &[]),
        (2, &[-2], &[2]),
        (1, &[-1], &[1, 3]),
        (3, &[-1, -3], &[1]),
        (8, &[-4], &[]),
        (6, &[-2], &[2]),
        (5, &[-1], &[1, 3]),
        (7, &[-1, -3], &[1]),
    ];
    for (lsb, neg, pos) in gop {
        let t = if neg.len() == 1 && pos.is_empty() { 1 } else { 0 };
        out.extend(d.feed(&slice(1, t, lsb, neg, pos), i64::from(lsb), 1).unwrap());
    }
    out.extend(d.drain());
    let decodes: Vec<&Job> = out.iter().filter_map(|e| if let Event::Decode(j) = e { Some(j) } else { None }).collect();
    assert_eq!(decodes.len(), 9);
    assert_eq!(outputs(&out), (0..9).collect::<Vec<i64>>(), "salida en orden de presentacion");
    // La B 2 (tercera decodificada) tiene dos referencias: POC 0 antes y POC 4 despues.
    let p = &decodes[2].pic_params;
    let refs = &p[124..139];
    let pocs: Vec<i32> = (0..15).map(|i| i32::from_le_bytes(p[140 + i * 4..144 + i * 4].try_into().unwrap())).collect();
    let used: Vec<i32> = refs.iter().enumerate().filter(|(_, r)| **r != 0xFF).map(|(i, _)| pocs[i]).collect();
    assert_eq!(used, vec![0, 4]);
    let before = p[200];
    let after = p[208];
    assert_eq!((pocs[before as usize], pocs[after as usize]), (0, 4));
    assert_eq!(p[201], 0xFF);
    // Ninguna superficie se reutiliza mientras alguien la necesita: siempre dentro del limite.
    assert!(decodes.iter().all(|j| j.slot < 8));
    assert!(decodes.iter().all(|j| j.pic_params.len() == dxva::PIC_PARAMS_LEN && j.bitstream.len().is_multiple_of(128)));
}

#[test]
fn starts_only_at_an_irap_and_skips_rasl() {
    let mut d = Decoder::new();
    // Sin IRAP no hay nada que hacer.
    let ev = d.feed(&au(&[sps(0, 1), pps(), slice(1, 1, 1, &[-1], &[])]), 0, 1).unwrap();
    assert!(!ev.iter().any(|e| matches!(e, Event::Decode(_))));
    // CRA al empezar: sus RASL (tipo 8) no se decodifican.
    let ev = d.feed(&slice(21, 2, 8, &[], &[]), 8, 1).unwrap();
    assert!(ev.iter().any(|e| matches!(e, Event::Decode(_))));
    let ev = d.feed(&slice(8, 0, 7, &[-1], &[1]), 7, 1).unwrap();
    assert!(!ev.iter().any(|e| matches!(e, Event::Decode(_))));
    // Tras un salto se espera a la siguiente IRAP.
    d.flush();
    let ev = d.feed(&slice(1, 1, 9, &[-1], &[]), 9, 1).unwrap();
    assert!(ev.is_empty());
}

#[test]
fn unsupported_formats_are_errors() {
    let mut d = Decoder::new();
    // SPS de 4:4:4: se acepta al leer pero no se decodifica.
    let s = sps_with(0, 1, 3);
    let r = d.feed(&au(&[s, pps(), slice(19, 2, 0, &[], &[])]), 0, 1);
    assert_eq!(r, Err(Error::Unsupported("solo 4:2:0")));
}

/// La matriz y el rango de la VUI llegan con cada imagen; sin VUI, o con una VUI cortada, el
/// color de siempre (y el SPS sigue valiendo).
#[test]
fn vui_color_reaches_the_outputs() {
    // Relacion de aspecto propia (255 y su tamano), sobrebarrido, senal: formato, rango completo
    // y descripcion de color (primarios, transferencia y matriz 9, BT.2020).
    let full = |w: &mut BW| {
        w.put(1, 1);
        w.put(255, 8);
        w.put(4, 16);
        w.put(3, 16);
        w.put(1, 1);
        w.put(0, 1);
        w.put(1, 1);
        w.put(5, 3);
        w.put(1, 1);
        w.put(1, 1);
        w.put(9, 8);
        w.put(16, 8);
        w.put(9, 8);
        w.put(0, 1); // sin informacion de cuadro ni HRD... el resto de la VUI no se lee
    };
    let color = |nal: Vec<u8>| ps::parse_sps(&bits::rbsp(&nal[4..], MAX_PS_RBSP)).map(|s| s.color);
    let bt2020 = VuiColor { matrix_coeffs: Some(9), full_range: true };
    assert_eq!(color(sps_vui(0, 1, 1, Some(&full))), Some(bt2020));
    // Solo la senal, sin descripcion de color: rango limitado y sin matriz.
    let signal = |w: &mut BW| {
        w.put(0, 1);
        w.put(0, 1);
        w.put(1, 1);
        w.put(5, 3);
        w.put(0, 1);
        w.put(0, 1);
    };
    assert_eq!(color(sps_vui(0, 1, 1, Some(&signal))), Some(VuiColor::default()));
    // Cortada a mitad de la relacion de aspecto: el SPS vale, con el color de siempre.
    let cut = |w: &mut BW| {
        w.put(1, 1);
        w.put(255, 8);
    };
    assert_eq!(color(sps_vui(0, 1, 1, Some(&cut))), Some(VuiColor::default()));
    // Cada imagen sale con el color de su SPS.
    let mut d = Decoder::new();
    let mut ev = d.feed(&au(&[sps_vui(0, 1, 1, Some(&full)), pps(), slice(19, 2, 0, &[], &[])]), 0, 1).unwrap();
    ev.extend(d.drain());
    let colors: Vec<VuiColor> = ev.iter().filter_map(|e| if let Event::Output { color, .. } = e { Some(*color) } else { None }).collect();
    assert_eq!(colors, vec![bt2020]);
}

/// La matriz que se compone: la de la VUI si se sabe componer; si no, por la altura.
#[test]
fn vui_matrix_mapping() {
    let m = |c: Option<u8>, h| VuiColor { matrix_coeffs: c, full_range: false }.matrix(h);
    assert_eq!(
        [m(Some(1), 480), m(Some(7), 480), m(Some(5), 1080), m(Some(6), 1080), m(Some(4), 1080), m(Some(9), 480), m(Some(10), 480)],
        [1, 1, 0, 0, 0, 2, 2]
    );
    // Sin especificar (2), GBR (0), YCgCo (8) o reservado: BT.709 desde 720 lineas, BT.601 por debajo.
    for c in [None, Some(0), Some(2), Some(8), Some(200)] {
        assert_eq!((m(c, 720), m(c, 719)), (1, 0), "{c:?}");
    }
}

/// Generador pseudoaleatorio con semilla fija.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn mutated_and_random_input_never_panics() {
    let mut stream = vec![au(&[sps(2, 4), pps(), slice(19, 2, 0, &[], &[])])];
    let gop: [(u32, &[i32], &[i32]); 4] = [(4, &[-4], &[]), (2, &[-2], &[2]), (1, &[-1], &[1, 3]), (3, &[-1, -3], &[1])];
    for (lsb, neg, pos) in gop {
        stream.push(slice(1, 0, lsb, neg, pos));
    }
    let mut rng = Lcg(0x5EED);
    for round in 0..3000 {
        let mut d = Decoder::new();
        for (i, a) in stream.iter().enumerate() {
            let mut m = a.clone();
            let changes = 1 + (rng.next() % 6) as usize;
            for _ in 0..changes {
                let at = (rng.next() as usize) % m.len();
                match rng.next() % 4 {
                    0 => m[at] = rng.next() as u8,
                    1 => m[at] ^= 1 << (rng.next() % 8),
                    2 => m.truncate(at.max(1)),
                    _ => m.insert(at, rng.next() as u8),
                }
            }
            if let Ok(ev) = d.feed(&m, i as i64, 1) {
                let surfaces = d.surfaces().max(1);
                for e in ev {
                    if let Event::Decode(j) = &e {
                        assert!(j.slot < surfaces, "ronda {round}");
                        assert_eq!(j.pic_params.len(), dxva::PIC_PARAMS_LEN);
                    }
                }
            }
        }
        let _ = d.drain();
    }
    // Basura pura, de todos los tamanos.
    for n in 0..2000 {
        let len = (rng.next() % 512) as usize;
        let mut v: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if n % 2 == 0 && len > 4 {
            v[..4].copy_from_slice(&[0, 0, 0, 1]);
        }
        let mut d = Decoder::new();
        let _ = d.feed(&v, 0, 0);
        let _ = d.drain();
    }
}
