//! Programas de fuente minimos hechos en las pruebas: un TrueType y un CFF con dos glifos ('A' un
//! cuadrado de 500x700 y 'B' un triangulo), sin datos de terceros.

fn be16(v: i32) -> [u8; 2] {
    (v as i16 as u16).to_be_bytes()
}

/// Glifo `glyf` simple de un contorno con puntos sobre la curva.
fn glyf_contour(pts: &[(i32, i32)]) -> Vec<u8> {
    let (xmin, xmax) = (pts.iter().map(|p| p.0).min().unwrap(), pts.iter().map(|p| p.0).max().unwrap());
    let (ymin, ymax) = (pts.iter().map(|p| p.1).min().unwrap(), pts.iter().map(|p| p.1).max().unwrap());
    let mut g = Vec::new();
    for v in [1, xmin, ymin, xmax, ymax, pts.len() as i32 - 1, 0] {
        g.extend_from_slice(&be16(v));
    }
    g.extend(std::iter::repeat_n(1u8, pts.len()));
    let (mut px, mut py) = (0, 0);
    for p in pts {
        g.extend_from_slice(&be16(p.0 - px));
        px = p.0;
    }
    for p in pts {
        g.extend_from_slice(&be16(p.1 - py));
        py = p.1;
    }
    if g.len() % 2 == 1 {
        g.push(0);
    }
    g
}

fn sfnt(tag0: &[u8; 4], mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = tag0.to_vec();
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut off = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        off += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    out
}

/// TrueType con cmap (3,1): 'A' -> 1, 'B' -> 2; unidades por em 1000, avance 600.
pub fn truetype() -> Vec<u8> {
    let glyphs = [Vec::new(), glyf_contour(&[(0, 0), (500, 0), (500, 700), (0, 700)]), glyf_contour(&[(0, 0), (500, 0), (250, 700)])];
    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    for g in &glyphs {
        loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());
        glyf.extend_from_slice(g);
    }
    loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800u16.to_be_bytes());
    hhea[34..36].copy_from_slice(&3u16.to_be_bytes());
    let mut hmtx = Vec::new();
    for _ in 0..3 {
        hmtx.extend_from_slice(&600u16.to_be_bytes());
        hmtx.extend_from_slice(&0u16.to_be_bytes());
    }
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&3u16.to_be_bytes());
    // cmap formato 4: un segmento 'A'..'B' con delta y el de cierre.
    let seg: Vec<u8> = [4u16, 32, 0, 4, 4, 1, 0, 0x42, 0xFFFF, 0, 0x41, 0xFFFF, (1i32 - 0x41) as u16, 1, 0, 0].iter().flat_map(|v| v.to_be_bytes()).collect();
    let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
    cmap.extend_from_slice(&seg);
    sfnt(
        &0x0001_0000u32.to_be_bytes(),
        vec![(*b"cmap", cmap), (*b"glyf", glyf), (*b"head", head), (*b"hhea", hhea), (*b"hmtx", hmtx), (*b"loca", loca), (*b"maxp", maxp)],
    )
}

fn cff_num(v: i32, out: &mut Vec<u8>) {
    if (-107..=107).contains(&v) {
        out.push((v + 139) as u8);
    } else {
        out.push(28);
        out.extend_from_slice(&be16(v));
    }
}

fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = (items.len() as u16).to_be_bytes().to_vec();
    if items.is_empty() {
        return out;
    }
    out.push(2);
    let mut off = 1u16;
    out.extend_from_slice(&off.to_be_bytes());
    for it in items {
        off += it.len() as u16;
        out.extend_from_slice(&off.to_be_bytes());
    }
    for it in items {
        out.extend_from_slice(it);
    }
    out
}

/// CFF desnudo (`Type1C`) con charset de nombres estandar ('A' SID 34, 'B' SID 35) y la
/// codificacion estandar.
pub fn cff() -> Vec<u8> {
    let path = |pts: &[(i32, i32)]| -> Vec<u8> {
        let mut cs = Vec::new();
        let (mut x, mut y) = (0, 0);
        for (i, p) in pts.iter().enumerate() {
            cff_num(p.0 - x, &mut cs);
            cff_num(p.1 - y, &mut cs);
            cs.push(if i == 0 { 21 } else { 5 });
            (x, y) = *p;
        }
        cs.push(14);
        cs
    };
    let charstrings = index(&[vec![14], path(&[(0, 0), (500, 0), (500, 700), (0, 700)]), path(&[(0, 0), (500, 0), (250, 700)])]);
    let charset = vec![0u8, 0, 34, 0, 35];
    let names = index(&[b"T".to_vec()]);
    let strings = index(&[]);
    let gsubrs = index(&[]);
    // El DICT superior con enteros de 5 bytes para que su tamano no dependa de los valores.
    let top_len = 3 * 5 + 3 + 5;
    let top_index_len = 2 + 1 + 2 * 2 + top_len;
    let base = 4 + names.len() + top_index_len + strings.len() + gsubrs.len();
    let charset_off = base;
    let cs_off = charset_off + charset.len();
    let private_off = cs_off + charstrings.len();
    let mut top = Vec::new();
    for (v, op) in [(charset_off, 15u8), (cs_off, 17u8)] {
        top.push(29);
        top.extend_from_slice(&(v as i32).to_be_bytes());
        top.push(op);
    }
    // Private: tamano 0 en `private_off`.
    top.push(29);
    top.extend_from_slice(&0i32.to_be_bytes());
    top.push(29);
    top.extend_from_slice(&(private_off as i32).to_be_bytes());
    top.push(18);
    assert_eq!(top.len(), top_len);
    let mut out = vec![1, 0, 4, 2];
    out.extend_from_slice(&names);
    out.extend_from_slice(&index(&[top]));
    out.extend_from_slice(&strings);
    out.extend_from_slice(&gsubrs);
    assert_eq!(out.len(), charset_off);
    out.extend_from_slice(&charset);
    out.extend_from_slice(&charstrings);
    out
}
