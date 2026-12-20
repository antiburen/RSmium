//! Pruebas de rsm-av1: piezas sueltas contra la especificacion, entradas hostiles y, si se
//! pide, los vectores de prueba externos de AV1.

use super::*;

/// MD5 (RFC 1321), para comparar con las sumas de los vectores de prueba.
fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4,
        11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn md5_of_known_strings() {
    assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(hex(&md5(b"The quick brown fox jumps over the lazy dog")), "9e107d9d372bb6826bd81d3542a419d6");
}

/// Primera unidad temporal de un archivo IVF.
fn ivf_first_frame(file: &[u8]) -> Option<&[u8]> {
    if file.len() < 32 || &file[..4] != b"DKIF" {
        return None;
    }
    let header = usize::from(u16::from_le_bytes([file[6], file[7]]));
    let size = u32::from_le_bytes(file.get(header..header + 4)?.try_into().ok()?) as usize;
    file.get(header + 12..header + 12 + size)
}

/// Salida i420 de los vectores: en monocromo, croma gris.
fn i420(f: &Frame) -> Vec<u8> {
    let mut out: Vec<u8> = f.y.iter().chain(f.u.iter()).chain(f.v.iter()).map(|&v| v as u8).collect();
    if f.mono {
        let (cw, ch) = f.chroma_size();
        out.resize(out.len() + 2 * (cw * ch) as usize, 0x80);
    }
    out
}

/// Vectores de AV1 (los de libaom, con su `.md5` por trama) en el directorio de
/// `RSM_AV1_VECTORES`. Se decodifica la primera trama de cada uno y se compara su suma.
#[test]
fn external_vectors() {
    let Some(dir) = std::env::var_os("RSM_AV1_VECTORES") else {
        return;
    };
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("directorio de vectores")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "ivf"))
        .collect();
    names.sort();
    let (mut ok, mut skipped, mut failed) = (0, 0, Vec::new());
    for path in names {
        let mut md5_path = path.clone().into_os_string();
        md5_path.push(".md5");
        let Ok(sums) = std::fs::read_to_string(&md5_path) else {
            continue;
        };
        let want = sums.split_whitespace().next().unwrap_or_default().to_string();
        let file = std::fs::read(&path).expect("vector");
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Some(tu) = ivf_first_frame(&file) else {
            failed.push(format!("{name}: IVF ilegible"));
            continue;
        };
        match decode_still(&[], tu, &Limits::default()) {
            Ok(f) => {
                let got = hex(&md5(&i420(&f)));
                if got == want {
                    ok += 1;
                } else {
                    failed.push(format!("{name}: md5 {got}, se esperaba {want}"));
                }
            }
            Err(Error::Unsupported(m)) => {
                skipped += 1;
                eprintln!("{name}: no soportado ({m})");
            }
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    eprintln!("vectores AV1: {ok} bien, {skipped} no soportados, {} mal", failed.len());
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Generador pseudoaleatorio de las pruebas (xorshift64*), con semilla fija.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bool(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

/// Escritor de bits para construir cabeceras.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn put(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> i) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
    }
    fn flag(&mut self, b: bool) {
        self.put(u64::from(b), 1);
    }
    fn su(&mut self, v: i64, n: u32) {
        self.put((v as u64) & ((1 << n) - 1), n);
    }
    /// `trailing_bits()` hasta el byte.
    fn trailing(&mut self) {
        self.put(1, 1);
        while !self.bits.is_multiple_of(8) {
            self.put(0, 1);
        }
    }
    fn align(&mut self) {
        while !self.bits.is_multiple_of(8) {
            self.put(0, 1);
        }
    }
}

fn obu(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![(kind << 3) | 0b010];
    let mut n = payload.len();
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
    out.extend_from_slice(payload);
    out
}

/// Parametros de una imagen sintetica: la cabecera es valida y las teselas, aleatorias.
#[derive(Clone)]
struct Synth {
    width: u32,
    height: u32,
    mono: bool,
    sb128: bool,
    filter_intra: bool,
    edge_filter: bool,
    cdef: bool,
    restoration: bool,
    film_grain: bool,
    screen_content: bool,
    disable_cdf_update: bool,
    base_q: u32,
    delta_q_y_dc: i64,
    segmentation: bool,
    delta_q_present: bool,
    delta_lf: bool,
    tx_select: bool,
    reduced_tx_set: bool,
    tiles_log2: (u32, u32),
}

impl Synth {
    fn random(r: &mut Rng) -> Synth {
        Synth {
            width: 1 + r.below(200) as u32,
            height: 1 + r.below(200) as u32,
            mono: r.below(4) == 0,
            sb128: r.bool(),
            filter_intra: r.bool(),
            edge_filter: r.bool(),
            cdef: r.bool(),
            restoration: r.bool(),
            film_grain: r.below(4) == 0,
            screen_content: r.bool(),
            disable_cdf_update: r.below(4) == 0,
            base_q: if r.below(6) == 0 { 0 } else { r.below(256) as u32 },
            delta_q_y_dc: if r.below(4) == 0 { r.below(30) as i64 - 15 } else { 0 },
            segmentation: r.below(3) == 0,
            delta_q_present: r.bool(),
            delta_lf: r.bool(),
            tx_select: r.bool(),
            reduced_tx_set: r.below(3) == 0,
            tiles_log2: (r.below(3) as u32, r.below(3) as u32),
        }
    }

    fn sequence_header(&self) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.put(0, 3); // seq_profile
        w.flag(true); // still_picture
        w.flag(true); // reduced_still_picture_header
        w.put(8, 5); // seq_level_idx
        w.put(15, 4);
        w.put(15, 4);
        w.put(u64::from(self.width - 1), 16);
        w.put(u64::from(self.height - 1), 16);
        w.flag(self.sb128);
        w.flag(self.filter_intra);
        w.flag(self.edge_filter);
        w.flag(false); // enable_superres
        w.flag(self.cdef);
        w.flag(self.restoration);
        w.flag(false); // high_bitdepth
        w.flag(self.mono);
        w.flag(false); // color_description_present_flag
        w.flag(true); // color_range
        if !self.mono {
            w.put(0, 2); // chroma_sample_position
            w.flag(true); // separate_uv_delta_q
        }
        w.flag(self.film_grain);
        w.trailing();
        w.bytes
    }

    /// Cabecera de trama y el numero de teselas y su tamano en bytes.
    fn frame_header(&self, r: &mut Rng) -> (BitWriter, usize, u32) {
        let mut w = BitWriter::default();
        let planes = if self.mono { 1 } else { 3 };
        w.flag(self.disable_cdf_update);
        w.flag(self.screen_content);
        if self.screen_content {
            w.flag(false); // force_integer_mv
        }
        w.flag(false); // render_and_frame_size_different
        if self.screen_content {
            w.flag(false); // allow_intrabc
        }
        // tile_info(): espaciado uniforme.
        let mi_cols = 2 * ((self.width as usize + 7) >> 3);
        let mi_rows = 2 * ((self.height as usize + 7) >> 3);
        let (sb_cols, sb_rows, sb_shift) =
            if self.sb128 { ((mi_cols + 31) >> 5, (mi_rows + 31) >> 5, 5) } else { ((mi_cols + 15) >> 4, (mi_rows + 15) >> 4, 4) };
        let log2 = |blk: usize, target: usize| {
            let mut k = 0;
            while (blk << k) < target {
                k += 1;
            }
            k
        };
        let max_cols = log2(1, sb_cols.min(64));
        let max_rows = log2(1, sb_rows.min(64));
        let _ = sb_shift;
        w.flag(true);
        let cols_log2 = self.tiles_log2.0.min(max_cols);
        for _ in 0..cols_log2 {
            w.flag(true);
        }
        if cols_log2 < max_cols {
            w.flag(false);
        }
        let rows_log2 = self.tiles_log2.1.min(max_rows);
        for _ in 0..rows_log2 {
            w.flag(true);
        }
        if rows_log2 < max_rows {
            w.flag(false);
        }
        let tw = (sb_cols + (1 << cols_log2) - 1) >> cols_log2;
        let th = (sb_rows + (1 << rows_log2) - 1) >> rows_log2;
        let tiles = sb_cols.div_ceil(tw) * sb_rows.div_ceil(th);
        let mut tile_bytes = 0;
        if cols_log2 + rows_log2 > 0 {
            w.put(0, cols_log2 + rows_log2); // context_update_tile_id
            tile_bytes = 1 + r.below(4) as u32;
            w.put(u64::from(tile_bytes - 1), 2);
        }
        // quantization_params()
        w.put(u64::from(self.base_q), 8);
        let delta = |w: &mut BitWriter, v: i64| {
            w.flag(v != 0);
            if v != 0 {
                w.su(v, 7);
            }
        };
        delta(&mut w, self.delta_q_y_dc);
        let mut chroma = [0i64; 4];
        if planes > 1 {
            let diff = r.bool();
            w.flag(diff);
            for i in 0..4 {
                if i < 2 || diff {
                    chroma[i] = if r.below(3) == 0 { r.below(20) as i64 - 10 } else { 0 };
                    delta(&mut w, chroma[i]);
                } else {
                    chroma[i] = chroma[i - 2];
                }
            }
        }
        w.flag(false); // using_qmatrix
        // segmentation_params()
        w.flag(self.segmentation);
        let mut alt_q = [None; 8];
        if self.segmentation {
            let bits = [8u32, 6, 6, 6, 6, 3, 0, 0];
            let signed = [true, true, true, true, true, false, false, false];
            for seg in alt_q.iter_mut() {
                for j in 0..8 {
                    let on = r.below(4) == 0;
                    w.flag(on);
                    if on {
                        let v = if signed[j] {
                            let m = 1i64 << bits[j];
                            let v = r.below(2 * m as u64) as i64 - m;
                            w.su(v, 1 + bits[j]);
                            v
                        } else {
                            let v = r.below(1 << bits[j]) as i64;
                            w.put(v as u64, bits[j]);
                            v
                        };
                        if j == 0 {
                            *seg = Some(v.clamp(-255, 255));
                        }
                    }
                }
            }
        }
        let mut delta_q_present = false;
        if self.base_q > 0 {
            delta_q_present = self.delta_q_present;
            w.flag(delta_q_present);
        }
        if delta_q_present {
            w.put(r.below(4), 2);
            w.flag(self.delta_lf);
            if self.delta_lf {
                w.put(r.below(4), 2);
                w.flag(r.bool());
            }
        }
        let lossless = alt_q.iter().all(|a| {
            let q = match a {
                Some(d) => (i64::from(self.base_q) + d).clamp(0, 255),
                None => i64::from(self.base_q),
            };
            q == 0 && self.delta_q_y_dc == 0 && chroma.iter().all(|&c| c == 0)
        });
        if !lossless {
            // loop_filter_params()
            let l0 = r.below(64);
            let l1 = r.below(64);
            w.put(l0, 6);
            w.put(l1, 6);
            if planes > 1 && (l0 != 0 || l1 != 0) {
                w.put(r.below(64), 6);
                w.put(r.below(64), 6);
            }
            w.put(r.below(8), 3);
            let delta_enabled = r.bool();
            w.flag(delta_enabled);
            if delta_enabled {
                let update = r.bool();
                w.flag(update);
                if update {
                    for _ in 0..10 {
                        let u = r.bool();
                        w.flag(u);
                        if u {
                            w.su(r.below(128) as i64 - 64, 7);
                        }
                    }
                }
            }
            if self.cdef {
                w.put(r.below(4), 2);
                let bits = r.below(4) as u32;
                w.put(u64::from(bits), 2);
                for _ in 0..(1 << bits) {
                    w.put(r.below(16), 4);
                    w.put(r.below(4), 2);
                    if planes > 1 {
                        w.put(r.below(16), 4);
                        w.put(r.below(4), 2);
                    }
                }
            }
            if self.restoration {
                let mut uses = false;
                let mut chroma_lr = false;
                for p in 0..planes {
                    let t = r.below(4);
                    w.put(t, 2);
                    if t != 0 {
                        uses = true;
                        chroma_lr |= p > 0;
                    }
                }
                if uses {
                    let shift = r.bool();
                    w.flag(shift);
                    if !self.sb128 && shift {
                        w.flag(r.bool());
                    }
                    if !self.mono && chroma_lr {
                        w.flag(r.bool());
                    }
                }
            }
            w.flag(self.tx_select);
        }
        w.flag(self.reduced_tx_set);
        if self.film_grain {
            let apply = r.bool();
            w.flag(apply);
            if apply {
                w.put(r.below(1 << 16), 16);
                let ny = r.below(15);
                w.put(ny, 4);
                for _ in 0..ny {
                    w.put(r.below(1 << 16), 16);
                }
                let cfl = if self.mono { false } else { r.bool() };
                if !self.mono {
                    w.flag(cfl);
                }
                let (mut ncb, mut ncr) = (0, 0);
                if !(self.mono || cfl || ny == 0) {
                    ncb = r.below(11);
                    w.put(ncb, 4);
                    for _ in 0..ncb {
                        w.put(r.below(1 << 16), 16);
                    }
                    ncr = r.below(11);
                    w.put(ncr, 4);
                    for _ in 0..ncr {
                        w.put(r.below(1 << 16), 16);
                    }
                }
                w.put(r.below(4), 2);
                let lag = r.below(4);
                w.put(lag, 2);
                let luma = 2 * lag * (lag + 1);
                let chroma_n = if ny > 0 { luma + 1 } else { luma };
                if ny > 0 {
                    for _ in 0..luma {
                        w.put(r.below(256), 8);
                    }
                }
                for n in [ncb, ncr] {
                    if cfl || n > 0 {
                        for _ in 0..chroma_n {
                            w.put(r.below(256), 8);
                        }
                    }
                }
                w.put(r.below(4), 2);
                w.put(r.below(4), 2);
                for n in [ncb, ncr] {
                    if n > 0 {
                        w.put(r.below(1 << 16), 16);
                        w.put(r.below(512), 9);
                        w.put(0, 1);
                    }
                }
                w.flag(r.bool());
                w.flag(r.bool());
            }
        }
        w.align();
        (w, tiles, tile_bytes)
    }

    /// Flujo completo con teselas de bytes aleatorios.
    fn stream(&self, r: &mut Rng) -> Vec<u8> {
        let (mut w, tiles, tile_bytes) = self.frame_header(r);
        if tiles > 1 {
            w.flag(false); // tile_start_and_end_present_flag
            w.align();
        }
        let mut payload = w.bytes;
        for t in 0..tiles {
            let big = r.below(4) == 0;
            let size = 1 + r.below(if big { 4000 } else { 300 }) as usize;
            if t + 1 < tiles {
                let s = (size - 1) as u64;
                for i in 0..tile_bytes {
                    payload.push((s >> (8 * i)) as u8);
                }
            }
            for _ in 0..size {
                payload.push(r.next() as u8);
            }
        }
        let mut out = obu(1, &self.sequence_header());
        out.extend(obu(6, &payload));
        out
    }
}

/// Teselas aleatorias tras cabeceras validas con todas las herramientas: sin panicos ni
/// lecturas fuera, y la salida tiene el tamano de la cabecera.
#[test]
fn random_tiles_decode_without_panics() {
    let mut r = Rng(0x1234_5678_9abc_def1);
    let mut decoded = 0;
    for _ in 0..400 {
        let s = Synth::random(&mut r);
        let data = s.stream(&mut r);
        match decode_still(&[], &data, &Limits::default()) {
            Ok(f) => {
                decoded += 1;
                assert_eq!((f.width, f.height), (s.width, s.height));
                assert_eq!(f.y.len(), (s.width * s.height) as usize);
                let (cw, ch) = f.chroma_size();
                let c = if s.mono { 0 } else { (cw * ch) as usize };
                assert_eq!((f.u.len(), f.v.len()), (c, c));
                assert!(f.y.iter().all(|&v| v < 256));
            }
            Err(Error::Truncated | Error::Corrupt(_)) => {}
            Err(e) => panic!("error inesperado: {e}"),
        }
    }
    // Casi siempre hay algo que pintar: el relleno a ceros completa las teselas cortas.
    assert!(decoded > 200, "solo {decoded} decodificadas");
}

#[test]
fn bit_reader_reads_spec_formats() {
    // f(3)=5, su(4)=-3, leb128 de 300 (0xAC 0x02), uvlc de 4 (00101).
    let mut w = BitWriter::default();
    w.put(5, 3);
    w.su(-3, 4);
    w.align();
    w.put(0xac, 8);
    w.put(0x02, 8);
    w.put(0b00101, 5);
    w.align();
    let mut r = bits::BitReader::new(&w.bytes);
    assert_eq!(r.f(3), Ok(5));
    assert_eq!(r.su(4), Ok(-3));
    r.byte_align();
    assert_eq!(r.leb128(), Ok(300));
    assert_eq!(r.uvlc(), Ok(4));
    r.byte_align();
    assert_eq!(r.bit(), Err(Error::Truncated));
    // leb128 de mas de 8 bytes no se acepta.
    let mut r = bits::BitReader::new(&[0xff; 9]);
    assert!(r.leb128().is_err());
}

#[test]
fn floor_and_ceil_log2() {
    assert_eq!((bits::floor_log2(1), bits::floor_log2(2), bits::floor_log2(3), bits::floor_log2(1 << 31)), (0, 1, 1, 31));
    assert_eq!((bits::ceil_log2(0), bits::ceil_log2(1), bits::ceil_log2(2), bits::ceil_log2(5)), (0, 0, 1, 3));
}

/// Cada simbolo adapta su CDF segun 8.2.6: sigue creciente, acaba en 32768 y cuenta hasta 32.
#[test]
fn symbol_adaptation_keeps_cdf_valid() {
    let mut r = Rng(7);
    let data: Vec<u8> = (0..512).map(|_| r.next() as u8).collect();
    let mut d = symbol::SymbolDecoder::new(&data, false).unwrap();
    let mut cdf = [4096u16, 8192, 16384, 24576, 32768, 0];
    for _ in 0..2000 {
        let s = d.symbol(&mut cdf);
        assert!(s < 5);
        assert!(cdf[..5].windows(2).all(|p| p[0] <= p[1]), "{cdf:?}");
        assert_eq!(cdf[4], 32768);
        assert!(cdf[5] <= 32);
    }
    // Con la actualizacion desactivada la CDF no cambia.
    let mut d = symbol::SymbolDecoder::new(&data, true).unwrap();
    let mut fixed = [4096u16, 8192, 16384, 24576, 32768, 0];
    for _ in 0..100 {
        d.symbol(&mut fixed);
    }
    assert_eq!(fixed, [4096, 8192, 16384, 24576, 32768, 0]);
}

/// Un bool con probabilidad 1/2 sobre bytes aleatorios sale mitad y mitad, y pasado el final
/// se nota la sobrelectura.
#[test]
fn symbol_bools_are_balanced_and_overread_is_seen() {
    let mut r = Rng(99);
    let data: Vec<u8> = (0..4096).map(|_| r.next() as u8).collect();
    let mut d = symbol::SymbolDecoder::new(&data, false).unwrap();
    let ones: u32 = (0..20000).map(|_| u32::from(d.bool())).sum();
    assert!((9000..11000).contains(&ones), "{ones}");
    let mut d = symbol::SymbolDecoder::new(&data[..4], false).unwrap();
    assert!(!d.overread());
    for _ in 0..200 {
        d.literal(8);
    }
    assert!(d.overread());
}

/// Una DCT con solo DC da un bloque plano en todos los tamanos.
#[test]
fn dct_of_dc_is_flat() {
    for tx in 0..consts::TX_SIZES_ALL {
        let w = 1usize << tables::TX_WIDTH_LOG2[tx];
        let h = 1usize << tables::TX_HEIGHT_LOG2[tx];
        let mut buf = vec![0i32; w * h];
        buf[0] = 1024;
        transform::inverse_2d(&mut buf, tx, consts::DCT_DCT, false, 8);
        assert!(buf.iter().all(|&v| v == buf[0]), "tx {tx}: {:?}", &buf[..w.min(8)]);
        assert!(buf[0] > 0, "tx {tx}");
    }
}

/// La WHT de 4x4 sin perdidas: solo DC reparte el valor por igual.
#[test]
fn lossless_wht_of_dc_is_flat() {
    let mut buf = vec![0i32; 16];
    buf[0] = 64;
    transform::inverse_2d(&mut buf, consts::TX_4X4, consts::DCT_DCT, true, 8);
    assert!(buf.iter().all(|&v| v == buf[0]), "{buf:?}");
}

/// Coeficientes extremos en cualquier tamano y tipo: sin desbordes (el recorte de 7.13.3).
#[test]
fn inverse_transforms_survive_extreme_coefficients() {
    let mut r = Rng(3);
    for tx in 0..consts::TX_SIZES_ALL {
        let w = 1usize << tables::TX_WIDTH_LOG2[tx];
        let h = 1usize << tables::TX_HEIGHT_LOG2[tx];
        for tx_type in 0..consts::TX_TYPES {
            if (w > 16 || h > 16) && tx_type != consts::DCT_DCT && tx_type != consts::IDTX {
                continue;
            }
            let mut buf = vec![0i32; w * h];
            for (i, v) in buf.iter_mut().enumerate() {
                if i % w < 32 && i / w < 32 {
                    *v = if r.bool() { (1 << 15) - 1 } else { -(1 << 15) };
                }
            }
            transform::inverse_2d(&mut buf, tx, tx_type, false, 8);
        }
    }
}

#[test]
fn neg_deinterleave_is_a_permutation() {
    for max in 1..9 {
        for r in 0..max {
            let mut seen: Vec<i32> = (0..max).map(|d| decode::neg_deinterleave(d, r, max)).collect();
            seen.sort();
            assert_eq!(seen, (0..max).collect::<Vec<_>>(), "max {max}, r {r}");
        }
    }
}

/// Topes: se comprueban antes de reservar.
#[test]
fn limits_are_checked() {
    let mut r = Rng(5);
    let mut s = Synth::random(&mut r);
    s.width = 100;
    s.height = 100;
    let data = s.stream(&mut r);
    let small = Limits { max_pixels: 9999, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &small).unwrap_err(), Error::TooLarge);
    let narrow = Limits { max_dimension: 99, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &narrow).unwrap_err(), Error::TooLarge);
    // Memoria: 100x100 ocupa planos de 128x128.
    assert_eq!(work_bytes(100, 100), 128 * 128 * 12);
    let tight = Limits { max_bytes: work_bytes(100, 100) - 1, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &tight).unwrap_err(), Error::TooLarge);
    // Tamano exacto: el que declara el contenedor.
    let other = Limits { exact_size: Some((100, 99)), ..Limits::default() };
    assert!(matches!(decode_still(&[], &data, &other), Err(Error::Corrupt(_))));
    let same = Limits { exact_size: Some((100, 100)), max_bytes: work_bytes(100, 100), ..Limits::default() };
    assert!(!matches!(decode_still(&[], &data, &same), Err(Error::TooLarge | Error::Corrupt("trama de otro tamano que el declarado"))));
}

/// Cortes y bits cambiados en flujos validos: error o imagen, nunca panico.
#[test]
fn mutated_streams_do_not_panic() {
    let mut r = Rng(0xfeed);
    for _ in 0..300 {
        let s = Synth::random(&mut r);
        let mut data = s.stream(&mut r);
        match r.below(3) {
            0 => data.truncate(r.below(data.len() as u64) as usize),
            1 => {
                for _ in 0..1 + r.below(4) {
                    let i = r.below(data.len() as u64) as usize;
                    data[i] ^= 1 << r.below(8);
                }
            }
            _ => {
                let i = r.below(data.len() as u64) as usize;
                data[i] = r.next() as u8;
            }
        }
        let _ = decode_still(&[], &data, &Limits::default());
    }
}

/// La cabecera de secuencia puede venir solo en `av1C`.
#[test]
fn sequence_header_from_config() {
    let mut r = Rng(11);
    let s = Synth::random(&mut r);
    let data = s.stream(&mut r);
    let seq = obu(1, &s.sequence_header());
    let rest = &data[seq.len()..];
    let a = decode_still(&[], &data, &Limits::default());
    let b = decode_still(&seq, rest, &Limits::default());
    match (a, b) {
        (Ok(a), Ok(b)) => assert_eq!((a.y, a.u), (b.y, b.u)),
        (a, b) => assert_eq!(a.map(|_| ()), b.map(|_| ())),
    }
    assert_eq!(decode_still(&[], rest, &Limits::default()).unwrap_err(), Error::Corrupt("sin cabecera de secuencia"));
}
