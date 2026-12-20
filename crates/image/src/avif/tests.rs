//! Archivos AVIF pequenos generados aqui mismo (sin datos de terceros) y un decodificador de AV1
//! de mentira: el "flujo" de cada imagen es `[Y, U, V]` y da planos de ese color.

use super::*;
use crate::{decode, detect, read_info};

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = ((version as u32) << 24 | flags).to_be_bytes().to_vec();
    b.extend_from_slice(body);
    bx(kind, &b)
}

fn ispe(w: u32, h: u32) -> Vec<u8> {
    let mut b = w.to_be_bytes().to_vec();
    b.extend_from_slice(&h.to_be_bytes());
    full(b"ispe", 0, 0, &b)
}

/// `av1C` de 8 bits 4:2:0 (o lo que se pida).
fn av1c(depth: u8, mono: bool, sub: (bool, bool)) -> Vec<u8> {
    let high = depth > 8;
    let b2 = (high as u8) << 6 | ((depth == 12) as u8) << 5 | (mono as u8) << 4 | (sub.0 as u8) << 3 | (sub.1 as u8) << 2;
    bx(b"av1C", &[0x81, 0x00, b2, 0x00])
}

fn nclx(matrix: u16, full_range: bool) -> Vec<u8> {
    let mut b = b"nclx".to_vec();
    for v in [1u16, 13, matrix] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.push((full_range as u8) << 7);
    bx(b"colr", &b)
}

fn aux_alpha() -> Vec<u8> {
    full(b"auxC", 0, 0, b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0")
}

#[derive(Clone)]
struct Item {
    id: u32,
    kind: [u8; 4],
    data: Vec<u8>,
    props: Vec<(Vec<u8>, bool)>,
}

fn av01(id: u32, w: u32, h: u32, yuv: [u8; 3]) -> Item {
    Item { id, kind: *b"av01", data: yuv.to_vec(), props: vec![(ispe(w, h), false), (av1c(8, false, (true, true)), true)] }
}

#[derive(Clone)]
struct File {
    brands: Vec<[u8; 4]>,
    primary: u32,
    items: Vec<Item>,
    refs: Vec<([u8; 4], u32, Vec<u32>)>,
    /// Cajas de mas al final del nivel superior (p. ej. `moov`).
    extra: Vec<Vec<u8>>,
}

impl File {
    fn new(items: Vec<Item>) -> File {
        File { brands: vec![*b"avif", *b"mif1", *b"miaf"], primary: items[0].id, items, refs: vec![], extra: vec![] }
    }

    fn meta(&self, mdat_start: u32) -> Vec<u8> {
        let mut inner = full(b"hdlr", 0, 0, &[0, 0, 0, 0, b'p', b'i', b'c', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        inner.extend(full(b"pitm", 0, 0, &(self.primary as u16).to_be_bytes()));
        // iloc v0: offset y longitud de 4 bytes, sin base.
        let mut loc = vec![0x44, 0x00];
        loc.extend_from_slice(&(self.items.len() as u16).to_be_bytes());
        let mut off = mdat_start;
        for it in &self.items {
            loc.extend_from_slice(&(it.id as u16).to_be_bytes());
            loc.extend_from_slice(&[0, 0, 0, 1]);
            loc.extend_from_slice(&off.to_be_bytes());
            loc.extend_from_slice(&(it.data.len() as u32).to_be_bytes());
            off += it.data.len() as u32;
        }
        inner.extend(full(b"iloc", 0, 0, &loc));
        let mut iinf = (self.items.len() as u16).to_be_bytes().to_vec();
        for it in &self.items {
            let mut e = (it.id as u16).to_be_bytes().to_vec();
            e.extend_from_slice(&[0, 0]);
            e.extend_from_slice(&it.kind);
            e.push(0);
            iinf.extend(full(b"infe", 2, 0, &e));
        }
        inner.extend(full(b"iinf", 0, 0, &iinf));
        if !self.refs.is_empty() {
            let mut r = Vec::new();
            for (kind, from, to) in &self.refs {
                let mut b = (*from as u16).to_be_bytes().to_vec();
                b.extend_from_slice(&(to.len() as u16).to_be_bytes());
                for t in to {
                    b.extend_from_slice(&(*t as u16).to_be_bytes());
                }
                r.extend(bx(kind, &b));
            }
            inner.extend(full(b"iref", 0, 0, &r));
        }
        let mut ipco = Vec::new();
        let mut ipma = (self.items.len() as u32).to_be_bytes().to_vec();
        let mut index = 1u8;
        for it in &self.items {
            ipma.extend_from_slice(&(it.id as u16).to_be_bytes());
            ipma.push(it.props.len() as u8);
            for (p, essential) in &it.props {
                ipco.extend_from_slice(p);
                ipma.push(index | (*essential as u8) << 7);
                index += 1;
            }
        }
        let mut iprp = bx(b"ipco", &ipco);
        iprp.extend(full(b"ipma", 0, 0, &ipma));
        inner.extend(bx(b"iprp", &iprp));
        full(b"meta", 0, 0, &inner)
    }

    fn build(&self) -> Vec<u8> {
        let mut ftyp = self.brands[0].to_vec();
        ftyp.extend_from_slice(&[0, 0, 0, 0]);
        for b in &self.brands {
            ftyp.extend_from_slice(b);
        }
        let ftyp = bx(b"ftyp", &ftyp);
        let probe = self.meta(0).len();
        let start = (ftyp.len() + probe + 8) as u32;
        let mut out = ftyp;
        out.extend(self.meta(start));
        let data: Vec<u8> = self.items.iter().flat_map(|i| i.data.clone()).collect();
        out.extend(bx(b"mdat", &data));
        for e in &self.extra {
            out.extend_from_slice(e);
        }
        out
    }
}

/// Decodificador de mentira: planos del tamano y formato declarados, del color `[Y, U, V]`.
fn fake(t: &Tile, _: &Limits) -> Result<Planes, Error> {
    let [y, u, v] = <[u8; 3]>::try_from(&t.data[..]).map_err(|_| Error::Corrupt("flujo de prueba"))?;
    let c = &t.config;
    let mut p = Planes {
        width: t.width,
        height: t.height,
        depth: c.depth,
        mono: c.monochrome,
        sub_x: c.sub_x,
        sub_y: c.sub_y,
        full_range: true,
        cicp: None,
        y: vec![y as u16; (t.width * t.height) as usize],
        u: vec![],
        v: vec![],
    };
    if !p.mono {
        let (cw, ch) = p.chroma_size();
        p.u = vec![u as u16; (cw * ch) as usize];
        p.v = vec![v as u16; (cw * ch) as usize];
    }
    Ok(p)
}

fn lim() -> Limits {
    Limits { max_pixels: 1 << 20, max_bytes: 16 << 20, max_dimension: 4096 }
}

fn run(file: &[u8]) -> Result<Image, Error> {
    decode_with(file, &lim(), &mut fake)
}

/// Pixel (x, y) de una imagen.
fn at(img: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    img.rgba[i..i + 4].try_into().unwrap()
}

#[test]
fn single_image_info_and_decode() {
    let f = File::new(vec![av01(1, 7, 5, [128, 128, 128])]).build();
    assert_eq!(detect(&f), Some(Format::Avif));
    let i = info(&f).unwrap();
    assert_eq!((i.format, i.width, i.height, i.has_alpha, i.animated), (Format::Avif, 7, 5, false, false));
    // Sin decodificador de AV1, el error de siempre, tambien al pedir el tamano (la pagina ve
    // `error`, no una imagen vacia).
    assert_eq!(decode(&f, &lim()).unwrap_err(), Error::Unsupported("AV1"));
    assert_eq!(read_info(&f).unwrap_err(), Error::Unsupported("AV1"));
    let img = run(&f).unwrap();
    assert_eq!((img.width, img.height), (7, 5));
    assert!(img.rgba.chunks(4).all(|p| p == [128, 128, 128, 255]));
}

/// Sin `colr`, el color es el del flujo (o el de AVIF por defecto); con `colr`, manda `colr`.
#[test]
fn colour_comes_from_colr() {
    // Y=76, Cb=85, Cr=255: rojo en BT.601 completo (la matriz por defecto).
    let mut it = av01(1, 2, 2, [76, 85, 255]);
    let red = at(&run(&File::new(vec![it.clone()]).build()).unwrap(), 0, 0);
    assert_eq!(red, [254, 0, 0, 255]);
    // Identidad: R = V, G = Y, B = U.
    it.props.push((nclx(0, true), false));
    assert_eq!(at(&run(&File::new(vec![it.clone()]).build()).unwrap(), 0, 0), [255, 76, 85, 255]);
    // Rango limitado: Y=16 es negro.
    let mut black = av01(1, 2, 2, [16, 128, 128]);
    black.props.push((nclx(6, false), false));
    assert_eq!(at(&run(&File::new(vec![black]).build()).unwrap(), 1, 1), [0, 0, 0, 255]);
    // 10 bits y monocromo, segun av1C.
    let mut mono = av01(1, 2, 2, [255, 0, 0]);
    mono.props[1] = (av1c(10, true, (true, true)), true);
    assert_eq!(at(&run(&File::new(vec![mono]).build()).unwrap(), 0, 0), [64, 64, 64, 255]);
}

#[test]
fn alpha_item() {
    let color = av01(1, 4, 4, [235, 128, 128]);
    let mut alpha = av01(2, 4, 4, [128, 0, 0]);
    alpha.props = vec![(ispe(4, 4), false), (av1c(8, true, (true, true)), true), (aux_alpha(), true)];
    let mut f = File::new(vec![color.clone(), alpha.clone()]);
    f.refs.push((*b"auxl", 2, vec![1]));
    let bytes = f.build();
    assert!(info(&bytes).unwrap().has_alpha);
    // Sin `prem`: se premultiplica (235 en rango completo es 235; por 128/255 da 118).
    assert_eq!(at(&run(&bytes).unwrap(), 3, 3), [118, 118, 118, 128]);
    // Con `prem`, el color ya viene premultiplicado: solo se acota al alfa.
    f.refs.push((*b"prem", 1, vec![2]));
    assert_eq!(at(&run(&f.build()).unwrap(), 0, 0), [128, 128, 128, 128]);
    // Un alfa de otro tamano no vale.
    alpha.props[0] = (ispe(4, 3), false);
    let mut f = File::new(vec![color, alpha]);
    f.refs.push((*b"auxl", 2, vec![1]));
    assert!(matches!(run(&f.build()), Err(Error::Corrupt(_))));
}

/// Mosaico de 2x2 teselas de 4x4 en un lienzo de 7x6: cada tesela en su sitio, recortada.
fn grid_file(out: (u32, u32), tiles: [[u8; 3]; 4]) -> File {
    let mut g = Item { id: 10, kind: *b"grid", data: vec![0, 0, 1, 1], props: vec![(ispe(out.0, out.1), false)] };
    g.data.extend_from_slice(&(out.0 as u16).to_be_bytes());
    g.data.extend_from_slice(&(out.1 as u16).to_be_bytes());
    let mut items = vec![g];
    for (i, c) in tiles.iter().enumerate() {
        items.push(av01(i as u32 + 1, 4, 4, *c));
    }
    let mut f = File::new(items);
    f.refs.push((*b"dimg", 10, vec![1, 2, 3, 4]));
    f
}

#[test]
fn grid() {
    // Identidad: el color es (V, Y, U); cada tesela, un rojo distinto.
    let mut f = grid_file((7, 6), [[0, 0, 10], [0, 0, 20], [0, 0, 30], [0, 0, 40]]);
    f.items[0].props.push((nclx(0, true), false));
    let bytes = f.build();
    assert_eq!((info(&bytes).unwrap().width, info(&bytes).unwrap().height), (7, 6));
    let img = run(&bytes).unwrap();
    assert_eq!((img.width, img.height), (7, 6));
    assert_eq!([at(&img, 0, 0)[0], at(&img, 6, 0)[0], at(&img, 0, 5)[0], at(&img, 6, 5)[0]], [10, 20, 30, 40]);
    assert_eq!([at(&img, 3, 3)[0], at(&img, 4, 3)[0], at(&img, 3, 4)[0]], [10, 20, 30]);
    // Teselas que no cubren el lienzo, o que sobran.
    for out in [(9, 6), (7, 9), (4, 6), (7, 4)] {
        assert!(matches!(run(&grid_file(out, [[0; 3]; 4]).build()), Err(Error::Corrupt(_))), "{out:?}");
    }
    // Una tesela de otro tamano.
    let mut f = grid_file((7, 6), [[0; 3]; 4]);
    f.items[3].props[0] = (ispe(4, 3), false);
    assert!(matches!(run(&f.build()), Err(Error::Corrupt(_))));
    // Teselas que faltan.
    let mut f = grid_file((7, 6), [[0; 3]; 4]);
    f.refs[0].2.pop();
    assert!(matches!(run(&f.build()), Err(Error::Corrupt(_))));
}

/// `clap`, `irot` e `imir`, en el orden de `ipma`, sobre un mosaico con una tesela de cada color.
#[test]
fn transforms() {
    let colors = [[0, 0, 10], [0, 0, 20], [0, 0, 30], [0, 0, 40]];
    let base = || {
        let mut f = grid_file((8, 8), colors);
        f.items[0].props.push((nclx(0, true), false));
        f
    };
    let corners = |img: &Image| [at(img, 0, 0)[0], at(img, img.width - 1, 0)[0], at(img, 0, img.height - 1)[0], at(img, img.width - 1, img.height - 1)[0]];
    // Un cuarto de vuelta a la izquierda: lo de arriba a la derecha pasa arriba a la izquierda.
    let mut f = base();
    f.items[0].props.push((bx(b"irot", &[1]), true));
    assert_eq!(corners(&run(&f.build()).unwrap()), [20, 40, 10, 30]);
    // Espejo sobre el eje vertical: izquierda y derecha.
    let mut f = base();
    f.items[0].props.push((bx(b"imir", &[0]), true));
    assert_eq!(corners(&run(&f.build()).unwrap()), [20, 10, 40, 30]);
    let mut f = base();
    f.items[0].props.push((bx(b"imir", &[1]), true));
    assert_eq!(corners(&run(&f.build()).unwrap()), [30, 40, 10, 20]);
    // Recorte de 6x2 centrado y desplazado 2 hacia abajo: filas 5 y 6, columnas 1 a 6.
    let mut clap = Vec::new();
    for v in [6u32, 1, 2, 1, 0, 1, 2, 1] {
        clap.extend_from_slice(&v.to_be_bytes());
    }
    let mut f = base();
    f.items[0].props.push((bx(b"clap", &clap), true));
    f.items[0].props.push((bx(b"irot", &[3]), true));
    let bytes = f.build();
    let i = info(&bytes).unwrap();
    assert_eq!((i.width, i.height), (2, 6));
    let img = run(&bytes).unwrap();
    assert_eq!((img.width, img.height), (2, 6));
    // Tres cuartos de vuelta a la izquierda (uno a la derecha): la columna izquierda del recorte
    // (de la tesela 30) queda arriba.
    assert_eq!(corners(&img), [30, 30, 40, 40]);
    // Recorte fuera de la imagen o no entero.
    let mut bad = Vec::new();
    for v in [20u32, 1, 2, 1, 0, 1, 0, 1] {
        bad.extend_from_slice(&v.to_be_bytes());
    }
    let mut f = base();
    f.items[0].props.push((bx(b"clap", &bad), true));
    assert!(info(&f.build()).is_err());
    // Repetida.
    let mut f = base();
    f.items[0].props.push((bx(b"irot", &[1]), true));
    f.items[0].props.push((bx(b"irot", &[1]), true));
    assert!(info(&f.build()).is_err());
}

#[test]
fn animated_sequence_shows_the_still_image() {
    let mut f = File::new(vec![av01(1, 3, 3, [0, 128, 128])]);
    f.brands = vec![*b"avis", *b"avif", *b"msf1"];
    f.extra.push(bx(b"moov", &[]));
    let bytes = f.build();
    assert!(info(&bytes).unwrap().animated);
    assert_eq!(run(&bytes).unwrap().width, 3);
}

/// Lo que el contenedor no permite o supera los topes da error, nunca panico ni reservas grandes.
#[test]
fn hostile_containers() {
    let ok = File::new(vec![av01(1, 4, 4, [0, 128, 128])]);
    // Propiedad esencial desconocida; desconocida no esencial se ignora.
    let mut f = ok.clone();
    f.items[0].props.push((bx(b"zzzz", &[1, 2]), true));
    assert_eq!(run(&f.build()).unwrap_err(), Error::Unsupported("propiedad esencial desconocida"));
    f.items[0].props.last_mut().unwrap().1 = false;
    assert!(run(&f.build()).is_ok());
    // pixi que no coincide con av1C.
    let mut f = ok.clone();
    f.items[0].props.push((full(b"pixi", 0, 0, &[3, 10, 10, 10]), false));
    assert!(matches!(run(&f.build()), Err(Error::Corrupt(_))));
    // Sin ispe o sin av1C.
    let mut f = ok.clone();
    f.items[0].props.remove(0);
    assert!(info(&f.build()).is_err());
    let mut f = ok.clone();
    f.items[0].props.remove(1);
    assert!(info(&f.build()).is_err());
    // Dimensiones por encima de los limites: falla antes de decodificar.
    let mut f = ok.clone();
    f.items[0].props[0] = (ispe(30000, 30000), false);
    let bytes = f.build();
    assert_eq!(info(&bytes).unwrap().width, 30000);
    let mut called = false;
    let r = decode_with(&bytes, &lim(), &mut |t, l| {
        called = true;
        fake(t, l)
    });
    assert_eq!(r.unwrap_err(), Error::TooLarge);
    assert!(!called);
    // Un decodificador que entrega otro tamano o planos cortos.
    let mut short = |t: &Tile, l: &Limits| {
        let mut p = fake(t, l)?;
        p.u.pop();
        Ok(p)
    };
    assert!(decode_with(&ok.build(), &lim(), &mut short).is_err());
    let mut other = |t: &Tile, l: &Limits| {
        let mut p = fake(t, l)?;
        p.width -= 1;
        Ok(p)
    };
    assert!(decode_with(&ok.build(), &lim(), &mut other).is_err());
    // Demasiadas teselas.
    let mut g = Item { id: 10, kind: *b"grid", data: vec![0, 0, 20, 20, 0, 84, 0, 84], props: vec![] };
    g.props.push((ispe(84, 84), false));
    let mut items = vec![g];
    items.push(av01(1, 4, 4, [0; 3]));
    let mut f = File::new(items);
    f.refs.push((*b"dimg", 10, vec![1; 441]));
    assert_eq!(info(&f.build()).unwrap_err(), Error::Unsupported("demasiadas teselas"));
    // Teselas que repiten los mismos datos: no suman mas que el archivo.
    let mut f = grid_file((8, 8), [[0; 3]; 4]);
    f.items[1].data = vec![0; 4000];
    f.refs[0].2 = vec![1, 1, 1, 1];
    assert!(matches!(info(&f.build()), Err(Error::Corrupt(_))));
    // Referencias que forman un ciclo o apuntan a si mismas: el grid no admite teselas grid.
    let mut f = grid_file((8, 8), [[0; 3]; 4]);
    f.refs[0].2 = vec![10, 10, 10, 10];
    assert!(info(&f.build()).is_err());
    // Cajas sin fin de anidamiento y demasiadas cajas.
    let mut deep = bx(b"free", &[]);
    for _ in 0..20 {
        deep = bx(b"iprp", &deep);
    }
    let mut f = ok.clone();
    f.extra.push(deep);
    assert!(info(&f.build()).is_ok(), "fuera de meta no se miran");
    let mut many = Vec::new();
    for _ in 0..MAX_BOXES {
        many.extend(bx(b"free", &[]));
    }
    let mut f = ok.clone();
    f.extra.push(many);
    assert_eq!(info(&f.build()).unwrap_err(), Error::Corrupt("demasiadas cajas"));
    // Truncado en cualquier punto: error, sin panico.
    let bytes = ok.build();
    for n in 0..bytes.len() {
        assert!(info(&bytes[..n]).is_err(), "{n}");
    }
    // ICC demasiado grande.
    let mut f = ok.clone();
    let mut icc = b"prof".to_vec();
    icc.resize(MAX_ICC + 8, 0);
    f.items[0].props.push((bx(b"colr", &icc), false));
    assert_eq!(info(&f.build()).unwrap_err(), Error::Unsupported("perfil ICC demasiado grande"));
}

/// Mutaciones al azar (con semilla fija) de archivos validos: nunca panico, y lo que sale
/// respeta los limites.
#[test]
fn fuzz_containers() {
    let iters: u32 = std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(3000);
    let mut alpha = av01(5, 8, 8, [99, 0, 0]);
    alpha.props = vec![(ispe(8, 8), false), (av1c(8, true, (true, true)), true), (aux_alpha(), true)];
    let mut with_alpha = grid_file((8, 8), [[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]]);
    with_alpha.items.push(alpha);
    with_alpha.refs.push((*b"auxl", 5, vec![10]));
    with_alpha.items[0].props.push((bx(b"irot", &[1]), true));
    let seeds = [File::new(vec![av01(1, 7, 5, [128, 128, 128])]).build(), with_alpha.build()];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let l = lim();
    for i in 0..iters {
        let mut m = seeds[i as usize % 2].clone();
        match next() % 4 {
            0 => {
                for _ in 0..1 + next() % 4 {
                    let p = next() as usize % m.len();
                    m[p] ^= 1 << (next() % 8);
                }
            }
            1 => {
                let p = next() as usize % m.len();
                m[p] = [0, 0xff, 0x7f, 0x80][next() as usize % 4];
            }
            2 => {
                let n = next() as usize % m.len();
                m.truncate(n);
            }
            _ => {
                // Un tamano de caja cualquiera.
                let p = next() as usize % (m.len() - 4);
                m[p..p + 4].copy_from_slice(&(next() as u32).to_be_bytes());
            }
        }
        let _ = info(&m);
        if let Ok(img) = decode_with(&m, &l, &mut fake) {
            assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
            l.check(img.width, img.height).unwrap();
        }
    }
}
