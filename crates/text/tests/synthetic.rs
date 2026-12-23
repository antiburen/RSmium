//! Fuentes sinteticas construidas en la prueba (CFF, CFF2, WOFF2) y mutaciones aleatorias
//! con semilla fija sobre fuentes reales (sin panics ni bucles).
#![forbid(unsafe_code)]

use rsm_text::font::colr::color_glyph_bounds;
use rsm_text::font::{BBoxSink, Font, Tag, face_count};
use rsm_text::glyph::{GlyphRenderOptions, Synthesis, rasterize_glyph};
use rsm_text::raster::Rasterizer;
use rsm_text::shape::{ShapeParams, shape};
use rsm_text::unicode::Script;
use std::path::PathBuf;

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

fn num(v: i32) -> Vec<u8> {
    match v {
        -107..=107 => vec![(v + 139) as u8],
        108..=1131 => {
            let w = v - 108;
            vec![(w / 256 + 247) as u8, (w % 256) as u8]
        }
        -1131..=-108 => {
            let w = -v - 108;
            vec![(w / 256 + 251) as u8, (w % 256) as u8]
        }
        _ => {
            let mut o = vec![28];
            o.extend_from_slice(&(v as i16).to_be_bytes());
            o
        }
    }
}

fn dict_i32(v: i32) -> Vec<u8> {
    let mut o = vec![29];
    o.extend_from_slice(&v.to_be_bytes());
    o
}

fn index(items: &[Vec<u8>], cff2: bool) -> Vec<u8> {
    let mut o = Vec::new();
    if cff2 {
        o.extend_from_slice(&(items.len() as u32).to_be_bytes());
    } else {
        o.extend_from_slice(&(items.len() as u16).to_be_bytes());
    }
    if items.is_empty() {
        return o;
    }
    o.push(4);
    let mut off = 1u32;
    o.extend_from_slice(&off.to_be_bytes());
    for it in items {
        off += it.len() as u32;
        o.extend_from_slice(&off.to_be_bytes());
    }
    for it in items {
        o.extend_from_slice(it);
    }
    o
}

fn square_cs(cff2: bool) -> (Vec<u8>, Vec<u8>) {
    // Subrutina local: "0 300 rlineto return".
    let mut subr = num(0);
    subr.extend(num(300));
    subr.push(5);
    if !cff2 {
        subr.push(11);
    }
    let mut cs = Vec::new();
    if !cff2 {
        cs.extend(num(500)); // anchura
    }
    cs.extend(num(100));
    cs.extend(num(100));
    cs.push(21);
    cs.extend(num(300));
    cs.extend(num(0));
    cs.push(5);
    cs.extend(num(-107));
    cs.push(10); // callsubr 0
    cs.extend(num(-300));
    cs.extend(num(0));
    cs.push(5);
    if !cff2 {
        cs.push(14);
    }
    (cs, subr)
}

fn cff_table() -> Vec<u8> {
    let (cs, subr) = square_cs(false);
    let notdef = vec![14u8];
    let header = vec![1u8, 0, 4, 4];
    let names = index(&[b"T".to_vec()], false);
    let strings = index(&[], false);
    let gsubrs = index(&[], false);
    let charstrings = index(&[notdef, cs], false);
    // Private DICT: Subrs (19) relativo al inicio del Private.
    let private_len = 6;
    let mut private = dict_i32(private_len);
    private.push(19);
    assert_eq!(private.len(), private_len as usize);
    let subrs = index(&[subr], false);
    // Top DICT con tamanos fijos (enteros de 5 bytes).
    let top_len = 5 + 1 + 5 + 5 + 1;
    let topidx_len = index(&[vec![0; top_len]], false).len();
    let cs_off = header.len() + names.len() + topidx_len + strings.len() + gsubrs.len();
    let priv_off = cs_off + charstrings.len();
    let mut top = dict_i32(cs_off as i32);
    top.push(17);
    top.extend(dict_i32(private.len() as i32));
    top.extend(dict_i32(priv_off as i32));
    top.push(18);
    let mut t = header;
    t.extend(names);
    t.extend(index(&[top], false));
    t.extend(strings);
    t.extend(gsubrs);
    t.extend(charstrings);
    t.extend(private);
    t.extend(subrs);
    t
}

fn cff2_table() -> Vec<u8> {
    let (cs, _) = square_cs(true);
    // Sin subrutinas locales en CFF2: se expande la llamada.
    let mut cs2 = Vec::new();
    for v in [100, 100] {
        cs2.extend(num(v));
    }
    cs2.push(21);
    for (a, b) in [(300, 0), (0, 300), (-300, 0)] {
        cs2.extend(num(a));
        cs2.extend(num(b));
        cs2.push(5);
    }
    let _ = cs;
    let top_len = 6u16;
    let hdr = 5usize;
    let gsubrs = index(&[], true);
    let cs_off = hdr + top_len as usize + gsubrs.len();
    let mut top = dict_i32(cs_off as i32);
    top.push(17);
    let mut t = vec![2u8, 0, 5];
    t.extend_from_slice(&top_len.to_be_bytes());
    t.extend(top);
    t.extend(gsubrs);
    t.extend(index(&[vec![], cs2], true));
    t
}

fn sfnt(flavor: &[u8; 4], mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|a| a.0);
    let n = tables.len();
    let mut o = flavor.to_vec();
    o.extend_from_slice(&(n as u16).to_be_bytes());
    o.extend_from_slice(&[0; 6]);
    let mut off = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, d) in &tables {
        o.extend_from_slice(tag);
        o.extend_from_slice(&0u32.to_be_bytes());
        o.extend_from_slice(&(off as u32).to_be_bytes());
        o.extend_from_slice(&(d.len() as u32).to_be_bytes());
        body.extend_from_slice(d);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        off = 12 + 16 * n + body.len();
    }
    o.extend(body);
    o
}

fn base_tables() -> Vec<([u8; 4], Vec<u8>)> {
    let mut head = vec![0u8; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut maxp = vec![0, 0, 0x50, 0];
    maxp.extend_from_slice(&2u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
    let mut hmtx = Vec::new();
    for (a, l) in [(500u16, 0i16), (500, 100)] {
        hmtx.extend_from_slice(&a.to_be_bytes());
        hmtx.extend_from_slice(&l.to_be_bytes());
    }
    // cmap formato 4: 'A' -> 1.
    let mut sub = Vec::new();
    let segs: [(u16, u16, i16); 2] = [(0x41, 0x41, 1 - 0x41), (0xFFFF, 0xFFFF, 1)];
    sub.extend_from_slice(&4u16.to_be_bytes());
    sub.extend_from_slice(&(16 + 8 * segs.len() as u16).to_be_bytes());
    sub.extend_from_slice(&0u16.to_be_bytes());
    sub.extend_from_slice(&(2 * segs.len() as u16).to_be_bytes());
    sub.extend_from_slice(&[0; 6]);
    for s in &segs {
        sub.extend_from_slice(&s.1.to_be_bytes());
    }
    sub.extend_from_slice(&0u16.to_be_bytes());
    for s in &segs {
        sub.extend_from_slice(&s.0.to_be_bytes());
    }
    for s in &segs {
        sub.extend_from_slice(&s.2.to_be_bytes());
    }
    for _ in &segs {
        sub.extend_from_slice(&0u16.to_be_bytes());
    }
    let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
    cmap.extend(sub);
    vec![(*b"head", head), (*b"maxp", maxp), (*b"hhea", hhea), (*b"hmtx", hmtx), (*b"cmap", cmap)]
}

fn check_square(f: &Font) {
    let g = f.glyph_index('A');
    assert_eq!(g, 1);
    let b = f.glyph_bbox(g).unwrap();
    assert_eq!((b.x_min, b.y_min, b.x_max, b.y_max), (100.0, 100.0, 400.0, 400.0));
    let mut s = BBoxSink::default();
    assert!(f.outline(g, &mut s));
    assert_eq!(s.segments, 3);
    let mut r = Rasterizer::new(1, 1);
    let lut = GlyphRenderOptions { gamma: 1.0, contrast: 0.0 }.lut();
    let m = rasterize_glyph(f, g, 10.0, 0.0, Synthesis::default(), &lut, &mut r).unwrap();
    let area: f32 = m.data.iter().map(|&v| v as f32 / 255.0).sum();
    assert!((area - 9.0).abs() < 0.05, "{area}");
}

#[test]
fn cff_and_cff2_synthetic() {
    let mut t = base_tables();
    t.push((*b"CFF ", cff_table()));
    let f = Font::from_bytes(sfnt(b"OTTO", t), 0).unwrap();
    assert!(f.is_cff());
    check_square(&f);
    let mut t = base_tables();
    t.push((*b"CFF2", cff2_table()));
    let f = Font::from_bytes(sfnt(b"OTTO", t), 0).unwrap();
    check_square(&f);
}

/// Brotli con bloques sin comprimir.
fn brotli_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut first = true;
    for c in data.chunks(65536) {
        let mlen = (c.len() - 1) as u32;
        // bits: [WBITS=0 (16)] ISLAST=0, MNIBBLES=00 (4), MLEN-1 (16 bits), ISUNCOMPRESSED=1
        let mut bits: u64 = 0;
        let mut n = 0;
        let put = |v: u64, k: u32, bits: &mut u64, n: &mut u32| {
            *bits |= v << *n;
            *n += k;
        };
        if first {
            put(0, 1, &mut bits, &mut n);
            first = false;
        }
        put(0, 1, &mut bits, &mut n);
        put(0, 2, &mut bits, &mut n);
        put(mlen as u64, 16, &mut bits, &mut n);
        put(1, 1, &mut bits, &mut n);
        let bytes = n.div_ceil(8);
        for i in 0..bytes {
            out.push((bits >> (8 * i)) as u8);
        }
        out.extend_from_slice(c);
    }
    if first {
        out.push(0b0000_0110); // WBITS=0, ISLAST=1, ISLASTEMPTY=1
    } else {
        out.push(0b0000_0011); // ISLAST=1, ISLASTEMPTY=1
    }
    out
}

fn base128(v: u32) -> Vec<u8> {
    let mut groups = vec![(v & 0x7F) as u8];
    let mut x = v >> 7;
    while x > 0 {
        groups.push((x & 0x7F) as u8 | 0x80);
        x >>= 7;
    }
    groups.reverse();
    groups
}

#[test]
fn woff2_null_transform() {
    let mut t = base_tables();
    t.push((*b"CFF ", cff_table()));
    t.sort_by_key(|a| a.0);
    let mut dir = Vec::new();
    let mut stream = Vec::new();
    for (tag, d) in &t {
        dir.push(63u8);
        dir.extend_from_slice(tag);
        dir.extend(base128(d.len() as u32));
        stream.extend_from_slice(d);
    }
    let comp = brotli_stored(&stream);
    let mut w = Vec::new();
    w.extend_from_slice(b"wOF2");
    w.extend_from_slice(b"OTTO");
    w.extend_from_slice(&0u32.to_be_bytes());
    w.extend_from_slice(&(t.len() as u16).to_be_bytes());
    w.extend_from_slice(&[0; 2]);
    w.extend_from_slice(&0u32.to_be_bytes());
    w.extend_from_slice(&(comp.len() as u32).to_be_bytes());
    w.extend_from_slice(&[0; 24]);
    assert_eq!(w.len(), 48);
    w.extend(dir);
    w.extend(comp);
    let f = Font::from_bytes(w.clone(), 0).unwrap();
    check_square(&f);
    // Mutaciones del contenedor: errores, nunca panics.
    let mut seed = 77u32;
    for _ in 0..2000 {
        let mut m = w.clone();
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let p = seed as usize % m.len();
        m[p] ^= (seed >> 9) as u8 | 1;
        if let Ok(f) = Font::from_bytes(m, 0) {
            let mut s = BBoxSink::default();
            f.outline(1, &mut s);
        }
    }
}

fn font_path(name: &str) -> Option<PathBuf> {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let p = win.join("Fonts").join(name);
    if p.exists() { Some(p) } else { None }
}

fn exercise(f: &Font, r: &mut Rasterizer) {
    let lut = GlyphRenderOptions::default().lut();
    for s in ["office AV Wa fi", "سلام عليكم", "שָׁלוֹם", "😀👍🏽"] {
        let (rtl, sc) = match s.chars().next() {
            Some('س') => (true, Script::ARABIC),
            Some('ש') => (true, Script::HEBREW),
            _ => (false, Script::LATIN),
        };
        let g = shape(f, s, 0, &ShapeParams { size: 16.0, rtl, script: sc, lang: None, features: &[] });
        for x in g.iter().take(8) {
            let _ = rasterize_glyph(f, x.id, 16.0, 0.25, Synthesis { bold: true, italic: true }, &lut, r);
            if f.is_color_glyph(x.id) {
                let _ = color_glyph_bounds(f, x.id);
            }
        }
    }
    for gid in 0..f.num_glyphs().min(64) {
        let mut s = BBoxSink::default();
        f.outline(gid, &mut s);
        let _ = f.advance(gid);
    }
    if f.is_variable() {
        let v: Vec<(Tag, f32)> = f.axes().iter().map(|a| (a.tag, a.max)).collect();
        let fv = f.with_variations(&v);
        for gid in 0..fv.num_glyphs().min(32) {
            let mut s = BBoxSink::default();
            fv.outline(gid, &mut s);
            let _ = fv.advance(gid);
        }
        let _ = shape(&fv, "Wave", 0, &ShapeParams { size: 16.0, rtl: false, script: Script::LATIN, lang: None, features: &[] });
    }
}

#[test]
fn fuzz_real_fonts() {
    let mut r = Rasterizer::new(1, 1);
    for (name, iters) in [("arial.ttf", 2000), ("segoeui.ttf", 1500), ("bahnschrift.ttf", 1500), ("seguiemj.ttf", 300)] {
        let Some(p) = font_path(name) else {
            omitida(format_args!("falta la fuente {name}"));
            continue;
        };
        let data = std::fs::read(p).unwrap();
        let orig = Font::from_bytes(data.clone(), 0).unwrap();
        // Rangos de las tablas interesantes para mutar.
        let tags: Vec<Tag> = orig.table_tags();
        let mut ranges = Vec::new();
        for t in &tags {
            if let Some(tb) = orig.table(*t) {
                let off = tb.as_ptr() as usize - orig.data().as_ptr() as usize;
                ranges.push((off, tb.len().min(1 << 20)));
            }
        }
        let mut seed = 0xC0FF_EE11u32 ^ name.len() as u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let t0 = std::time::Instant::now();
        for _ in 0..iters {
            let mut m = data.clone();
            let (off, len) = ranges[next() as usize % ranges.len()];
            if len == 0 {
                continue;
            }
            for _ in 0..(1 + next() % 16) {
                let p = off + next() as usize % len;
                m[p] = next() as u8;
            }
            if let Ok(f) = Font::from_bytes(m, 0) {
                exercise(&f, &mut r);
            }
        }
        eprintln!("{name}: {iters} mutaciones en {:?}", t0.elapsed());
    }
    // Basura y truncados.
    for n in [0usize, 4, 12, 13, 100] {
        let _ = Font::from_bytes(vec![0x00, 0x01, 0x00, 0x00].into_iter().cycle().take(n).collect(), 0);
        let _ = Font::from_bytes(b"ttcf".iter().copied().cycle().take(n).collect(), 3);
        let _ = Font::from_bytes(b"wOFF".iter().copied().cycle().take(n).collect(), 0);
        let _ = Font::from_bytes(b"wOF2".iter().copied().cycle().take(n).collect(), 0);
    }
    assert_eq!(face_count(&[]), 0);
}
