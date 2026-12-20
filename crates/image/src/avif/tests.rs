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
                // `REF!` y un indice: la misma propiedad que otro elemento.
                if let Some(&[i]) = p.strip_prefix(b"REF!") {
                    ipma.push(i | (*essential as u8) << 7);
                    continue;
                }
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
    // Tres bytes no son un flujo AV1: `read_info` lo ve en las cabeceras.
    assert!(read_info(&f).is_err());
    assert!(decode(&f, &lim()).is_err());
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

/// `clap` con desplazamientos negativos y tamanos nulos.
#[test]
fn clap_signed_offsets_and_empty_sizes() {
    // Desplazamiento de -2 sobre un recorte del tamano entero: sale por la izquierda.
    assert!(clap([8, 1, 8, 1, (-2i32) as u32, 1, 0, 1], 8, 8).is_err());
    // -1 sobre un recorte de 6 de ancho: izquierda = -1 + (8 - 6) / 2 = 0.
    assert_eq!(clap([6, 1, 8, 1, (-1i32) as u32, 1, 0, 1], 8, 8).unwrap(), Transform::Crop(0, 0, 6, 8));
    // Ancho nulo.
    assert!(clap([0, 1, 8, 1, 0, 1, 0, 1], 8, 8).is_err());
    assert!(clap([8, 1, 0, 1, 0, 1, 0, 1], 8, 8).is_err());
    // Por arriba, igual.
    assert!(clap([8, 1, 8, 1, 0, 1, (-2i32) as u32, 1], 8, 8).is_err());
    assert_eq!(clap([8, 1, 6, 1, 0, 1, 1, 1], 8, 8).unwrap(), Transform::Crop(0, 2, 8, 6));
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
    // Espejo, `mode` 0: arriba por abajo (ISO/IEC 23008-12:2022, 6.5.12; asi lo escriben libavif
    // y las imagenes de muestra `mirror-vertical`).
    let mut f = base();
    f.items[0].props.push((bx(b"imir", &[0]), true));
    assert_eq!(corners(&run(&f.build()).unwrap()), [30, 40, 10, 20]);
    // `mode` 1: izquierda por derecha.
    let mut f = base();
    f.items[0].props.push((bx(b"imir", &[1]), true));
    assert_eq!(corners(&run(&f.build()).unwrap()), [20, 10, 40, 30]);
    // Recorte de 6x2 arriba a la izquierda (desplazamientos -1 y -3 desde el centro): filas 0 y
    // 1, columnas 0 a 5.
    let clap_box = |v: [i32; 8]| {
        let mut c = Vec::new();
        for x in v {
            c.extend_from_slice(&x.to_be_bytes());
        }
        bx(b"clap", &c)
    };
    let mut f = base();
    f.items[0].props.push((clap_box([6, 1, 2, 1, -1, 1, -3, 1]), true));
    f.items[0].props.push((bx(b"irot", &[3]), true));
    let bytes = f.build();
    let i = info(&bytes).unwrap();
    assert_eq!((i.width, i.height), (2, 6));
    let img = run(&bytes).unwrap();
    assert_eq!((img.width, img.height), (2, 6));
    // Tres cuartos de vuelta a la izquierda (uno a la derecha): la columna izquierda del recorte
    // queda arriba, y la tesela 20 abajo.
    assert_eq!(corners(&img), [10, 10, 20, 20]);
    // Como Chrome: un recorte que no empieza en (0, 0) (centrado, desplazado o no entero) o que
    // sale de la imagen se ignora y se ve la imagen entera.
    for v in [[6, 1, 2, 1, 0, 1, 2, 1], [6, 1, 2, 1, 1, 1, 3, 1], [5, 1, 8, 1, 0, 1, 0, 1], [20, 1, 2, 1, 0, 1, 0, 1], [0, 1, 8, 1, 0, 1, 0, 1]] {
        let mut f = base();
        f.items[0].props.push((clap_box(v), true));
        let bytes = f.build();
        let i = info(&bytes).unwrap();
        assert_eq!((i.width, i.height), (8, 8), "{v:?}");
        assert_eq!(corners(&run(&bytes).unwrap()), [10, 20, 30, 40], "{v:?}");
    }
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
        match next() % 6 {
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
            3 => {
                // Un tamano de caja cualquiera.
                let p = next() as usize % (m.len() - 4);
                m[p..p + 4].copy_from_slice(&(next() as u32).to_be_bytes());
            }
            4 => {
                // Un campo de 64 bits cualquiera, o cerca del maximo (largesize, base de iloc).
                let p = next() as usize % (m.len() - 8);
                let v = if next() % 2 == 0 { next() } else { u64::MAX - next() % 64 };
                m[p..p + 8].copy_from_slice(&v.to_be_bytes());
            }
            _ => {
                // Una caja con largesize, al final o en cualquier sitio.
                let v = if next() % 2 == 0 { next() } else { u64::MAX - next() % 64 };
                let mut b = 1u32.to_be_bytes().to_vec();
                b.extend_from_slice(b"free");
                b.extend_from_slice(&v.to_be_bytes());
                b.extend_from_slice(&[0; 8]);
                let p = if next() % 2 == 0 { m.len() } else { next() as usize % m.len() };
                m.splice(p..p, b);
            }
        }
        let _ = info(&m);
        if let Ok(img) = decode_with(&m, &l, &mut fake) {
            assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
            l.check(img.width, img.height).unwrap();
        }
    }
}

// ---- topes, uno a uno, con su error ----

/// Cuerpo de `meta` con `hdlr` y `pitm` y las cajas `extra`, ya analizado.
fn meta_of(extra: &[u8]) -> Result<(), Error> {
    let mut inner = full(b"hdlr", 0, 0, &[0, 0, 0, 0, b'p', b'i', b'c', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    inner.extend(full(b"pitm", 0, 0, &1u16.to_be_bytes()));
    inner.extend_from_slice(extra);
    let meta = full(b"meta", 0, 0, &inner);
    parse_meta(&meta[8..], &mut Budget { boxes: 0 }).map(|_| ())
}

fn infe(id: u16) -> Vec<u8> {
    let mut e = id.to_be_bytes().to_vec();
    e.extend_from_slice(&[0, 0]);
    e.extend_from_slice(b"av01");
    e.push(0);
    full(b"infe", 2, 0, &e)
}

/// `iloc` v1 con campos de 8 bytes: (id, base, trozos).
/// Elemento de `iloc`: id, base y trozos (desplazamiento, longitud).
type LocItem = (u16, u64, Vec<(u64, u64)>);

fn iloc(items: &[LocItem]) -> Vec<u8> {
    let mut b = vec![0x88, 0x80];
    b.extend_from_slice(&(items.len() as u16).to_be_bytes());
    for (id, base, extents) in items {
        b.extend_from_slice(&id.to_be_bytes());
        b.extend_from_slice(&[0, 0, 0, 0]);
        b.extend_from_slice(&base.to_be_bytes());
        b.extend_from_slice(&(extents.len() as u16).to_be_bytes());
        for (o, l) in extents {
            b.extend_from_slice(&o.to_be_bytes());
            b.extend_from_slice(&l.to_be_bytes());
        }
    }
    full(b"iloc", 1, 0, &b)
}

/// `ipma` con indices de 15 bits: (id, propiedades).
fn ipma(items: &[(u16, Vec<u16>)]) -> Vec<u8> {
    let mut b = (items.len() as u32).to_be_bytes().to_vec();
    for (id, props) in items {
        b.extend_from_slice(&id.to_be_bytes());
        b.push(props.len() as u8);
        for p in props {
            b.extend_from_slice(&p.to_be_bytes());
        }
    }
    full(b"ipma", 0, 1, &b)
}

#[test]
fn item_limits() {
    // iinf: la cuenta declarada y las cajas `infe` de verdad.
    let mut b = ((MAX_ITEMS + 1) as u16).to_be_bytes().to_vec();
    b.extend(infe(1));
    assert_eq!(meta_of(&full(b"iinf", 0, 0, &b)), Err(Error::Corrupt("demasiados elementos")));
    let mut b = (MAX_ITEMS as u16).to_be_bytes().to_vec();
    for id in 0..MAX_ITEMS as u16 {
        b.extend(infe(id + 1));
    }
    assert_eq!(meta_of(&full(b"iinf", 0, 0, &b)), Ok(()));
    b.extend(infe(MAX_ITEMS as u16 + 1));
    assert_eq!(meta_of(&full(b"iinf", 0, 0, &b)), Err(Error::Corrupt("demasiados elementos")));
    // iloc: elementos y trozos.
    let many: Vec<_> = (0..=MAX_ITEMS as u16).map(|i| (i + 1, 0, vec![(0, 1)])).collect();
    assert_eq!(meta_of(&iloc(&many)), Err(Error::Corrupt("demasiados elementos en iloc")));
    assert_eq!(meta_of(&iloc(&many[..MAX_ITEMS])), Ok(()));
    assert_eq!(meta_of(&iloc(&[(1, 0, vec![(0, 1); MAX_EXTENTS])])), Ok(()));
    assert_eq!(meta_of(&iloc(&[(1, 0, vec![(0, 1); MAX_EXTENTS + 1])])), Err(Error::Corrupt("trozos de un elemento")));
    // ipma: elementos y propiedades por elemento, tambien repartidas en dos entradas.
    let many: Vec<_> = (0..=MAX_ITEMS as u16).map(|i| (i + 1, vec![])).collect();
    assert_eq!(meta_of(&bx(b"iprp", &ipma(&many))), Err(Error::Corrupt("demasiados elementos en ipma")));
    assert_eq!(meta_of(&bx(b"iprp", &ipma(&many[..MAX_ITEMS]))), Ok(()));
    let props: Vec<u16> = (1..=MAX_ASSOCIATIONS as u16).collect();
    assert_eq!(meta_of(&bx(b"iprp", &ipma(&[(1, props.clone())]))), Ok(()));
    let split = ipma(&[(1, props.clone()), (1, vec![1])]);
    assert_eq!(meta_of(&bx(b"iprp", &split)), Err(Error::Corrupt("demasiadas propiedades de un elemento")));
}

#[test]
fn property_and_reference_limits() {
    let free = ispe(1, 1);
    let ipco = |n: usize| bx(b"iprp", &bx(b"ipco", &free.repeat(n)));
    assert_eq!(meta_of(&ipco(MAX_PROPERTIES)), Ok(()));
    assert_eq!(meta_of(&ipco(MAX_PROPERTIES + 1)), Err(Error::Corrupt("demasiadas propiedades")));
    // iref: los destinos se suman entre cajas.
    let r = |n: usize| {
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&(n as u16).to_be_bytes());
        b.extend(std::iter::repeat_n([0u8, 2], n).flatten());
        bx(b"dimg", &b)
    };
    let half = MAX_REFERENCES / 2;
    let mut refs = r(half);
    refs.extend(r(half));
    assert_eq!(meta_of(&full(b"iref", 0, 0, &refs)), Ok(()));
    refs.extend(r(1));
    assert_eq!(meta_of(&full(b"iref", 0, 0, &refs)), Err(Error::Corrupt("demasiadas referencias")));
    // auxC: el texto tiene tope.
    let aux = |n: usize| {
        let mut t = vec![b'a'; n];
        t.push(0);
        parse_prop(Bx { kind: *b"auxC", body: &[&[0u8, 0, 0, 0][..], &t].concat() }).map(|_| ())
    };
    assert_eq!(aux(MAX_AUX_TYPE), Ok(()));
    assert_eq!(aux(MAX_AUX_TYPE + 1), Err(Error::Corrupt("texto sin terminar")));
    // av1C: las OBU de configuracion tienen tope.
    let av1c = |n: usize| parse_prop(Bx { kind: *b"av1C", body: &[&[0x81u8, 0, 0x0c, 0][..], &vec![0; n]].concat() }).map(|_| ());
    assert_eq!(av1c(MAX_AV1C_OBUS), Ok(()));
    assert_eq!(av1c(MAX_AV1C_OBUS + 1), Err(Error::Corrupt("av1C demasiado grande")));
}

/// Revision: una caja con largesize que hace dar la vuelta a `inicio + tamano` era un panico
/// (en release, al cortar el slice).
#[test]
fn largesize_does_not_wrap() {
    let ok = File::new(vec![av01(1, 4, 4, [0, 128, 128])]).build();
    for size in [u64::MAX - 7, u64::MAX, u64::MAX - 15, 1 << 63] {
        let mut f = ok.clone();
        f.extend_from_slice(&1u32.to_be_bytes());
        f.extend_from_slice(b"free");
        f.extend_from_slice(&size.to_be_bytes());
        f.extend_from_slice(&[0u8; 16]);
        assert!(info(&f).is_err(), "{size}");
    }
    // Y en una caja de dentro.
    let mut b = 1u32.to_be_bytes().to_vec();
    b.extend_from_slice(b"free");
    b.extend_from_slice(&(u64::MAX - 7).to_be_bytes());
    assert!(meta_of(&b).is_err());
}

/// Revision: el av1C de un mosaico se copiaba en cada tesela (16 MB por 256 teselas eran 4 GB).
/// Ahora tiene tope y las teselas que usan la misma propiedad la comparten.
#[test]
fn av1c_is_shared_by_the_tiles() {
    let mut g = grid_file((8, 8), [[0; 3]; 4]);
    let mut prop = av1c(8, false, (true, true));
    prop.extend_from_slice(&[0x0a, 0x0b, 0, 0, 0]);
    let len = (prop.len() as u32).to_be_bytes();
    prop[..4].copy_from_slice(&len);
    // Propiedades: 1 ispe del grid, 2 ispe y 3 av1C de la primera tesela; las demas usan la 3.
    g.items[1].props[1] = (prop, true);
    for it in &mut g.items[2..] {
        it.props[1] = (b"REF!\x03".to_vec(), true);
    }
    let a = parse(&g.build()).unwrap();
    let Coded::Grid { tiles, .. } = &a.color else { panic!("no es un grid") };
    assert_eq!(&tiles[0].config.obus[..], &[0x0a, 0x0b, 0, 0, 0]);
    assert!(tiles.iter().all(|t| Arc::ptr_eq(&t.config.obus, &tiles[0].config.obus)));
}

/// Revision: `clap` con valores extremos desbordaba i64 en debug.
#[test]
fn clap_extremes() {
    for c in [
        [u32::MAX, 1, 1, 1, 0, u32::MAX, 0, 1],
        [u32::MAX, 1, u32::MAX, 1, i32::MIN as u32, u32::MAX, i32::MAX as u32, u32::MAX],
        [1, 1, 1, 1, i32::MIN as u32, 1, 0, 1],
    ] {
        assert!(clap(c, 8, 8).is_err(), "{c:?}");
    }
    // Dentro de la imagen por la izquierda y por arriba, pero no por la derecha ni por abajo.
    assert_eq!(clap([6, 1, 2, 1, 4, 1, 0, 1], 8, 8), Err(Error::Corrupt("clap fuera de la imagen")));
    assert_eq!(clap([2, 1, 6, 1, 0, 1, 4, 1], 8, 8), Err(Error::Corrupt("clap fuera de la imagen")));
    assert_eq!(clap([6, 1, 2, 1, 1, 1, 3, 1], 8, 8), Ok(Transform::Crop(2, 6, 6, 2)));
}

/// `iloc` con base cerca del maximo: error, sin dar la vuelta.
#[test]
fn iloc_base_near_the_maximum() {
    let file = File::new(vec![av01(1, 4, 4, [0, 128, 128])]).build();
    let loc = |base, extents| Loc { method: 0, base, extents };
    let m = Meta {
        primary: 1,
        types: HashMap::new(),
        locs: HashMap::from([(1, loc(u64::MAX - 1, vec![(4, 1)])), (2, loc(u64::MAX - 1, vec![(0, 0)])), (3, loc(0, vec![(u64::MAX, 2)]))]),
        props: vec![],
        assoc: HashMap::new(),
        refs: vec![],
        idat: &[],
    };
    let mut budget = file.len();
    assert_eq!(m.data(&file, 1, &mut budget), Err(Error::Corrupt("iloc")));
    assert_eq!(m.data(&file, 2, &mut budget), Err(Error::Truncated));
    assert_eq!(m.data(&file, 3, &mut budget), Err(Error::Truncated));
    // Por el archivo, con campos de 8 bytes.
    assert_eq!(meta_of(&iloc(&[(1, u64::MAX, vec![(u64::MAX, 1)])])), Ok(()));
}

/// Un mosaico de 1x1 con una tesela mucho mayor que el lienzo: la tesela tambien pasa los limites.
#[test]
fn tile_larger_than_the_limits() {
    let mut g = Item { id: 10, kind: *b"grid", data: vec![0, 0, 0, 0, 0, 4, 0, 4], props: vec![(ispe(4, 4), false)] };
    g.props.push((nclx(0, true), false));
    let mut f = File::new(vec![g, av01(1, 30000, 30000, [0; 3])]);
    f.refs.push((*b"dimg", 10, vec![1]));
    let mut called = false;
    let r = decode_with(&f.build(), &lim(), &mut |t, l| {
        called = true;
        fake(t, l)
    });
    assert_eq!(r.unwrap_err(), Error::TooLarge);
    assert!(!called);
    // Por lado: una tesela de 5000x4 en un mosaico de 4x4 (pocos pixeles, pocos bytes).
    let mut g = Item { id: 10, kind: *b"grid", data: vec![0, 0, 0, 0, 0, 4, 0, 4], props: vec![(ispe(4, 4), false)] };
    g.props.push((nclx(0, true), false));
    let mut f = File::new(vec![g, av01(1, 5000, 4, [0; 3])]);
    f.refs.push((*b"dimg", 10, vec![1]));
    let wide = Limits { max_pixels: 1 << 20, max_bytes: 16 << 20, max_dimension: 4096 };
    assert_eq!(decode_with(&f.build(), &wide, &mut fake).unwrap_err(), Error::TooLarge);
    assert!(decode_with(&f.build(), &Limits { max_dimension: 5000, ..wide }, &mut fake).is_ok());
    // Por bytes: el lienzo RGBA (40 000) mas la memoria de trabajo de AV1 en el formato de `av1C`
    // (4:2:0), y el decodificador recibe lo que queda.
    let one = File::new(vec![av01(1, 100, 100, [0, 128, 128])]).build();
    let need = 100 * 100 * 4 + rsm_av1::work_bytes(100, 100, false, true, true);
    let tight = Limits { max_pixels: 1 << 20, max_bytes: need - 1, max_dimension: 4096 };
    assert_eq!(decode_with(&one, &tight, &mut fake).unwrap_err(), Error::TooLarge);
    let roomy = Limits { max_bytes: need, ..tight };
    let mut seen = 0;
    assert!(
        decode_with(&one, &roomy, &mut |t, l| {
            seen = l.max_bytes;
            fake(t, l)
        })
        .is_ok()
    );
    assert_eq!(seen, need - 40_000);
}

/// El flujo tiene el tamano que dice el contenedor; el formato (profundidad, submuestreo,
/// monocromo) lo decide el flujo, como en libavif: hay archivos con un `av1C` que no coincide
/// (las muestras 4:2:2 de link-u dicen 4:4:4).
#[test]
fn decoder_output_must_match_the_container() {
    let f = File::new(vec![av01(1, 4, 4, [0, 128, 128])]).build();
    let tweak = |g: fn(&mut Planes)| {
        let mut d = move |t: &Tile, l: &Limits| {
            let mut p = fake(t, l)?;
            g(&mut p);
            Ok(p)
        };
        decode_with(&f, &lim(), &mut d).map(|_| ())
    };
    let mismatch = Err(Error::Corrupt("el flujo AV1 no coincide con el contenedor"));
    assert_eq!(tweak(|_| {}), Ok(()));
    assert_eq!(
        tweak(|p| {
            p.depth = 10;
        }),
        Ok(())
    );
    assert_eq!(
        tweak(|p| {
            p.sub_x = false;
            p.sub_y = false;
            p.u = vec![128; 16];
            p.v = vec![128; 16];
        }),
        Ok(())
    );
    // Planos que no cuadran con su propio formato: error, no lectura fuera.
    assert!(
        tweak(|p| {
            p.sub_x = false;
        })
        .is_err()
    );
    // Otro tamano con planos coherentes.
    assert_eq!(
        tweak(|p| {
            p.width = 2;
            p.y.truncate(8);
            p.u.truncate(2);
            p.v.truncate(2);
        }),
        mismatch
    );
}

#[test]
fn grid_tiles_must_match() {
    // Una tesela monocroma entre teselas en color.
    let mut f = grid_file((8, 8), [[0; 3]; 4]);
    f.items[2].props[1] = (av1c(8, true, (true, true)), true);
    assert_eq!(info(&f.build()).unwrap_err(), Error::Corrupt("teselas distintas"));
    // Teselas de mas.
    let mut f = grid_file((8, 8), [[0; 3]; 4]);
    f.refs[0].2.push(1);
    assert_eq!(info(&f.build()).unwrap_err(), Error::Corrupt("teselas de grid"));
}

/// Flujo AV1 de 8x8 (4:2:0, 8 bits, rango completo, sin descripcion de color): cabecera de
/// secuencia reducida de imagen fija y una OBU de trama con `base_q_idx` 100 y ocho bytes de
/// tesela escritos a mano.
const AV1_8X8: [u8; 29] = [
    0x0a, 0x09, 0x1a, 0x3f, 0xc0, 0x01, 0xc0, 0x01, 0xc0, 0x12, 0x80, 0x32, 0x10, 0x16, 0x44, 0xfe, 0x00, 0x4d, 0xe1, 0x5c, 0x00, 0x5a, 0x3c, 0x99, 0x12, 0x80,
    0x44, 0x21, 0xe7,
];

/// El decodificador de AV1 de verdad: lo que pinta `decode` es lo que entrega `rsm-av1`
/// pasado por la matriz de AVIF por defecto.
#[test]
fn real_av1_stream() {
    let mut item = av01(1, 8, 8, [0; 3]);
    item.data = AV1_8X8.to_vec();
    let f = File::new(vec![item]).build();
    assert_eq!(read_info(&f).unwrap().width, 8);
    let img = decode(&f, &lim()).unwrap();
    let fr = rsm_av1::decode_still(&[], &AV1_8X8, &rsm_av1::Limits::default()).unwrap();
    let p = Planes {
        width: 8,
        height: 8,
        depth: 8,
        mono: false,
        sub_x: true,
        sub_y: true,
        full_range: true,
        cicp: None,
        y: fr.y.clone(),
        u: fr.u.clone(),
        v: fr.v.clone(),
    };
    let mut want = vec![0u8; 8 * 8 * 4];
    yuv::to_rgba(&p, Cicp::AVIF_DEFAULT.matrix, true, &mut want, 8, 8, 0, 0).unwrap();
    assert_eq!(img.rgba, want);
    // No es un bloque plano: hay residuo.
    assert!(fr.y.iter().any(|&v| v != fr.y[0]));
    // Cortado, el flujo falla en vez de pintar.
    let mut short = av01(1, 8, 8, [0; 3]);
    short.data = AV1_8X8[..20].to_vec();
    assert!(decode(&File::new(vec![short]).build(), &lim()).is_err());
}

/// Un flujo mayor que su `ispe` se rechaza con la cabecera de trama, antes de reservar los planos
/// (no con la comparacion de despues, que llegaria tras decodificarlo entero).
#[test]
fn av1_frame_size_must_match_ispe_before_decoding() {
    for (w, h) in [(4, 4), (8, 4), (16, 16)] {
        let mut item = av01(1, w, h, [0; 3]);
        item.data = AV1_8X8.to_vec();
        let f = File::new(vec![item]).build();
        assert_eq!(decode(&f, &lim()).unwrap_err(), Error::Corrupt("trama de otro tamano que el declarado"), "{w}x{h}");
    }
}

/// `read_info` mira las cabeceras de AV1: falla si el flujo no se sabra decodificar (la pagina
/// ve `error`), aunque el contenedor este bien.
#[test]
fn info_fails_for_what_av1_cannot_decode() {
    let mut item = av01(1, 8, 8, [0; 3]);
    item.data = AV1_8X8.to_vec();
    assert!(read_info(&File::new(vec![item.clone()]).build()).is_ok());
    // Sin teselas o con el `av1C` de otro formato: lo que manda es el flujo.
    item.props[1] = (av1c(10, false, (false, false)), true);
    assert!(read_info(&File::new(vec![item.clone()]).build()).is_ok());
    // Cortado en la cabecera de trama: no hay nada que pintar.
    item.data.truncate(14);
    assert!(read_info(&File::new(vec![item]).build()).is_err());
}

/// Con los topes del motor (160 MiB), una foto AVIF de 4000x3000 en 4:2:0 llega al decodificador:
/// el lienzo RGBA (48 MB) y la memoria de trabajo de AV1 caben.
#[test]
fn twelve_megapixel_photo_fits_engine_limits() {
    let engine = Limits { max_pixels: 40_000_000, max_bytes: 160 << 20, max_dimension: 32768 };
    for (w, h) in [(4000, 3000), (4032, 3024)] {
        let f = File::new(vec![av01(1, w, h, [10, 128, 128])]).build();
        let img = decode_with(&f, &engine, &mut fake).unwrap();
        assert_eq!((img.width, img.height), (w, h));
    }
}
