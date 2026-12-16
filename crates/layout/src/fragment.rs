//! Fragmentos: el resultado del layout. Viven en una arena y se nombran con indices `u32`; las
//! medidas guardadas de cada caja comparten los de sus descendientes.

use crate::geom::{Rect, Sides};
use crate::tree::Tree;
use std::ops::Range;

/// Condiciones con las que se coloca una caja independiente. El ancho ya viene resuelto.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Constraint {
    /// Ancho de la caja de borde.
    pub w: f32,
    /// Alto impuesto de la caja de borde.
    pub h: Option<f32>,
    /// Ancho y alto del bloque contenedor, para los porcentajes.
    pub cb_w: f32,
    pub cb_h: Option<f32>,
    /// El alto impuesto no sirve de referencia a los porcentajes de los hijos.
    pub soft: bool,
    /// Cuanto se baja el contenido de una celda alineada por su linea base.
    pub shift: f32,
}

impl Constraint {
    pub fn new(w: f32, cb_w: f32, cb_h: Option<f32>) -> Self {
        Self {
            w,
            h: None,
            cb_w,
            cb_h,
            soft: false,
            shift: 0.0,
        }
    }
    pub fn height(self, h: Option<f32>) -> Self {
        Self { h, ..self }
    }
}

/// Hijo colocado: esquina de su caja de borde respecto a la del padre.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Link {
    pub frag: u32,
    pub x: f32,
    pub y: f32,
}

/// Margenes contiguos que se colapsan entre si.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct Strut {
    pos: f32,
    neg: f32,
}

impl Strut {
    pub fn add(&mut self, m: f32) {
        if m >= 0.0 {
            self.pos = self.pos.max(m)
        } else {
            self.neg = self.neg.min(m)
        }
    }
    pub fn sum(&self) -> f32 {
        self.pos + self.neg
    }
}

/// Caja de margen de un flotado.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct FloatBox {
    pub rect: Rect,
    pub left: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Edge {
    Start,
    Center,
    End,
}

/// Descendiente fuera de flujo que aun no ha encontrado su bloque contenedor.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Oof {
    pub bx: u32,
    /// Posicion estatica y que borde (o centro) de la caja se coloca ahi.
    pub x: f32,
    pub y: f32,
    pub ax: Edge,
    pub ay: Edge,
}

/// Borde colapsado de una celda o de la tabla, con el origen de su estilo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CollapsedEdge {
    /// Segmento en coordenadas de la rejilla de la tabla: centro de la linea.
    pub x: f32,
    pub y: f32,
    pub length: f32,
    pub width: f32,
    pub vertical: bool,
    /// Caja de la que se toman color y estilo, y lado (0 arriba, 1 derecha, 2 abajo, 3 izq.).
    pub(crate) bx: u32,
    pub side: u8,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Extra {
    pub oofs: Vec<Oof>,
    /// Flotados que sobresalen hacia el contexto de formato que contiene a la caja.
    pub floats: Vec<FloatBox>,
    /// Cuanto sube su contenido por encima de la caja en el contexto de formato.
    pub reach: f32,
    /// Margenes finales que se colapsan con los de fuera.
    pub end: Strut,
    pub edges: Vec<CollapsedEdge>,
    /// Desplazamiento y grosor de las lineas entre columnas de texto: (x, alto).
    pub rules: Vec<(f32, f32)>,
    /// Tamanos usados de las pistas de una rejilla (columnas, filas).
    pub tracks: Option<(Vec<f32>, Vec<f32>)>,
}

pub(crate) mod frag_flag {
    /// Rejilla interior de una tabla: borde, relleno y fondo van aqui y no en la exterior.
    pub const TABLE_GRID: u8 = 1;
    /// Colocado respecto al viewport.
    pub const FIXED: u8 = 2;
    pub const DEAD: u8 = 4;
    /// Fragmento raiz: no corresponde a ninguna caja.
    pub const VIEWPORT: u8 = 16;
}

#[derive(Debug, PartialEq)]
pub struct Frag {
    pub(crate) bx: u32,
    pub w: f32,
    pub h: f32,
    /// Lineas base primera y ultima desde el borde superior; NaN si no tiene.
    pub(crate) first: f32,
    pub(crate) last: f32,
    pub border: Sides,
    pub padding: Sides,
    /// Sitio que ocupan las barras de desplazamiento vertical y horizontal.
    pub gutter: (f32, f32),
    /// Area desplazable, respecto a la esquina de la caja de borde.
    pub overflow: Rect,
    pub kids: Box<[Link]>,
    pub lines: Option<Box<Lines>>,
    pub(crate) extra: Option<Box<Extra>>,
    pub(crate) flags: u8,
}

impl Frag {
    pub(crate) fn new(bx: u32, w: f32, h: f32) -> Self {
        Self {
            bx,
            w,
            h,
            first: f32::NAN,
            last: f32::NAN,
            border: Sides::default(),
            padding: Sides::default(),
            gutter: (0.0, 0.0),
            overflow: Rect::new(0.0, 0.0, w, h),
            kids: Box::default(),
            lines: None,
            extra: None,
            flags: 0,
        }
    }
    /// Caja de relleno sin las barras de desplazamiento.
    pub fn padding_box(&self) -> Rect {
        let b = &self.border;
        Rect::new(
            b.l,
            b.t,
            (self.w - b.hor() - self.gutter.0).max(0.0),
            (self.h - b.ver() - self.gutter.1).max(0.0),
        )
    }
    pub fn content_box(&self) -> Rect {
        let (p, q) = (self.padding_box(), &self.padding);
        Rect::new(
            p.x + q.l,
            p.y + q.t,
            (p.w - q.hor()).max(0.0),
            (p.h - q.ver()).max(0.0),
        )
    }
    pub(crate) fn oofs(&self) -> &[Oof] {
        self.extra.as_ref().map_or(&[], |e| &e.oofs)
    }
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.kids.len() * size_of::<Link>()
            + self.lines.as_ref().map_or(0, |l| {
                size_of::<Lines>()
                    + l.lines.len() * size_of::<Line>()
                    + l.items.len() * size_of::<LineItem>()
            })
            + self.extra.as_ref().map_or(0, |e| {
                size_of::<Extra>()
                    + e.oofs.capacity() * size_of::<Oof>()
                    + e.floats.capacity() * size_of::<FloatBox>()
                    + e.edges.capacity() * size_of::<CollapsedEdge>()
            })
    }
}

/// Lineas de un contexto de formato en linea.
#[derive(Debug, PartialEq, Default)]
pub struct Lines {
    pub lines: Box<[Line]>,
    pub items: Box<[LineItem]>,
}

impl Lines {
    pub fn items_of(&self, l: &Line) -> &[LineItem] {
        &self.items[l.items.start as usize..l.items.end as usize]
    }
}

#[derive(Debug, PartialEq, Clone)]
pub struct Line {
    /// Caja de linea, respecto a la esquina de la caja de borde.
    pub rect: Rect,
    /// Linea base desde el borde superior de la linea.
    pub baseline: f32,
    /// Elementos en orden visual; cada caja en linea va delante de su contenido.
    pub items: Range<u32>,
    /// Texto del contexto que cubre, incluidos los espacios que cuelgan al final.
    pub text: Range<u32>,
    /// Ancho que la justificacion anade a cada espacio.
    pub justify: f32,
    /// Termina en un salto forzado.
    pub forced: bool,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum ItemKind {
    /// Tramo de glifos `glyphs` del tramo formado `run`.
    Text { run: u32, start: u32, end: u32 },
    /// Caja en linea: `items` es cuantos elementos siguientes contiene. `open` y `close`
    /// indican si tiene aqui sus bordes izquierdo y derecho.
    Box { items: u32, open: bool, close: bool },
    /// Caja atomica; `kid` es su posicion en la lista de hijos del fragmento.
    Atomic { kid: u32 },
    /// Puntos suspensivos o guion anadidos al final. `hyphen` distingue el guion.
    Extra { hyphen: bool },
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct LineItem {
    pub kind: ItemKind,
    pub(crate) bx: u32,
    /// Caja de borde del elemento (en el texto, la del contenido).
    pub rect: Rect,
    /// Linea base del texto desde su borde superior.
    pub ascent: f32,
}

#[derive(Default)]
pub(crate) struct Store {
    v: Vec<Frag>,
    free: Vec<u32>,
    /// Fragmentos creados desde la ultima limpieza.
    fresh: usize,
}

impl Store {
    pub fn get(&self, i: u32) -> &Frag {
        &self.v[i as usize]
    }
    pub fn get_mut(&mut self, i: u32) -> &mut Frag {
        &mut self.v[i as usize]
    }
    pub fn add(&mut self, f: Frag) -> u32 {
        self.fresh += 1;
        if let Some(i) = self.free.pop() {
            self.v[i as usize] = f;
            return i;
        }
        self.v.push(f);
        (self.v.len() - 1) as u32
    }

    /// Libera los fragmentos a los que ya no llega nadie. Solo recorre la arena cuando lo
    /// creado desde la ultima vez puede compensarlo.
    pub fn collect(&mut self, tree: &Tree, root: u32) {
        let live = self.v.len() - self.free.len();
        if self.fresh * 4 < live || live == 0 {
            return;
        }
        self.fresh = 0;
        let mut seen = vec![false; self.v.len()];
        let mut stack = vec![root];
        for b in &tree.boxes {
            if let Some(c) = &b.cache {
                stack.extend(c.open.iter().chain(&c.fixed).map(|e| e.1));
            }
        }
        while let Some(i) = stack.pop() {
            if !std::mem::replace(&mut seen[i as usize], true) {
                stack.extend(self.v[i as usize].kids.iter().map(|k| k.frag));
            }
        }
        for (i, s) in seen.into_iter().enumerate() {
            let f = &mut self.v[i];
            if !s && f.flags & frag_flag::DEAD == 0 {
                *f = Frag::new(0, 0.0, 0.0);
                f.flags = frag_flag::DEAD;
                self.free.push(i as u32);
            }
        }
    }

    /// Fragmentos vivos y bytes aproximados.
    pub fn memory(&self) -> (usize, usize) {
        let spare = (self.v.capacity() - self.v.len()) * size_of::<Frag>();
        let used: usize = self.v.iter().map(Frag::bytes).sum();
        (
            self.v.len() - self.free.len(),
            used + spare + self.free.capacity() * 4,
        )
    }
}
