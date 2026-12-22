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

/// Salida de los vectores (`--rawvideo` de libaom): planos seguidos, en 8 bits un byte por
/// muestra y en mas, dos en little endian; en monocromo, croma gris.
fn raw(f: &Frame) -> Vec<u8> {
    let mut samples: Vec<u16> = f.y.iter().chain(f.u.iter()).chain(f.v.iter()).copied().collect();
    if f.mono {
        let (cw, ch) = f.chroma_size();
        samples.resize(samples.len() + 2 * (cw * ch) as usize, 1 << (f.bit_depth - 1));
    }
    if f.bit_depth == 8 { samples.iter().map(|&v| v as u8).collect() } else { samples.iter().flat_map(|v| v.to_le_bytes()).collect() }
}

/// Vectores de AV1 (los de libaom, con su `.md5` por trama) en el directorio de
/// `RSM_AV1_VECTORES`. Se decodifica la primera trama de cada uno, con un hilo y con cuatro, y se
/// compara su suma.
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
                let got = hex(&md5(&raw(&f)));
                // Y con cuatro hilos (teselas y filtros), aunque la trama sea pequena.
                let four = crate::decode_with(&[], tu, &Limits::default(), Some(4)).map(|f| hex(&md5(&raw(&f))));
                if got != want {
                    failed.push(format!("{name}: md5 {got}, se esperaba {want}"));
                } else if four.as_ref() != Ok(&want) {
                    failed.push(format!("{name}: con 4 hilos {four:?}, se esperaba {want}"));
                } else {
                    ok += 1;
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
    /// 8, 10 o 12.
    bits: u32,
    /// Submuestreo de croma (x, y): 4:2:0, 4:2:2 o 4:4:4.
    sub: (bool, bool),
    sb128: bool,
    filter_intra: bool,
    edge_filter: bool,
    cdef: bool,
    restoration: bool,
    film_grain: bool,
    screen_content: bool,
    /// `allow_intrabc` (con `screen_content`).
    intrabc: bool,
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
            bits: [8, 8, 10, 12][r.below(4) as usize],
            sub: [(true, true), (true, true), (true, false), (false, false)][r.below(4) as usize],
            sb128: r.bool(),
            filter_intra: r.bool(),
            edge_filter: r.bool(),
            cdef: r.bool(),
            restoration: r.bool(),
            film_grain: r.below(4) == 0,
            screen_content: r.bool(),
            intrabc: r.bool(),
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
        // Perfil 0: 4:2:0 o monocromo de 8 o 10 bits; 1: 4:4:4 de 8 o 10; 2: lo demas.
        let profile = if self.bits == 12 || (!self.mono && self.sub == (true, false)) {
            2
        } else if !self.mono && self.sub == (false, false) {
            1
        } else {
            0
        };
        w.put(profile, 3); // seq_profile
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
        w.flag(self.bits > 8); // high_bitdepth
        if profile == 2 && self.bits > 8 {
            w.flag(self.bits == 12);
        }
        if profile != 1 {
            w.flag(self.mono);
        }
        w.flag(false); // color_description_present_flag
        w.flag(true); // color_range
        if !self.mono {
            if profile == 2 && self.bits == 12 {
                w.flag(self.sub.0);
                if self.sub.0 {
                    w.flag(self.sub.1);
                }
            }
            if self.sub == (true, true) {
                w.put(0, 2); // chroma_sample_position
            }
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
            w.flag(self.intrabc);
        }
        let intrabc = self.screen_content && self.intrabc;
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
            if !intrabc {
                w.flag(self.delta_lf);
            }
            if self.delta_lf && !intrabc {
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
        if !lossless && !intrabc {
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
        }
        if !lossless {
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
                if !(self.mono || cfl || (self.sub == (true, true) && ny == 0)) {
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
                assert!(f.y.iter().chain(&f.u).chain(&f.v).all(|&v| v < 1 << s.bits));
                assert_eq!((f.bit_depth, f.sub_x, f.sub_y), (s.bits as u8, s.mono || s.sub.0, s.mono || s.sub.1));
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
        transform::inverse_2d(&mut buf, tx, consts::DCT_DCT, false, 8, 1);
        assert!(buf.iter().all(|&v| v == buf[0]), "tx {tx}: {:?}", &buf[..w.min(8)]);
        assert!(buf[0] > 0, "tx {tx}");
    }
}

/// La WHT de 4x4 sin perdidas: solo DC reparte el valor por igual.
#[test]
fn lossless_wht_of_dc_is_flat() {
    let mut buf = vec![0i32; 16];
    buf[0] = 64;
    transform::inverse_2d(&mut buf, consts::TX_4X4, consts::DCT_DCT, true, 8, 1);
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
            transform::inverse_2d(&mut buf, tx, tx_type, false, 8, h);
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
    // 4:4:4, el peor caso de `work_bytes`.
    s.mono = false;
    s.sub = (false, false);
    let data = s.stream(&mut r);
    let small = Limits { max_pixels: 9999, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &small).unwrap_err(), Error::TooLarge);
    let narrow = Limits { max_dimension: 99, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &narrow).unwrap_err(), Error::TooLarge);
    // Memoria: 100x100 ocupa planos de 128x128 (tres planos `u16`, 1/16 de filas guardadas, un
    // byte por pixel por bloque, 200 filas de copias y 1 MiB fijo).
    let planes = 128 * 128 * 6;
    assert_eq!(work_bytes(100, 100, false, false, false), planes + planes / 16 + 128 * 128 + 200 * 128 * 6 + (1 << 20));
    assert_eq!(work_bytes(100, 100, false, false, false), work_bytes(128, 128, false, false, false));
    // En 4:2:0 la mitad de muestras: cabe con menos.
    let mut s420 = s.clone();
    s420.sub = (true, true);
    let data420 = s420.stream(&mut Rng(5));
    let need420 = work_bytes(100, 100, false, true, true);
    assert_eq!(need420, 128 * 128 * 3 + 128 * 128 * 3 / 16 + 128 * 128 + 200 * 128 * 3 + (1 << 20));
    let fits = Limits { max_bytes: need420, ..Limits::default() };
    assert!(!matches!(decode_still(&[], &data420, &fits), Err(Error::TooLarge)));
    let short = Limits { max_bytes: need420 - 1, ..Limits::default() };
    assert_eq!(decode_still(&[], &data420, &short).unwrap_err(), Error::TooLarge);
    let tight = Limits { max_bytes: work_bytes(100, 100, false, false, false) - 1, ..Limits::default() };
    assert_eq!(decode_still(&[], &data, &tight).unwrap_err(), Error::TooLarge);
    // Tamano exacto: el que declara el contenedor.
    let other = Limits { exact_size: Some((100, 99)), ..Limits::default() };
    assert!(matches!(decode_still(&[], &data, &other), Err(Error::Corrupt(_))));
    let same = Limits { exact_size: Some((100, 100)), max_bytes: work_bytes(100, 100, false, false, false), ..Limits::default() };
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

/// Una foto de 4000x3000 (y la de 4032x3024 de un movil) en 4:2:0 cabe en la memoria que deja el
/// motor (160 MiB menos el lienzo RGBA): los filtros no copian la trama entera.
#[test]
fn twelve_megapixel_photo_fits_engine_limits() {
    for (w, h) in [(4000u32, 3000u32), (4032, 3024)] {
        let mut r = Rng(9);
        let mut s = Synth::random(&mut r);
        (s.width, s.height, s.mono, s.bits, s.sub) = (w, h, false, 8, (true, true));
        s.tiles_log2 = (0, 0);
        let mut data = obu(1, &s.sequence_header());
        let (wr, _, _) = s.frame_header(&mut r);
        let mut payload = wr.bytes;
        payload.extend_from_slice(&[0x55; 64]);
        data.extend(obu(6, &payload));
        let budget = (160u64 << 20) - u64::from(w) * u64::from(h) * 4;
        assert!(work_bytes(w, h, false, true, true) <= budget, "{w}x{h}");
        let lim = Limits { max_bytes: budget, max_pixels: 40_000_000, ..Limits::default() };
        // Los datos se acaban, pero no por falta de memoria.
        assert_ne!(decode_still(&[], &data, &lim).unwrap_err(), Error::TooLarge, "{w}x{h}");
    }
}

/// Intrabc: cabeceras con `allow_intrabc` y teselas aleatorias se decodifican (antes eran
/// `Unsupported`), sin panicos, con vectores siempre validos y dentro de la tesela.
#[test]
fn intrabc_streams_decode() {
    let mut r = Rng(0x0bc0_ffee_1234_5678);
    let mut decoded = 0;
    for i in 0..300 {
        let mut s = Synth::random(&mut r);
        (s.screen_content, s.intrabc) = (true, true);
        // Bloques pequenos y mucho residuo: mas bloques intrabc.
        if i % 2 == 0 {
            (s.base_q, s.tx_select) = (1 + r.below(255) as u32, true);
        }
        let data = s.stream(&mut r);
        match decode_still(&[], &data, &Limits::default()) {
            Ok(f) => {
                decoded += 1;
                assert_eq!((f.width, f.height), (s.width, s.height));
                assert!(f.y.iter().chain(&f.u).chain(&f.v).all(|&v| v < 1 << s.bits));
            }
            Err(Error::Truncated | Error::Corrupt(_)) => {}
            Err(e) => panic!("error inesperado: {e}"),
        }
    }
    assert!(decoded > 100, "solo {decoded} decodificadas");
}

/// `lower_mv_precision` con `force_integer_mv`: redondea a muestras enteras, la mitad hacia cero.
#[test]
fn intrabc_vectors_round_to_whole_samples() {
    assert_eq!(intrabc::lower_precision([0, 8]), [0, 8]);
    assert_eq!(intrabc::lower_precision([4, -4]), [0, 0]);
    assert_eq!(intrabc::lower_precision([5, -5]), [8, -8]);
    assert_eq!(intrabc::lower_precision([-20, 13]), [-16, 16]);
}

/// La prediccion intrabc copia muestras ya decodificadas (en 4:2:0, con medio pixel de croma
/// promediado por el filtro bilineal) y solo admite vectores que respetan el retardo de cuatro
/// superbloques y el frente de onda.
#[test]
fn intrabc_copies_decoded_samples() {
    let mut r = Rng(3);
    let mut s = Synth::random(&mut r);
    (s.width, s.height, s.mono, s.bits, s.sub, s.sb128) = (384, 128, false, 8, (true, true), false);
    (s.screen_content, s.intrabc, s.tiles_log2, s.segmentation) = (true, true, (0, 0), false);
    let data = s.stream(&mut r);
    let (seq, h, _) = parse(&[], &data, None).unwrap();
    assert!(h.allow_intrabc);
    let mut d = decode::Decoder::new(&seq, &h);
    (d.mi_row_end, d.mi_col_end) = (h.mi_rows, h.mi_cols);
    let sample = |x: usize, y: usize| ((x * 7 + y * 13) % 251) as i32;
    for p in &mut d.cur {
        for y in 0..p.rows {
            for x in 0..p.stride {
                p.set(x, y, sample(x, y));
            }
        }
    }
    // Bloque de 16x16 en la segunda fila de superbloques (luma y = 64).
    d.b = decode::Block { mi_row: 16, mi_col: 0, mi_size: consts::BLOCK_16X16, bw4: 4, bh4: 4, has_chroma: true, is_inter: true, ..Default::default() };
    let up = -64 * 8;
    assert!(d.is_mv_valid([up, 0]) && d.is_mv_valid([up, 16 * 8]) && d.is_mv_valid([up, 8]));
    // Superbloque 1 de la fila de arriba: dentro del retardo del frente de onda.
    assert!(!d.is_mv_valid([up, 64 * 8]));
    // Fracciones, fuera de la tesela o encima del propio bloque.
    assert!(!d.is_mv_valid([up + 4, 0]) && !d.is_mv_valid([-65 * 8, 0]) && !d.is_mv_valid([0, 0]));
    d.b.mv = [up, 8];
    d.predict_intrabc();
    for y in 0..16 {
        for x in 0..16 {
            assert_eq!(d.cur[0].get(x, 64 + y), sample(x + 1, y), "luma ({x}, {y})");
        }
    }
    // Croma: medio pixel a la derecha, la media redondeada de dos vecinas.
    for plane in 1..3 {
        for y in 0..8 {
            for x in 0..8 {
                let want = (sample(x, y) + sample(x + 1, y) + 1) >> 1;
                assert_eq!(d.cur[plane].get(x, 32 + y), want, "plano {plane} ({x}, {y})");
            }
        }
    }
}

/// Flujos sinteticos de una tesela que se decodifican enteros (el relleno fijo no agota los
/// datos), con CDEF y restauracion: 8 bits en 4:2:0 o monocromo y 10 y 12 bits en 4:2:0, 4:2:2
/// y 4:4:4, superbloques de 64 o 128 y tamanos que cruzan varias filas de superbloques y franjas
/// de restauracion.
fn filtered_streams() -> Vec<Vec<u8>> {
    let mut r = Rng(0x5eed_cdef);
    let mut out = Vec::new();
    for i in 0..36u32 {
        // 12 de 8 bits 4:2:0 o monocromos; luego 24 de 10 y 12 bits en 4:2:0, 4:2:2 y 4:4:4.
        let (bits, sub, mono, sb128) = if i < 12 {
            (8, (true, true), i % 3 == 2, i % 2 == 1)
        } else {
            (if i % 2 == 0 { 10 } else { 12 }, [(true, true), (true, false), (false, false)][i as usize % 3], false, i % 4 >= 2)
        };
        // Los datos de las teselas son casi aleatorios: en 4:2:2 suelen pedir particiones sin
        // tamano de croma, que el formato prohibe. Se prueba con los siguientes hasta dar con uno
        // valido (como mucho 64); las sumas se comparan igual con la version de referencia.
        let tries = if sub == (true, false) { 64 } else { 1 };
        let mut data = Vec::new();
        for _ in 0..tries {
            let mut s = Synth::random(&mut r);
            (s.bits, s.sub, s.mono, s.sb128) = (bits, sub, mono, sb128);
            (s.cdef, s.restoration, s.segmentation, s.intrabc, s.tiles_log2) = (true, true, false, false, (0, 0));
            s.base_q = 1 + r.below(255) as u32;
            s.width = 70 + r.below(200) as u32;
            s.height = 130 + r.below(160) as u32;
            let (w, tiles, _) = s.frame_header(&mut r);
            assert_eq!(tiles, 1);
            let mut payload = w.bytes;
            let fill = [0u8, 0xff, 0x55, 0x80][i as usize % 4];
            // Con mas bits por muestra hacen falta mas datos para no quedarse corto.
            let len = if i < 12 { 2000 } else { 20000 };
            for k in 0..len {
                payload.push(if k < 40 { r.next() as u8 } else { fill });
            }
            data = obu(1, &s.sequence_header());
            data.extend(obu(6, &payload));
            if tries == 1 || decode_still(&[], &data, &Limits::default()).is_ok() {
                break;
            }
        }
        out.push(data);
    }
    out
}

/// Sumas fijas de la salida de `filtered_streams`, tomadas de la version que filtraba sobre copias
/// enteras de la trama (63feb91, igual bit a bit que los vectores de libaom): CDEF y la
/// restauracion en su sitio deben dar lo mismo (CDEF lee las filas sin filtrar de la fila de
/// superbloques anterior y la restauracion lee fuera de su franja las filas desbloqueadas).
/// 63feb91 solo aceptaba 8 bits 4:2:0; las sumas de 10 y 12 bits, 4:2:2 y 4:4:4 son las de esa
/// version quitando esas dos comprobaciones.
/// Los filtros repartidos en hilos dan lo mismo que en uno: el desbloqueo por franjas (las
/// horizontales con su margen de 8 filas encima, pares e impares por separado) y CDEF por grupos
/// de filas de superbloques (con las filas sin filtrar de encima y de debajo copiadas antes).
#[test]
fn threaded_filters_match_one_thread() {
    let planes = |f: Frame| [f.y, f.u, f.v];
    for data in filtered_streams() {
        let Ok(one) = crate::decode_with(&[], &data, &Limits::default(), Some(1)) else { continue };
        let one = planes(one);
        for n in [2, 3, 4, 7] {
            let many = planes(crate::decode_with(&[], &data, &Limits::default(), Some(n)).unwrap());
            assert!(one == many, "{n} hilos");
        }
    }
}

/// Lo mismo con planos suaves puestos a mano tras decodificar las teselas (con datos casi
/// aleatorios las mascaras del desbloqueo casi nunca dejan filtrar): asi los filtros actuan
/// tambien en los bordes entre franjas, que es donde un reparto mal hecho se nota.
#[test]
fn threaded_filters_on_smooth_planes() {
    let mut changed = 0;
    for data in filtered_streams() {
        let Ok((seq, h, tiles)) = crate::parse(&[], &data, None) else { continue };
        let run = |threads: usize| {
            let mut d = decode::Decoder::new(&seq, &h);
            for (i, t) in tiles.iter().enumerate() {
                d.decode_tile(t, i / h.tile_cols, i % h.tile_cols).ok()?;
            }
            let max = (1u32 << d.bit_depth) - 1;
            for (k, p) in d.cur.iter_mut().enumerate() {
                for (i, v) in p.data.iter_mut().enumerate() {
                    let (x, y) = ((i % p.stride) as u32, (i / p.stride) as u32);
                    // Rampa suave con un poco de ruido determinista y un escalon cada 8 filas.
                    let noise = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) >> 29;
                    *v = ((x * 3 + y * 2 + 40 * k as u32 + noise + (y / 8) * 2) % (max + 1)) as u16;
                }
            }
            let before: Vec<Vec<u16>> = d.cur.iter().map(|p| p.data.clone()).collect();
            d.loop_filter(threads);
            d.cdef(threads);
            Some((before, d.cur.iter().map(|p| p.data.clone()).collect::<Vec<_>>()))
        };
        let Some((before, one)) = run(1) else { continue };
        changed += usize::from(before != one);
        for n in [2, 3, 5] {
            assert!(run(n).unwrap().1 == one, "{n} hilos");
        }
    }
    assert!(changed > 10, "{changed}");
}

/// Teselas decodificadas en hilos, cada una con su propio rectangulo: la misma salida (o el mismo
/// error) que una tras otra, con todas las herramientas menos intrabc (que va en un hilo), en
/// tramas de varias filas y columnas de teselas.
#[test]
fn threaded_tiles_match_one_thread() {
    let mut r = Rng(0x7e5e_1a5e);
    let (mut multi, mut ok) = (0, 0);
    for i in 0..600 {
        let mut s = Synth::random(&mut r);
        s.intrabc = false;
        s.width = 60 + r.below(300) as u32;
        s.height = 60 + r.below(200) as u32;
        s.tiles_log2 = (1 + r.below(2) as u32, r.below(3) as u32);
        let data = s.stream(&mut r);
        let Ok((_, h, _)) = crate::parse(&[], &data, None) else { continue };
        if h.tile_cols * h.tile_rows < 2 {
            continue;
        }
        multi += 1;
        let one = crate::decode_with(&[], &data, &Limits::default(), Some(1)).map(|f| [f.y, f.u, f.v]);
        ok += usize::from(one.is_ok());
        for n in [2, 3, 5] {
            let many = crate::decode_with(&[], &data, &Limits::default(), Some(n)).map(|f| [f.y, f.u, f.v]);
            assert!(one == many, "flujo {i}, {n} hilos");
        }
    }
    assert!(multi > 150 && ok > 100, "{multi} con varias teselas, {ok} decodificadas");
}

/// Los hilos de mas cuentan en `max_bytes`: sin sitio, se usa uno; y una trama pequena no reparte.
#[test]
fn threads_fit_the_memory_budget() {
    let data = &filtered_streams()[0];
    let (seq, h, _) = crate::parse(&[], data, None).unwrap();
    let q = crate::quarters(seq.mono_chrome, seq.subsampling_x, seq.subsampling_y);
    let lim = |max_bytes: u64, threads: usize| Limits { max_bytes, threads, ..Limits::default() };
    // Esta trama es pequena: un hilo aunque se pidan mas y quepan.
    assert_eq!(crate::threads(&seq, &h, &lim(1 << 30, 8)), 1);
    let mut big = h.clone();
    (big.frame_width, big.frame_height) = (2048, 2048);
    let base_big = crate::work(2048, 2048, q);
    let each_big = crate::thread_bytes(2048, q);
    assert_eq!(crate::threads(&seq, &big, &lim(1 << 30, 4)), 4);
    assert_eq!(crate::threads(&seq, &big, &lim(base_big + 2 * each_big, 4)), 3);
    assert_eq!(crate::threads(&seq, &big, &lim(base_big + each_big - 1, 4)), 1);
    assert_eq!(crate::threads(&seq, &big, &lim(1 << 30, 0)), 1);
    // Teselas: cada hilo tiene el decodificador de una; tantos como teselas como mucho.
    (big.mi_rows, big.mi_cols, big.tile_rows, big.tile_cols) = (512, 512, 1, 4);
    (big.mi_row_starts, big.mi_col_starts) = (vec![0, 512], vec![0, 128, 256, 384, 512]);
    let tile = crate::tile_bytes(&seq, &big);
    assert_eq!(crate::tile_threads(&seq, &big, &lim(1 << 30, 8)), 4);
    assert_eq!(crate::tile_threads(&seq, &big, &lim(base_big + 2 * tile, 8)), 2);
    assert_eq!(crate::tile_threads(&seq, &big, &lim(base_big + tile - 1, 8)), 1);
    assert_eq!(crate::tile_threads(&seq, &h, &lim(1 << 30, 8)), 1);
}

/// Lo que copia cada grupo de CDEF a la vez cabe en lo que cuenta `thread_bytes`: tramas anchas
/// en 4:4:4 de 12 bits (las de mas muestras por fila), con varios hilos.
#[test]
fn cdef_copies_fit_thread_bytes() {
    let mut r = Rng(0xcdef_b17e);
    let mut s = Synth::random(&mut r);
    (s.bits, s.sub, s.mono, s.cdef, s.intrabc, s.tiles_log2) = (12, (false, false), false, true, false, (0, 0));
    (s.width, s.height, s.base_q) = (2048, 300, 100);
    let data = s.stream(&mut r);
    let (seq, h0, _) = crate::parse(&[], &data, None).unwrap();
    assert!(seq.enable_cdef && !h0.coded_lossless);
    let q = crate::quarters(seq.mono_chrome, seq.subsampling_x, seq.subsampling_y);
    for width in [2048u32, 8192] {
        // Mas de 4096 de ancho pide varias teselas: la cabecera se ensancha a mano (CDEF no las mira).
        let mut h = h0.clone();
        (h.frame_width, h.mi_cols) = (width, width as usize / 4);
        let want = crate::thread_bytes(width, q);
        for threads in [1, 4] {
            let mut d = decode::Decoder::new(&seq, &h);
            d.cdef_idx.fill(0);
            d.skips.fill(false);
            d.cdef(threads);
            let peak = d.cdef_peak.load(std::sync::atomic::Ordering::Relaxed);
            assert!(peak > want / 2 && peak <= want, "{width} px, {threads} hilos: {peak}, se cuentan {want}");
        }
    }
}

/// Lo que reserva el decodificador de una tesela cabe en lo que cuenta `tile_bytes`.
#[test]
fn tile_decoder_fits_its_estimate() {
    let mut r = Rng(0x7e5e_b17e);
    let mut checked = 0;
    for _ in 0..200 {
        let mut s = Synth::random(&mut r);
        s.intrabc = false;
        s.width = 60 + r.below(2000) as u32;
        s.height = 60 + r.below(2000) as u32;
        s.tiles_log2 = (r.below(3) as u32, r.below(3) as u32);
        let data = s.stream(&mut r);
        let Ok((seq, h, _)) = crate::parse(&[], &data, None) else { continue };
        let want = crate::tile_bytes(&seq, &h);
        for tr in 0..h.tile_rows {
            for tc in 0..h.tile_cols {
                let d = decode::Decoder::for_tile(&seq, &h, tr, tc);
                let got = d.heap_bytes();
                assert!(got <= want, "{}x{} tesela {tr},{tc}: {got} > {want}", h.frame_width, h.frame_height);
                checked += 1;
            }
        }
    }
    assert!(checked > 200, "{checked}");
    // Tramas de 32768 de ancho y de alto, con teselas desiguales: aqui pesa lo que va por toda la
    // trama (contextos de 32768 / 4 bloques), que el margen fijo no cubre.
    let s = Synth { width: 64, height: 64, tiles_log2: (0, 0), intrabc: false, ..Synth::random(&mut r) };
    let data = s.stream(&mut r);
    let (seq, h0, _) = crate::parse(&[], &data, None).unwrap();
    let starts = vec![0, 16, 48, 4096, 8192];
    for wide in [true, false] {
        let mut h = h0.clone();
        let (w, ht) = if wide { (32768, 64) } else { (64, 32768) };
        (h.frame_width, h.frame_height, h.mi_cols, h.mi_rows) = (w, ht, w as usize / 4, ht as usize / 4);
        if wide {
            (h.tile_cols, h.tile_rows, h.mi_col_starts, h.mi_row_starts) = (4, 1, starts.clone(), vec![0, 16]);
        } else {
            (h.tile_cols, h.tile_rows, h.mi_col_starts, h.mi_row_starts) = (1, 4, vec![0, 16], starts.clone());
        }
        let want = crate::tile_bytes(&seq, &h);
        for tr in 0..h.tile_rows {
            for tc in 0..h.tile_cols {
                let got = decode::Decoder::for_tile(&seq, &h, tr, tc).heap_bytes();
                assert!(got <= want, "{w}x{ht} tesela {tr},{tc}: {got} > {want}");
            }
        }
    }
}

#[test]
fn in_place_filters_match_full_copies() {
    let mut got = Vec::new();
    for data in filtered_streams() {
        got.push(match decode_still(&[], &data, &Limits::default()) {
            Ok(f) => {
                let mut b = Vec::new();
                for &v in f.y.iter().chain(&f.u).chain(&f.v) {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                format!("{}x{} {}", f.width, f.height, hex(&md5(&b)))
            }
            Err(e) => format!("error {e}"),
        });
    }
    let want = [
        "266x226 39f2250ff58c75763029555555c66cfb",
        "112x280 e1fd7a51be36e6316ebcd1c1c50ba219",
        "197x230 bfafd3621857855f14a0c6aa428b42ac",
        "199x257 8ec72b20bbb00cc406c2306d18ba4f9f",
        "249x261 abf7020bc57bcff90b99182044a2d02b",
        "231x270 39844cfa8fb7cfa278d8c8c13aa8e323",
        "209x134 11e47c63bf60826c72364e554c86edd1",
        "109x165 d8da6850cc2cb14cbcc760e764de79f2",
        "183x156 2c0cfa795ecbe734a6ee958e418d0e5e",
        "209x224 3ec0b979b931607345b30ceb17dbda35",
        "113x151 7d4dc6a71910e5f5edd02df93928c646",
        "139x277 d90057a6b77858223822f25cfde75415",
        "216x239 22941fd2a98753750eaffd141d0e8327",
        "100x226 07c4a666d5c33e287869783f84389b6d",
        "201x222 092b6af2fc03d793a5781a1bc10e6751",
        "235x260 5d3785446b990e240124f4d913cfd058",
        "119x136 7c5691dbc5dee75b15a52f0f554b1d4b",
        "247x246 7ad74c49250e6dd2b8c5ee2ee8994c41",
        "194x258 2809f2aa2119e9c6fc665e6e9bdbcb63",
        "238x289 7764bb2455a3a52602b315affec6f000",
        "171x215 3cd0949d5e3989674c79836d402fb4b4",
        "79x208 217fce793da432b028230cced7d3a960",
        "218x263 3d719c18ca64b94b5a17bc5aa70786bf",
        "229x150 6f74d9fc523ded52ffd9bfce8540fab8",
        "264x260 e91e2d86ae93113cfe4d4304a5ca3121",
        "119x249 d625d9ea48803ed648f47c91705563f6",
        "193x197 03d4b9737ddc2f1b4d9509cfddd87c62",
        "267x202 34d75923dc6f620d1e5cc8b93f015f2b",
        "165x170 6bdce2bb3011e43fa3bc641466d42520",
        "127x181 092f7a4cbd4ebb1cb662c1c254519635",
        "120x157 a1b7249a389e3402a66287084e00bbaf",
        "239x250 4e86aa6e5d16fbaabc13909011ac18f4",
        "196x141 52ce709c3ce9531b6de1025ff799a158",
        "139x274 9ba0c0972ddcce164f1652b9b9282355",
        "121x230 ae5419627cdecc5a426ec0d2fddd2c00",
        "163x162 3a726ccdf5fd78d581be64ec37ef6a17",
    ];
    assert_eq!(got, want);
}
