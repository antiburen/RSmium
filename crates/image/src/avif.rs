//! AVIF: el contenedor HEIF (ISOBMFF, ISO/IEC 14496-12 y 23008-12, con las reglas de MIAF y de
//! la especificacion de AVIF de AOMedia) y el montaje de la imagen a partir de lo que entrega el
//! decodificador de AV1.
//!
//! Se lee el elemento principal (`pitm`), sencillo (`av01`) o en mosaico (`grid`), con sus
//! propiedades: dimensiones (`ispe`), bits por canal (`pixi`), configuracion de AV1 (`av1C`),
//! color (`colr`: `nclx` o perfil ICC), recorte (`clap`), giro (`irot`) y espejo (`imir`). La
//! transparencia es un elemento auxiliar (`auxl` con `auxC` de alfa), premultiplicado si hay una
//! referencia `prem`. De las secuencias animadas (`avis`) se muestra la imagen fija principal.
//!
//! Entrada hostil: cajas, elementos, extensiones, propiedades, referencias y teselas tienen tope
//! ([`MAX_BOXES`] y demas), los datos de los elementos no suman mas que el archivo y todo lienzo
//! se comprueba con [`Limits`] antes de reservarlo.

use crate::common::{Image, Limits, alloc_rgba, orient, premul};
use crate::yuv::{self, Cicp, Planes};
use crate::{Error, Format, Info};
use std::collections::HashMap;
use std::sync::Arc;

/// Cajas como mucho en todo el archivo.
pub const MAX_BOXES: usize = 4096;
/// Elementos (`infe`) y entradas de `iloc` e `ipma`.
pub const MAX_ITEMS: usize = 1024;
/// Trozos (`extent`) de un elemento.
pub const MAX_EXTENTS: usize = 64;
/// Propiedades en `ipco`.
pub const MAX_PROPERTIES: usize = 1024;
/// Propiedades asociadas a un elemento.
pub const MAX_ASSOCIATIONS: usize = 64;
/// Destinos de referencia (`iref`) sumando todas.
pub const MAX_REFERENCES: usize = 4096;
/// Teselas de un `grid`.
pub const MAX_TILES: usize = 256;
/// Perfil ICC (se lee su tamano y se ignora: aun no hay gestion de color).
pub const MAX_ICC: usize = 1 << 20;
/// Texto de `auxC`.
const MAX_AUX_TYPE: usize = 256;
/// OBU de configuracion de `av1C` (una cabecera de secuencia ocupa unas decenas de bytes).
pub const MAX_AV1C_OBUS: usize = 4096;

/// Tipo de alfa auxiliar (MIAF y la version de HEVC que aun usan algunos archivos).
const ALPHA_URNS: [&[u8]; 2] = [b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha", b"urn:mpeg:hevc:2015:auxid:1"];

/// Lo que dice `av1C` del flujo de AV1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Av1Config {
    pub profile: u8,
    pub depth: u8,
    pub monochrome: bool,
    pub sub_x: bool,
    pub sub_y: bool,
    /// OBU de configuracion (normalmente la cabecera de secuencia), quiza vacio. Compartido
    /// entre las teselas que usan la misma propiedad.
    pub obus: Arc<[u8]>,
}

/// Una imagen AV1 del archivo: sus dimensiones declaradas y su flujo.
#[derive(Debug)]
pub(crate) struct Tile {
    pub width: u32,
    pub height: u32,
    pub config: Av1Config,
    /// El flujo AV1.
    pub data: Vec<u8>,
}

/// Imagen de color o de alfa: una sola o un mosaico.
#[derive(Debug)]
pub(crate) enum Coded {
    Single(Tile),
    Grid { cols: u32, width: u32, height: u32, tiles: Vec<Tile> },
}

impl Coded {
    fn size(&self) -> (u32, u32) {
        match self {
            Coded::Single(t) => (t.width, t.height),
            Coded::Grid { width, height, .. } => (*width, *height),
        }
    }
}

/// Transformacion del elemento principal, en el orden de `ipma`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transform {
    /// Recorte: x, y, ancho, alto, ya en pixeles enteros.
    Crop(u32, u32, u32, u32),
    /// Giro en sentido contrario a las agujas del reloj, en cuartos de vuelta (1..=3).
    Rotate(u8),
    /// Espejo (`mode` de ISO/IEC 23008-12:2022, 6.5.12): 0 cambia arriba por abajo (como la
    /// orientacion EXIF 4), 1 izquierda por derecha (EXIF 2).
    Mirror(u8),
}

/// El archivo ya analizado.
#[derive(Debug)]
pub(crate) struct Avif {
    pub color: Coded,
    pub alpha: Option<Coded>,
    /// El color ya viene multiplicado por el alfa (`prem`).
    pub premultiplied: bool,
    /// `colr` de tipo `nclx` del elemento principal.
    pub nclx: Option<Cicp>,
    pub transforms: Vec<Transform>,
    /// Secuencia (`avis` con `moov`): solo se muestra la imagen fija.
    pub animated: bool,
}

// ---- cajas ----

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8]) -> Reader<'a> {
        Reader { d, p: 0 }
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.d.len()).ok_or(Error::Corrupt("caja corta"))?;
        let s = &self.d[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u32, Error> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]) as u32)
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        let b = self.bytes(8)?;
        Ok(u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    /// Entero sin signo de `n` bytes (0, 4 u 8, como en `iloc`).
    fn sized(&mut self, n: u8) -> Result<u64, Error> {
        match n {
            0 => Ok(0),
            4 => Ok(self.u32()? as u64),
            8 => self.u64(),
            _ => Err(Error::Corrupt("iloc: tamano de campo")),
        }
    }
    /// Version y banderas de una `FullBox`.
    fn full(&mut self) -> Result<(u8, u32), Error> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0xff_ffff))
    }
    /// Texto terminado en cero (sin el cero), de `max` bytes como mucho.
    fn cstr(&mut self, max: usize) -> Result<&'a [u8], Error> {
        let rest = &self.d[self.p..];
        let n = rest.iter().take(max + 1).position(|&b| b == 0).ok_or(Error::Corrupt("texto sin terminar"))?;
        self.p += n + 1;
        Ok(&rest[..n])
    }
    fn rest(&self) -> &'a [u8] {
        &self.d[self.p..]
    }
    fn done(&self) -> bool {
        self.p >= self.d.len()
    }
}

/// Una caja: su tipo y su cuerpo (sin la cabecera), con su posicion en el archivo.
#[derive(Clone, Copy)]
struct Bx<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

/// Cuenta de cajas leidas, para el tope.
struct Budget {
    boxes: usize,
}

/// Las cajas seguidas de `d`.
/// El anidamiento lo fija quien llama (como mucho `meta/iprp/ipco/propiedad`).
fn boxes<'a>(d: &'a [u8], budget: &mut Budget) -> Result<Vec<Bx<'a>>, Error> {
    let mut out = Vec::new();
    let mut r = Reader::new(d);
    while !r.done() {
        budget.boxes += 1;
        if budget.boxes > MAX_BOXES {
            return Err(Error::Corrupt("demasiadas cajas"));
        }
        let start = r.p;
        let size = r.u32().map_err(|_| Error::Truncated)? as u64;
        let kind: [u8; 4] = r.bytes(4).map_err(|_| Error::Truncated)?.try_into().map_err(|_| Error::Truncated)?;
        let size = match size {
            0 => (d.len() - start) as u64,
            1 => r.u64().map_err(|_| Error::Truncated)?,
            s => s,
        };
        let header = (r.p - start) as u64;
        if size < header {
            return Err(Error::Corrupt("tamano de caja"));
        }
        // Con `largesize` la suma puede dar la vuelta.
        let end = (start as u64).checked_add(size).ok_or(Error::Corrupt("tamano de caja"))?;
        if end > d.len() as u64 {
            return Err(Error::Truncated);
        }
        let end = end as usize;
        if end < r.p {
            return Err(Error::Corrupt("tamano de caja"));
        }
        out.push(Bx { kind, body: &d[r.p..end] });
        r.p = end;
    }
    Ok(out)
}

fn find<'a>(bs: &[Bx<'a>], kind: &[u8; 4]) -> Option<Bx<'a>> {
    bs.iter().find(|b| &b.kind == kind).copied()
}

/// Marcas de `ftyp`: la mayor y las compatibles.
fn brands(ftyp: &[u8]) -> impl Iterator<Item = &[u8]> {
    let major = ftyp.get(..4).into_iter();
    let compat = ftyp.get(8..).unwrap_or(&[]).chunks_exact(4);
    major.chain(compat)
}

/// Es un AVIF: empieza por `ftyp` con la marca `avif` o `avis`.
pub(crate) fn is_avif(d: &[u8]) -> bool {
    if d.len() < 16 || &d[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as usize;
    if !(16..=4096).contains(&size) || size > d.len() {
        return false;
    }
    brands(&d[8..size]).any(|b| b == b"avif" || b == b"avis")
}

// ---- elementos y propiedades ----

#[derive(Debug, Clone)]
enum Prop {
    Ispe(u32, u32),
    Pixi(Vec<u8>),
    Av1c(Av1Config),
    Nclx(Cicp),
    Icc,
    AuxC(Vec<u8>),
    Irot(u8),
    Imir(u8),
    /// `clap`: anchoN, anchoD, altoN, altoD, desplazamiento horizontal N/D y vertical N/D.
    Clap([u32; 8]),
    Other,
}

struct Loc {
    method: u8,
    base: u64,
    extents: Vec<(u64, u64)>,
}

struct Meta<'a> {
    primary: u32,
    types: HashMap<u32, [u8; 4]>,
    locs: HashMap<u32, Loc>,
    props: Vec<Prop>,
    /// Elemento -> (indice de propiedad desde 0, esencial), en orden.
    assoc: HashMap<u32, Vec<(usize, bool)>>,
    /// (tipo, origen, destinos).
    refs: Vec<([u8; 4], u32, Vec<u32>)>,
    idat: &'a [u8],
}

fn parse_meta<'a>(meta: &'a [u8], budget: &mut Budget) -> Result<Meta<'a>, Error> {
    let mut r = Reader::new(meta);
    r.full()?;
    let bs = boxes(r.rest(), budget)?;
    let hdlr = find(&bs, b"hdlr").ok_or(Error::Corrupt("meta sin hdlr"))?;
    if hdlr.body.get(8..12) != Some(b"pict") {
        return Err(Error::Unsupported("meta que no es de imagen"));
    }
    let pitm = find(&bs, b"pitm").ok_or(Error::Unsupported("sin elemento principal"))?;
    let mut r = Reader::new(pitm.body);
    let (v, _) = r.full()?;
    let primary = if v == 0 { r.u16()? } else { r.u32()? };
    let mut m = Meta {
        primary,
        types: HashMap::new(),
        locs: HashMap::new(),
        props: Vec::new(),
        assoc: HashMap::new(),
        refs: Vec::new(),
        idat: find(&bs, b"idat").map_or(&[][..], |b| b.body),
    };
    if let Some(b) = find(&bs, b"iinf") {
        parse_iinf(b.body, &mut m, budget)?;
    }
    if let Some(b) = find(&bs, b"iloc") {
        parse_iloc(b.body, &mut m)?;
    }
    if let Some(b) = find(&bs, b"iref") {
        parse_iref(b.body, &mut m, budget)?;
    }
    if let Some(b) = find(&bs, b"iprp") {
        let inner = boxes(b.body, budget)?;
        if let Some(ipco) = find(&inner, b"ipco") {
            for p in boxes(ipco.body, budget)? {
                if m.props.len() >= MAX_PROPERTIES {
                    return Err(Error::Corrupt("demasiadas propiedades"));
                }
                m.props.push(parse_prop(p)?);
            }
        }
        for ipma in inner.iter().filter(|b| &b.kind == b"ipma") {
            parse_ipma(ipma.body, &mut m)?;
        }
    }
    Ok(m)
}

fn parse_iinf(d: &[u8], m: &mut Meta, budget: &mut Budget) -> Result<(), Error> {
    let mut r = Reader::new(d);
    let (v, _) = r.full()?;
    let count = if v == 0 { r.u16()? } else { r.u32()? } as usize;
    if count > MAX_ITEMS {
        return Err(Error::Corrupt("demasiados elementos"));
    }
    for b in boxes(r.rest(), budget)?.into_iter().filter(|b| &b.kind == b"infe") {
        if m.types.len() >= MAX_ITEMS {
            return Err(Error::Corrupt("demasiados elementos"));
        }
        let mut r = Reader::new(b.body);
        let (v, _) = r.full()?;
        // Las versiones 0 y 1 no llevan tipo: no son imagenes de HEIF.
        if v < 2 {
            continue;
        }
        let id = if v == 2 { r.u16()? } else { r.u32()? };
        r.u16()?; // protection index
        let kind: [u8; 4] = r.bytes(4)?.try_into().map_err(|_| Error::Corrupt("infe"))?;
        if m.types.insert(id, kind).is_some() {
            return Err(Error::Corrupt("elemento repetido"));
        }
    }
    Ok(())
}

fn parse_iloc(d: &[u8], m: &mut Meta) -> Result<(), Error> {
    let mut r = Reader::new(d);
    let (v, _) = r.full()?;
    if v > 2 {
        return Err(Error::Unsupported("version de iloc"));
    }
    let a = r.u8()?;
    let b = r.u8()?;
    let (offset_size, length_size, base_size) = (a >> 4, a & 15, b >> 4);
    let index_size = if v >= 1 { b & 15 } else { 0 };
    let count = if v < 2 { r.u16()? } else { r.u32()? } as usize;
    if count > MAX_ITEMS {
        return Err(Error::Corrupt("demasiados elementos en iloc"));
    }
    for _ in 0..count {
        let id = if v < 2 { r.u16()? } else { r.u32()? };
        let method = if v >= 1 { (r.u16()? & 15) as u8 } else { 0 };
        if r.u16()? != 0 {
            return Err(Error::Unsupported("datos en otro archivo"));
        }
        let base = r.sized(base_size)?;
        let n = r.u16()? as usize;
        if n == 0 || n > MAX_EXTENTS {
            return Err(Error::Corrupt("trozos de un elemento"));
        }
        let mut extents = Vec::with_capacity(n);
        for _ in 0..n {
            if index_size > 0 {
                r.sized(index_size)?;
            }
            let off = r.sized(offset_size)?;
            let len = r.sized(length_size)?;
            extents.push((off, len));
        }
        if m.locs.insert(id, Loc { method, base, extents }).is_some() {
            return Err(Error::Corrupt("iloc repetido"));
        }
    }
    Ok(())
}

fn parse_iref(d: &[u8], m: &mut Meta, budget: &mut Budget) -> Result<(), Error> {
    let mut r = Reader::new(d);
    let (v, _) = r.full()?;
    let mut total = 0;
    for b in boxes(r.rest(), budget)? {
        let mut r = Reader::new(b.body);
        let from = if v == 0 { r.u16()? } else { r.u32()? };
        let n = r.u16()? as usize;
        total += n;
        if total > MAX_REFERENCES {
            return Err(Error::Corrupt("demasiadas referencias"));
        }
        let mut to = Vec::with_capacity(n);
        for _ in 0..n {
            to.push(if v == 0 { r.u16()? } else { r.u32()? });
        }
        m.refs.push((b.kind, from, to));
    }
    Ok(())
}

fn parse_ipma(d: &[u8], m: &mut Meta) -> Result<(), Error> {
    let mut r = Reader::new(d);
    let (v, flags) = r.full()?;
    let count = r.u32()? as usize;
    if count > MAX_ITEMS {
        return Err(Error::Corrupt("demasiados elementos en ipma"));
    }
    for _ in 0..count {
        let id = if v < 1 { r.u16()? } else { r.u32()? };
        let n = r.u8()? as usize;
        let list = m.assoc.entry(id).or_default();
        if list.len() + n > MAX_ASSOCIATIONS {
            return Err(Error::Corrupt("demasiadas propiedades de un elemento"));
        }
        for _ in 0..n {
            let (essential, index) = if flags & 1 != 0 {
                let x = r.u16()?;
                (x & 0x8000 != 0, (x & 0x7fff) as usize)
            } else {
                let x = r.u8()? as u32;
                (x & 0x80 != 0, (x & 0x7f) as usize)
            };
            // El indice 0 es "ninguna".
            if index > 0 {
                list.push((index - 1, essential));
            }
        }
    }
    Ok(())
}

fn parse_prop(b: Bx) -> Result<Prop, Error> {
    let mut r = Reader::new(b.body);
    Ok(match &b.kind {
        b"ispe" => {
            r.full()?;
            Prop::Ispe(r.u32()?, r.u32()?)
        }
        b"pixi" => {
            r.full()?;
            let n = r.u8()? as usize;
            Prop::Pixi(r.bytes(n)?.to_vec())
        }
        b"av1C" => {
            let a = r.u8()?;
            if a != 0x81 {
                return Err(Error::Unsupported("version de av1C"));
            }
            let b1 = r.u8()?;
            let b2 = r.u8()?;
            r.u8()?;
            let (high, twelve) = (b2 & 0x40 != 0, b2 & 0x20 != 0);
            let depth = match (high, twelve) {
                (false, _) => 8,
                (true, false) => 10,
                (true, true) => 12,
            };
            if r.rest().len() > MAX_AV1C_OBUS {
                return Err(Error::Corrupt("av1C demasiado grande"));
            }
            let obus = r.rest().into();
            Prop::Av1c(Av1Config { profile: b1 >> 5, depth, monochrome: b2 & 0x10 != 0, sub_x: b2 & 0x08 != 0, sub_y: b2 & 0x04 != 0, obus })
        }
        b"colr" => match r.bytes(4)? {
            b"nclx" => {
                let primaries = r.u16()? as u16;
                let transfer = r.u16()? as u16;
                let matrix = r.u16()? as u16;
                let full_range = r.u8()? & 0x80 != 0;
                Prop::Nclx(Cicp { primaries, transfer, matrix, full_range })
            }
            b"rICC" | b"prof" => {
                if r.rest().len() > MAX_ICC {
                    return Err(Error::Unsupported("perfil ICC demasiado grande"));
                }
                Prop::Icc
            }
            _ => Prop::Other,
        },
        b"auxC" => {
            r.full()?;
            Prop::AuxC(r.cstr(MAX_AUX_TYPE)?.to_vec())
        }
        b"irot" => Prop::Irot(r.u8()? & 3),
        b"imir" => Prop::Imir(r.u8()? & 1),
        b"clap" => {
            let mut v = [0u32; 8];
            for x in &mut v {
                *x = r.u32()?;
            }
            Prop::Clap(v)
        }
        _ => Prop::Other,
    })
}

impl Meta<'_> {
    fn props_of(&self, id: u32) -> impl Iterator<Item = (&Prop, bool)> {
        self.assoc.get(&id).into_iter().flatten().filter_map(|&(i, e)| self.props.get(i).map(|p| (p, e)))
    }

    fn refs_from(&self, kind: &[u8; 4], from: u32) -> Option<&[u32]> {
        self.refs.iter().find(|r| &r.0 == kind && r.1 == from).map(|r| &r.2[..])
    }

    /// Bytes del elemento `id`. `budget`: lo que aun pueden sumar los elementos leidos.
    fn data(&self, file: &[u8], id: u32, budget: &mut usize) -> Result<Vec<u8>, Error> {
        let loc = self.locs.get(&id).ok_or(Error::Corrupt("elemento sin iloc"))?;
        let src = match loc.method {
            0 => file,
            1 => self.idat,
            _ => return Err(Error::Unsupported("elemento construido a partir de otros")),
        };
        let mut out = Vec::new();
        for &(off, len) in &loc.extents {
            let start = loc.base.checked_add(off).ok_or(Error::Corrupt("iloc"))?;
            if start > src.len() as u64 {
                return Err(Error::Truncated);
            }
            let len = if len == 0 { src.len() as u64 - start } else { len };
            let end = start.checked_add(len).ok_or(Error::Corrupt("iloc"))?;
            if end > src.len() as u64 {
                return Err(Error::Truncated);
            }
            if len as usize > *budget {
                return Err(Error::Corrupt("elementos que suman mas que el archivo"));
            }
            *budget -= len as usize;
            out.extend_from_slice(&src[start as usize..end as usize]);
        }
        Ok(out)
    }

    /// Comprueba que todas las propiedades esenciales del elemento se entienden.
    fn check_essential(&self, id: u32) -> Result<(), Error> {
        let Some(list) = self.assoc.get(&id) else { return Ok(()) };
        for &(i, essential) in list {
            let Some(p) = self.props.get(i) else { return Err(Error::Corrupt("propiedad inexistente")) };
            if essential && matches!(p, Prop::Other) {
                return Err(Error::Unsupported("propiedad esencial desconocida"));
            }
        }
        Ok(())
    }

    /// Imagen AV1 sencilla.
    fn tile(&self, file: &[u8], id: u32, budget: &mut usize) -> Result<Tile, Error> {
        if self.types.get(&id) != Some(b"av01") {
            return Err(Error::Unsupported("elemento que no es AV1"));
        }
        self.check_essential(id)?;
        let mut size = None;
        let mut config = None;
        let mut pixi = None;
        for (p, _) in self.props_of(id) {
            match p {
                Prop::Ispe(w, h) => size = Some((*w, *h)),
                Prop::Av1c(c) => config = Some(c.clone()),
                Prop::Pixi(b) => pixi = Some(b.clone()),
                _ => {}
            }
        }
        let (width, height) = size.ok_or(Error::Corrupt("imagen sin ispe"))?;
        let config = config.ok_or(Error::Corrupt("imagen AV1 sin av1C"))?;
        if width == 0 || height == 0 {
            return Err(Error::Corrupt("dimensiones nulas"));
        }
        if let Some(b) = pixi
            && b.iter().any(|&x| x != config.depth)
        {
            return Err(Error::Corrupt("pixi no coincide con av1C"));
        }
        Ok(Tile { width, height, config, data: self.data(file, id, budget)? })
    }

    /// Imagen sencilla o mosaico.
    fn coded(&self, file: &[u8], id: u32, budget: &mut usize) -> Result<Coded, Error> {
        match self.types.get(&id) {
            Some(b"av01") => Ok(Coded::Single(self.tile(file, id, budget)?)),
            Some(b"grid") => {
                self.check_essential(id)?;
                let desc = self.data(file, id, budget)?;
                let mut r = Reader::new(&desc);
                if r.u8()? != 0 {
                    return Err(Error::Unsupported("version de grid"));
                }
                let flags = r.u8()?;
                let rows = r.u8()? as u32 + 1;
                let cols = r.u8()? as u32 + 1;
                let (width, height) = if flags & 1 != 0 { (r.u32()?, r.u32()?) } else { (r.u16()?, r.u16()?) };
                if (rows * cols) as usize > MAX_TILES {
                    return Err(Error::Unsupported("demasiadas teselas"));
                }
                let ids = self.refs_from(b"dimg", id).ok_or(Error::Corrupt("grid sin teselas"))?;
                if ids.len() != (rows * cols) as usize {
                    return Err(Error::Corrupt("teselas de grid"));
                }
                let mut tiles = Vec::with_capacity(ids.len());
                for &t in ids {
                    let tile = self.tile(file, t, budget)?;
                    if let Some(first) = tiles.first() {
                        let f: &Tile = first;
                        if (f.width, f.height) != (tile.width, tile.height) || !same_format(&f.config, &tile.config) {
                            return Err(Error::Corrupt("teselas distintas"));
                        }
                    }
                    tiles.push(tile);
                }
                let (tw, th) = (tiles[0].width as u64, tiles[0].height as u64);
                // MIAF: las teselas cubren el lienzo y ninguna fila o columna sobra.
                let fits = |n: u32, t: u64, total: u32| n as u64 * t >= total as u64 && (n as u64 - 1) * t < total as u64;
                if width == 0 || height == 0 || !fits(cols, tw, width) || !fits(rows, th, height) {
                    return Err(Error::Corrupt("dimensiones de grid"));
                }
                Ok(Coded::Grid { cols, width, height, tiles })
            }
            Some(_) => Err(Error::Unsupported("tipo de elemento principal")),
            None => Err(Error::Corrupt("elemento inexistente")),
        }
    }
}

fn same_format(a: &Av1Config, b: &Av1Config) -> bool {
    (a.depth, a.monochrome, a.sub_x, a.sub_y) == (b.depth, b.monochrome, b.sub_x, b.sub_y)
}

/// Pasa `clap` (fracciones) a un recorte en pixeles enteros (HEIF: el centro de la apertura se
/// desplaza desde el centro de la imagen).
fn clap(c: [u32; 8], w: u32, h: u32) -> Result<Transform, Error> {
    let [wn, wd, hn, hd, xn, xd, yn, yd] = c;
    if wd == 0 || hd == 0 || xd == 0 || yd == 0 {
        return Err(Error::Corrupt("clap con denominador nulo"));
    }
    // En i128 nada desborda: los productos son de numeros de 33 bits como mucho.
    let exact = |n: i128, d: i128| -> Result<i128, Error> { if n % d == 0 { Ok(n / d) } else { Err(Error::Unsupported("clap no entero")) } };
    let cw = exact(wn as i128, wd as i128)?;
    let ch = exact(hn as i128, hd as i128)?;
    // Desplazamientos con signo.
    let (xn, yn) = (xn as i32 as i128, yn as i32 as i128);
    let (xd, yd) = (xd as i128, yd as i128);
    // izquierda = desplazamiento + (w - cw) / 2, en fraccion de denominador 2 * xd.
    let left = exact(2 * xn + (w as i128 - cw) * xd, 2 * xd)?;
    let top = exact(2 * yn + (h as i128 - ch) * yd, 2 * yd)?;
    if cw <= 0 || ch <= 0 || left < 0 || top < 0 || left + cw > w as i128 || top + ch > h as i128 {
        return Err(Error::Corrupt("clap fuera de la imagen"));
    }
    Ok(Transform::Crop(left as u32, top as u32, cw as u32, ch as u32))
}

/// Analiza el archivo entero, con los datos de las imagenes ya extraidos.
pub(crate) fn parse(file: &[u8]) -> Result<Avif, Error> {
    if !is_avif(file) {
        return Err(Error::UnknownFormat);
    }
    let mut budget = Budget { boxes: 0 };
    let top = boxes(file, &mut budget)?;
    let ftyp = find(&top, b"ftyp").ok_or(Error::Corrupt("sin ftyp"))?;
    let animated = brands(ftyp.body).any(|b| b == b"avis") && find(&top, b"moov").is_some();
    let meta = find(&top, b"meta").ok_or(if animated { Error::Unsupported("AVIF animado sin imagen fija") } else { Error::Corrupt("sin meta") })?;
    let m = parse_meta(meta.body, &mut budget)?;
    let mut data_budget = file.len();
    let color = m.coded(file, m.primary, &mut data_budget)?;
    // Transparencia: el elemento que dice ser alfa auxiliar del principal.
    let mut alpha = None;
    for (kind, from, to) in &m.refs {
        if kind != b"auxl" || !to.contains(&m.primary) {
            continue;
        }
        let is_alpha = m.props_of(*from).any(|(p, _)| matches!(p, Prop::AuxC(t) if ALPHA_URNS.contains(&&t[..])));
        if is_alpha {
            let a = m.coded(file, *from, &mut data_budget)?;
            if a.size() != color.size() {
                return Err(Error::Corrupt("alfa de otro tamano"));
            }
            alpha = Some((*from, a));
            break;
        }
    }
    let premultiplied = alpha.as_ref().is_some_and(|(id, _)| m.refs_from(b"prem", m.primary).is_some_and(|t| t.contains(id)));
    let mut nclx = None;
    let mut transforms = Vec::new();
    let (mut w, mut h) = color.size();
    let mut seen = [false; 3];
    for (p, _) in m.props_of(m.primary) {
        let slot = match p {
            Prop::Nclx(c) => {
                nclx.get_or_insert(*c);
                continue;
            }
            Prop::Clap(c) => {
                // Como Chrome: un `clap` invalido o que no empieza en (0, 0) se ignora y se ve la
                // imagen entera (Chrome no recorta fuera del origen por privacidad: un recorte no
                // debe esconder partes de la imagen que otro programa si mostraria).
                if let Ok(Transform::Crop(0, 0, cw, ch)) = clap(*c, w, h) {
                    (w, h) = (cw, ch);
                    transforms.push(Transform::Crop(0, 0, cw, ch));
                }
                0
            }
            Prop::Irot(a) => {
                if *a != 0 {
                    transforms.push(Transform::Rotate(*a));
                    if a % 2 == 1 {
                        (w, h) = (h, w);
                    }
                }
                1
            }
            Prop::Imir(axis) => {
                transforms.push(Transform::Mirror(*axis));
                2
            }
            _ => continue,
        };
        if std::mem::replace(&mut seen[slot], true) {
            return Err(Error::Corrupt("transformacion repetida"));
        }
    }
    Ok(Avif { color, alpha: alpha.map(|a| a.1), premultiplied, nclx, transforms, animated })
}

/// [`info`] para `read_info`: falla si el decodificador de AV1 no sabra decodificar alguna imagen
/// (lo mira en sus cabeceras, sin decodificarla). Si diera el tamano, la pagina recibiria `load` y
/// una imagen vacia en vez de `error`, y no podria pasar a su alternativa.
pub(crate) fn public_info(file: &[u8]) -> Result<Info, Error> {
    let a = parse(file)?;
    for c in std::iter::once(&a.color).chain(a.alpha.as_ref()) {
        let tiles = match c {
            Coded::Single(t) => std::slice::from_ref(t),
            Coded::Grid { tiles, .. } => &tiles[..],
        };
        for t in tiles {
            rsm_av1::probe(&t.config.obus, &t.data).map_err(av1_error)?;
        }
    }
    info_of(&a)
}

fn av1_error(e: rsm_av1::Error) -> Error {
    match e {
        rsm_av1::Error::Truncated => Error::Truncated,
        rsm_av1::Error::Corrupt(m) => Error::Corrupt(m),
        rsm_av1::Error::Unsupported(m) => Error::Unsupported(m),
        rsm_av1::Error::TooLarge => Error::TooLarge,
    }
}

/// Dimensiones finales (tras recorte y giro) y propiedades.
#[cfg(test)]
pub(crate) fn info(file: &[u8]) -> Result<Info, Error> {
    info_of(&parse(file)?)
}

fn info_of(a: &Avif) -> Result<Info, Error> {
    let (mut w, mut h) = a.color.size();
    for t in &a.transforms {
        match *t {
            Transform::Crop(_, _, cw, ch) => (w, h) = (cw, ch),
            Transform::Rotate(r) if r % 2 == 1 => (w, h) = (h, w),
            _ => {}
        }
    }
    Ok(Info { format: Format::Avif, width: w, height: h, has_alpha: a.alpha.is_some(), animated: a.animated, orientation: 1 })
}

/// Decodificador de AV1: de una imagen del archivo a sus planos.
pub(crate) type Av1Decoder<'f> = &'f mut dyn FnMut(&Tile, &Limits) -> Result<Planes, Error>;

/// El decodificador de AV1 de `rsm-av1`.
pub(crate) fn av1(t: &Tile, limits: &Limits) -> Result<Planes, Error> {
    // El tamano de `ispe` se exige al leer la cabecera de trama, antes de reservar: un flujo
    // mayor que lo declarado no llega a decodificarse.
    let lim = rsm_av1::Limits {
        max_pixels: limits.max_pixels,
        max_dimension: limits.max_dimension,
        max_bytes: limits.max_bytes,
        exact_size: Some((t.width, t.height)),
        threads: crate::decode_threads(),
    };
    let f = rsm_av1::decode_still(&t.config.obus, &t.data, &lim).map_err(av1_error)?;
    let cicp = f.color.map(|c| Cicp { primaries: c.primaries.into(), transfer: c.transfer.into(), matrix: c.matrix.into(), full_range: f.full_range });
    Ok(Planes {
        width: f.width,
        height: f.height,
        depth: f.bit_depth,
        mono: f.mono,
        sub_x: f.sub_x,
        sub_y: f.sub_y,
        full_range: f.full_range,
        cicp,
        y: f.y,
        u: f.u,
        v: f.v,
    })
}

/// Decodifica a RGBA8 premultiplicado con el decodificador de AV1 `av1`.
pub(crate) fn decode_with(file: &[u8], limits: &Limits, av1: Av1Decoder) -> Result<Image, Error> {
    let a = parse(file)?;
    let (w, h) = a.color.size();
    let mut rgba = alloc_rgba(limits, w, h)?;
    let mut cicp = a.nclx;
    let reserved = rgba.len() as u64;
    paint(&a.color, limits, reserved, av1, &mut |p, x0, y0| {
        // Sin `colr`, vale lo que diga el flujo; y si tampoco, lo que fija AVIF.
        let c = cicp.or(p.cicp).unwrap_or(Cicp::AVIF_DEFAULT);
        cicp = Some(c);
        let full = a.nclx.map_or(p.full_range, |n| n.full_range);
        yuv::to_rgba(p, c.matrix, full, &mut rgba, w, h, x0, y0)
    })?;
    if let Some(alpha) = &a.alpha {
        paint(alpha, limits, reserved, av1, &mut |p, x0, y0| yuv::alpha_into(p, &mut rgba, w, h, x0, y0))?;
        if !a.premultiplied {
            for px in rgba.chunks_exact_mut(4) {
                let al = px[3];
                if al != 255 {
                    px[0] = premul(px[0], al);
                    px[1] = premul(px[1], al);
                    px[2] = premul(px[2], al);
                }
            }
        } else {
            for px in rgba.chunks_exact_mut(4) {
                let al = px[3];
                px[0] = px[0].min(al);
                px[1] = px[1].min(al);
                px[2] = px[2].min(al);
            }
        }
    }
    let (mut rgba, mut w, mut h) = (rgba, w, h);
    for t in &a.transforms {
        (rgba, w, h) = match *t {
            Transform::Crop(x, y, cw, ch) => (crop(&rgba, w, x, y, cw, ch), cw, ch),
            // Cuartos de vuelta en sentido contrario a las agujas: orientaciones EXIF 8, 3 y 6.
            Transform::Rotate(r) => orient(rgba, w, h, [1, 8, 3, 6][r as usize & 3]),
            Transform::Mirror(mode) => orient(rgba, w, h, if mode == 0 { 4 } else { 2 }),
        };
    }
    Ok(Image { width: w, height: h, rgba, complete: true, gamma: None })
}

/// Decodifica cada imagen de `c` y la entrega con su posicion en el lienzo; `reserved` son los
/// bytes que ya ocupa el lienzo.
fn paint(c: &Coded, limits: &Limits, reserved: u64, av1: Av1Decoder, put: &mut dyn FnMut(&Planes, u32, u32) -> Result<(), Error>) -> Result<(), Error> {
    // Lo que queda para decodificar, con el lienzo ya reservado.
    let lim = Limits { max_bytes: limits.max_bytes.saturating_sub(reserved), ..*limits };
    let one = |t: &Tile, av1: &mut dyn FnMut(&Tile, &Limits) -> Result<Planes, Error>| -> Result<Planes, Error> {
        // Antes de decodificar: la imagen y la memoria de trabajo del decodificador (que incluye
        // los planos de salida) caben en lo que queda.
        lim.check(t.width, t.height)?;
        // Con el formato que dice `av1C`; si el flujo trae otro, `rsm-av1` lo vuelve a mirar con la
        // cabecera de secuencia, tambien antes de reservar.
        let c = &t.config;
        if rsm_av1::work_bytes(t.width, t.height, c.monochrome, c.sub_x, c.sub_y) > lim.max_bytes {
            return Err(Error::TooLarge);
        }
        let p = av1(t, &lim)?;
        // El flujo tiene el tamano que declara el contenedor. El formato lo decide el flujo, como
        // en libavif (no compara `av1C` con la cabecera de secuencia).
        if (p.width, p.height) != (t.width, t.height) {
            return Err(Error::Corrupt("el flujo AV1 no coincide con el contenedor"));
        }
        // Los planos los valida quien los lee (`yuv::to_rgba` y `yuv::alpha_into`).
        Ok(p)
    };
    match c {
        Coded::Single(t) => put(&one(t, av1)?, 0, 0),
        Coded::Grid { cols, tiles, .. } => {
            for (i, t) in tiles.iter().enumerate() {
                let (col, row) = (i as u32 % cols, i as u32 / cols);
                put(&one(t, av1)?, col * t.width, row * t.height)?;
            }
            Ok(())
        }
    }
}

fn crop(rgba: &[u8], w: u32, x: u32, y: u32, cw: u32, ch: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(cw as usize * ch as usize * 4);
    for row in y..y + ch {
        let s = (row as usize * w as usize + x as usize) * 4;
        out.extend_from_slice(&rgba[s..s + cw as usize * 4]);
    }
    out
}

#[cfg(test)]
mod tests;
