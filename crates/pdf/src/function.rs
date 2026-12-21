//! Funciones de PDF (ISO 32000-1, 7.10): muestreadas (tipo 0), exponenciales (2), por tramos (3) y
//! calculadora PostScript (4). Las usan los espacios de color Separation y DeviceN, los sombreados y
//! las mascaras suaves.
//!
//! Todo esta acotado: entradas y salidas por [`MAX_IO`], muestras por los bytes del stream y por
//! [`MAX_SAMPLES`], tramos anidados por [`MAX_DEPTH`], nodos de una funcion por [`MAX_NODES`] y la
//! calculadora por pila ([`MAX_STACK`]) y por tamano del programa ([`MAX_PS_OPS`]: no tiene bucles,
//! asi que una llamada ejecuta como mucho tantas instrucciones como tiene). Una funcion que falla al
//! evaluarse da ceros, nunca un panico.
//!
//! Cada evaluacion anota su trabajo (instrucciones, esquinas interpoladas...) en un contador del
//! hilo que el documento cobra a su presupuesto ([`Document::charge_functions`]): asi lo cobran
//! tambien los espacios de color y los sombreados, que evaluan sin ver el documento. Las funciones
//! con referencia se analizan una vez por documento (una funcion de tramos que repite referencias
//! no se expande).

use crate::Error;
use crate::document::Document;
use crate::lexer::{Lexer, Token};
use crate::object::{Dict, Object};
use std::cell::Cell;
use std::rc::Rc;

/// Entradas o salidas de una funcion.
pub const MAX_IO: usize = 32;
/// Entradas de una funcion muestreada (el coste de interpolar crece con 2^m).
pub const MAX_SAMPLED_INPUTS: usize = 8;
/// Funciones por tramos anidadas.
pub const MAX_DEPTH: usize = 8;
/// Tramos de una funcion de tipo 3.
pub const MAX_STITCH: usize = 1024;
/// Pila de la calculadora PostScript.
pub const MAX_STACK: usize = 100;
/// Operadores de un programa PostScript.
pub const MAX_PS_OPS: usize = 65536;
/// Muestras de una funcion muestreada (cada una ocupa 4 bytes).
pub const MAX_SAMPLES: u64 = 16 << 20;
/// Funciones que crea el analisis de una funcion (las de tramos y los arrays cuentan sus hijas).
pub const MAX_NODES: usize = 4096;

thread_local! {
    /// Trabajo de las evaluaciones aun sin cobrar.
    static WORK: Cell<u64> = const { Cell::new(0) };
}

fn work(n: u64) {
    WORK.with(|w| w.set(w.get().saturating_add(n)));
}

/// Trabajo de las evaluaciones desde la ultima llamada (lo cobra el documento).
pub(crate) fn take_work() -> u64 {
    WORK.with(|w| w.replace(0))
}

#[derive(Clone, Debug)]
pub enum Function {
    Sampled(Sampled),
    Exponential {
        domain: [f64; 2],
        c0: Vec<f64>,
        c1: Vec<f64>,
        n: f64,
        range: Option<Vec<f64>>,
    },
    Stitching {
        domain: [f64; 2],
        functions: Vec<Rc<Function>>,
        bounds: Vec<f64>,
        encode: Vec<f64>,
        range: Option<Vec<f64>>,
    },
    PostScript {
        domain: Vec<f64>,
        range: Vec<f64>,
        code: Rc<[Ps]>,
    },
    /// Array de funciones de una salida (forma alternativa de `/Function` en sombreados).
    Array(Vec<Rc<Function>>),
}

#[derive(Clone, Debug)]
pub struct Sampled {
    domain: Vec<f64>,
    range: Vec<f64>,
    size: Vec<usize>,
    encode: Vec<f64>,
    decode: Vec<f64>,
    /// Muestras normalizadas a 0..1, `outputs` por punto.
    samples: Rc<[f32]>,
    outputs: usize,
}

/// Instruccion de la calculadora. `If` y `IfElse` llevan el tamano de sus bloques, que siguen
/// inmediatamente en el vector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ps {
    Num(f64),
    Bool(bool),
    Op(PsOp),
    /// Salta `n` instrucciones si la condicion es falsa.
    JumpIfFalse(usize),
    Jump(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsOp {
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Bitshift,
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
    Ne,
    Not,
    Or,
    Xor,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

fn nums(doc: &Document, d: &Dict, key: &str) -> Result<Option<Vec<f64>>, Error> {
    let Some(o) = doc.get_key(d, key)? else { return Ok(None) };
    let Some(a) = o.as_array() else { return Ok(None) };
    if a.len() > 2 * MAX_IO.max(MAX_STITCH) {
        return Err(Error::Limit("elementos de un array de funcion"));
    }
    let mut v = Vec::with_capacity(a.len());
    for x in a {
        v.push(doc.resolve(x)?.as_f64().unwrap_or(0.0));
    }
    Ok(Some(v))
}

fn clip(x: f64, lo: f64, hi: f64) -> f64 {
    if x.is_nan() {
        lo
    } else if lo <= hi {
        x.clamp(lo, hi)
    } else {
        x.clamp(hi, lo)
    }
}

fn interpolate(x: f64, x0: f64, x1: f64, y0: f64, y1: f64) -> f64 {
    if (x1 - x0).abs() < 1e-300 { y0 } else { y0 + (x - x0) * (y1 - y0) / (x1 - x0) }
}

impl Function {
    /// Lee una funcion (diccionario o stream, o un array de ellas).
    pub fn parse(doc: &Document, o: &Object) -> Result<Function, Error> {
        let mut nodes = 0;
        Function::parse_at(doc, o, 0, &mut nodes).map(Rc::unwrap_or_clone)
    }

    /// Analiza `o`; con referencia, una vez por documento.
    fn parse_at(doc: &Document, o: &Object, depth: usize, nodes: &mut usize) -> Result<Rc<Function>, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("funciones anidadas"));
        }
        let r = o.as_ref();
        if let Some(f) = r.and_then(|r| doc.cached_function(r)) {
            return Ok(f);
        }
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(Error::Limit("nodos de una funcion"));
        }
        let f = Rc::new(Function::parse_node(doc, o, depth, nodes)?);
        if let Some(r) = r {
            doc.cache_function(r, f.clone());
        }
        Ok(f)
    }

    fn parse_node(doc: &Document, o: &Object, depth: usize, nodes: &mut usize) -> Result<Function, Error> {
        let o = doc.resolve(o)?;
        if let Some(a) = o.as_array() {
            if a.is_empty() || a.len() > MAX_IO {
                return Err(Error::Syntax("array de funciones", 0));
            }
            let mut v = Vec::with_capacity(a.len());
            for f in a {
                v.push(Function::parse_at(doc, f, depth + 1, nodes)?);
            }
            return Ok(Function::Array(v));
        }
        let d = o.as_dict().ok_or(Error::Syntax("funcion", 0))?;
        let domain = nums(doc, d, "Domain")?.unwrap_or_else(|| vec![0.0, 1.0]);
        if domain.len() < 2 || domain.len() % 2 != 0 || domain.len() > 2 * MAX_IO {
            return Err(Error::Syntax("/Domain de funcion", 0));
        }
        let range = nums(doc, d, "Range")?;
        if let Some(r) = &range
            && (r.len() % 2 != 0 || r.len() > 2 * MAX_IO)
        {
            return Err(Error::Syntax("/Range de funcion", 0));
        }
        match doc.get_key(d, "FunctionType")?.and_then(|t| t.as_int()) {
            Some(0) => {
                let s = o.as_stream().ok_or(Error::Syntax("funcion muestreada sin stream", 0))?;
                Ok(Function::Sampled(Sampled::parse(doc, d, s, domain, range.ok_or(Error::Syntax("/Range", 0))?)?))
            }
            Some(2) => {
                let c0 = nums(doc, d, "C0")?.unwrap_or_else(|| vec![0.0]);
                let c1 = nums(doc, d, "C1")?.unwrap_or_else(|| vec![1.0]);
                if c0.len() != c1.len() || c0.is_empty() || c0.len() > MAX_IO {
                    return Err(Error::Syntax("/C0 y /C1", 0));
                }
                let n = doc.get_key(d, "N")?.and_then(|n| n.as_f64()).unwrap_or(1.0);
                Ok(Function::Exponential { domain: [domain[0], domain[1]], c0, c1, n, range })
            }
            Some(3) => {
                let fs = doc.get_key(d, "Functions")?.ok_or(Error::Syntax("/Functions", 0))?;
                let fs = fs.as_array().ok_or(Error::Syntax("/Functions", 0))?;
                if fs.is_empty() {
                    return Err(Error::Syntax("/Functions", 0));
                }
                if fs.len() > MAX_STITCH {
                    return Err(Error::Limit("tramos de una funcion"));
                }
                let mut functions = Vec::with_capacity(fs.len());
                for f in fs {
                    functions.push(Function::parse_at(doc, f, depth + 1, nodes)?);
                }
                let bounds = nums(doc, d, "Bounds")?.unwrap_or_default();
                let encode = nums(doc, d, "Encode")?.unwrap_or_default();
                if bounds.len() + 1 != functions.len() || encode.len() < 2 * functions.len() {
                    return Err(Error::Syntax("/Bounds o /Encode", 0));
                }
                Ok(Function::Stitching { domain: [domain[0], domain[1]], functions, bounds, encode, range })
            }
            Some(4) => {
                let s = o.as_stream().ok_or(Error::Syntax("funcion PostScript sin stream", 0))?;
                let src = doc.shared_stream_bytes(s)?;
                let code = parse_ps(&src, doc.limits())?;
                doc.budget().steps(code.len() as u64)?;
                let range = range.ok_or(Error::Syntax("/Range", 0))?;
                Ok(Function::PostScript { domain, range, code: code.into() })
            }
            _ => Err(Error::Unsupported("tipo de funcion")),
        }
    }

    /// Memoria aproximada de la funcion (para la cache del documento).
    pub(crate) fn mem_size(&self) -> usize {
        let base = std::mem::size_of::<Function>();
        match self {
            Function::Sampled(s) => base + s.samples.len() * 4,
            Function::PostScript { code, .. } => base + code.len() * std::mem::size_of::<Ps>(),
            Function::Stitching { functions, .. } => base + functions.len() * 64,
            Function::Array(v) => base + v.len() * 8,
            Function::Exponential { c0, .. } => base + c0.len() * 16,
        }
    }

    /// Numero de salidas, si se sabe sin evaluar.
    pub fn outputs(&self) -> usize {
        match self {
            Function::Sampled(s) => s.outputs,
            Function::Exponential { c0, .. } => c0.len(),
            Function::Stitching { functions, .. } => functions.first().map_or(1, |f| f.outputs()),
            Function::PostScript { range, .. } => range.len() / 2,
            Function::Array(v) => v.len(),
        }
    }

    /// Evalua la funcion. `out` se vacia y recibe las salidas. El trabajo queda anotado para
    /// [`Document::charge_functions`].
    pub fn eval(&self, input: &[f64], out: &mut Vec<f64>) {
        out.clear();
        self.eval_at(input, out, 0);
    }

    fn eval_at(&self, input: &[f64], out: &mut Vec<f64>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        work(1);
        match self {
            Function::Sampled(s) => s.eval(input, out),
            Function::Exponential { domain, c0, c1, n, range } => {
                let x = clip(input.first().copied().unwrap_or(0.0), domain[0], domain[1]);
                let xn = x.powf(*n);
                for (a, b) in c0.iter().zip(c1) {
                    out.push(a + xn * (b - a));
                }
                clip_range(out, range.as_deref());
            }
            Function::Stitching { domain, functions, bounds, encode, range } => {
                let x = clip(input.first().copied().unwrap_or(0.0), domain[0], domain[1]);
                let k = bounds.iter().position(|&b| x < b).unwrap_or(bounds.len());
                let lo = if k == 0 { domain[0] } else { bounds[k - 1] };
                let hi = if k == bounds.len() { domain[1] } else { bounds[k] };
                let e = interpolate(x, lo, hi, encode[2 * k], encode[2 * k + 1]);
                functions[k].eval_at(&[e], out, depth + 1);
                clip_range(out, range.as_deref());
            }
            Function::PostScript { domain, range, code } => {
                let mut stack: Vec<f64> = Vec::with_capacity(16);
                for (i, &x) in input.iter().enumerate().take(domain.len() / 2) {
                    stack.push(clip(x, domain[2 * i], domain[2 * i + 1]));
                }
                let (ok, steps) = run_ps(code, &mut stack);
                work(steps as u64);
                if ok.is_none() {
                    stack.clear();
                }
                let n = range.len() / 2;
                let base = stack.len().saturating_sub(n);
                for i in 0..n {
                    let v = stack.get(base + i).copied().unwrap_or(0.0);
                    out.push(clip(v, range[2 * i], range[2 * i + 1]));
                }
            }
            Function::Array(v) => {
                let mut tmp = Vec::new();
                for f in v {
                    tmp.clear();
                    f.eval_at(input, &mut tmp, depth + 1);
                    out.push(tmp.first().copied().unwrap_or(0.0));
                }
            }
        }
        for v in out.iter_mut() {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
    }
}

fn clip_range(out: &mut [f64], range: Option<&[f64]>) {
    if let Some(r) = range {
        for (i, v) in out.iter_mut().enumerate() {
            if let (Some(&lo), Some(&hi)) = (r.get(2 * i), r.get(2 * i + 1)) {
                *v = clip(*v, lo, hi);
            }
        }
    }
}

impl Sampled {
    fn parse(doc: &Document, d: &Dict, s: &crate::object::Stream, domain: Vec<f64>, range: Vec<f64>) -> Result<Sampled, Error> {
        let m = domain.len() / 2;
        let outputs = range.len() / 2;
        if m == 0 || m > MAX_SAMPLED_INPUTS || outputs == 0 || outputs > MAX_IO {
            return Err(Error::Limit("entradas o salidas de funcion muestreada"));
        }
        let size: Vec<usize> = nums(doc, d, "Size")?.unwrap_or_default().iter().map(|&v| v.clamp(0.0, 1e9) as usize).collect();
        if size.len() != m || size.contains(&0) {
            return Err(Error::Syntax("/Size", 0));
        }
        let bps = doc.get_key(d, "BitsPerSample")?.and_then(|v| v.as_int()).unwrap_or(0);
        if !matches!(bps, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
            return Err(Error::Syntax("/BitsPerSample", 0));
        }
        let data = doc.shared_stream_bytes(s)?;
        // Muestras que caben en los datos: el producto de /Size no puede pedir mas memoria.
        let mut total: u64 = outputs as u64;
        for &v in &size {
            total = total.saturating_mul(v as u64);
        }
        let avail = (data.len() as u64).saturating_mul(8) / bps as u64;
        if total > avail {
            return Err(Error::Syntax("funcion muestreada sin datos suficientes", 0));
        }
        if total > MAX_SAMPLES {
            return Err(Error::Limit("muestras de una funcion"));
        }
        doc.budget().decoded(total as usize * 4)?;
        let encode = nums(doc, d, "Encode")?.filter(|e| e.len() >= 2 * m).unwrap_or_else(|| size.iter().flat_map(|&n| [0.0, (n - 1) as f64]).collect());
        let decode = nums(doc, d, "Decode")?.filter(|e| e.len() >= 2 * outputs).unwrap_or_else(|| range.clone());
        let max = ((1u64 << bps) - 1) as f64;
        let mut samples = Vec::with_capacity(total as usize);
        let mut bits = BitReader { data: &data, pos: 0 };
        for _ in 0..total {
            samples.push((bits.read(bps as u32) as f64 / max) as f32);
        }
        Ok(Sampled { domain, range, size, encode, decode, samples: samples.into(), outputs })
    }

    fn eval(&self, input: &[f64], out: &mut Vec<f64>) {
        let m = self.size.len();
        // Posicion en la rejilla de cada entrada: indice entero y fraccion.
        let mut idx = [0usize; MAX_SAMPLED_INPUTS];
        let mut frac = [0f64; MAX_SAMPLED_INPUTS];
        for i in 0..m {
            let x = clip(input.get(i).copied().unwrap_or(0.0), self.domain[2 * i], self.domain[2 * i + 1]);
            let e = interpolate(x, self.domain[2 * i], self.domain[2 * i + 1], self.encode[2 * i], self.encode[2 * i + 1]);
            let e = clip(e, 0.0, (self.size[i] - 1) as f64);
            let f = e.floor();
            idx[i] = f as usize;
            frac[i] = e - f;
            if idx[i] + 1 >= self.size[i] {
                idx[i] = self.size[i] - 1;
                frac[i] = 0.0;
            }
        }
        work((self.outputs << m) as u64);
        for j in 0..self.outputs {
            // Interpolacion multilineal sobre las 2^m esquinas.
            let mut acc = 0.0;
            for corner in 0..(1usize << m) {
                let mut w = 1.0;
                let mut off = 0usize;
                let mut stride = 1usize;
                for i in 0..m {
                    let hi = corner >> i & 1 == 1;
                    if hi && frac[i] == 0.0 {
                        w = 0.0;
                        break;
                    }
                    w *= if hi { frac[i] } else { 1.0 - frac[i] };
                    off += (idx[i] + hi as usize) * stride;
                    stride *= self.size[i];
                }
                if w != 0.0 {
                    acc += w * self.samples.get(off * self.outputs + j).copied().unwrap_or(0.0) as f64;
                }
            }
            let v = self.decode[2 * j] + acc * (self.decode[2 * j + 1] - self.decode[2 * j]);
            out.push(clip(v, self.range[2 * j], self.range[2 * j + 1]));
        }
    }
}

/// Lector de bits big-endian; al acabarse los datos da ceros.
pub(crate) struct BitReader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl BitReader<'_> {
    pub fn read(&mut self, n: u32) -> u32 {
        let mut v: u32 = 0;
        for _ in 0..n {
            let byte = self.data.get(self.pos / 8).copied().unwrap_or(0);
            let bit = (byte >> (7 - self.pos % 8)) & 1;
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        v
    }

    /// Salta al siguiente byte entero (fin de fila de imagen).
    pub fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
}

fn ps_op(k: &[u8]) -> Option<PsOp> {
    use PsOp::*;
    Some(match k {
        b"abs" => Abs,
        b"add" => Add,
        b"atan" => Atan,
        b"ceiling" => Ceiling,
        b"cos" => Cos,
        b"cvi" => Cvi,
        b"cvr" => Cvr,
        b"div" => Div,
        b"exp" => Exp,
        b"floor" => Floor,
        b"idiv" => Idiv,
        b"ln" => Ln,
        b"log" => Log,
        b"mod" => Mod,
        b"mul" => Mul,
        b"neg" => Neg,
        b"round" => Round,
        b"sin" => Sin,
        b"sqrt" => Sqrt,
        b"sub" => Sub,
        b"truncate" => Truncate,
        b"and" => And,
        b"bitshift" => Bitshift,
        b"eq" => Eq,
        b"ge" => Ge,
        b"gt" => Gt,
        b"le" => Le,
        b"lt" => Lt,
        b"ne" => Ne,
        b"not" => Not,
        b"or" => Or,
        b"xor" => Xor,
        b"copy" => Copy,
        b"dup" => Dup,
        b"exch" => Exch,
        b"index" => Index,
        b"pop" => Pop,
        b"roll" => Roll,
        _ => return None,
    })
}

/// Compila `{ ... }` a instrucciones planas con saltos, sin recursion: cada `{` abre un bloque y
/// `if`/`ifelse` cierran los ultimos uno o dos.
fn parse_ps(src: &[u8], limits: &crate::Limits) -> Result<Vec<Ps>, Error> {
    let mut lx = Lexer::new(src, limits);
    // Bloques abiertos: instrucciones de cada uno.
    let mut blocks: Vec<Vec<Ps>> = Vec::new();
    // Bloques cerrados que esperan su `if` o `ifelse`, con el nivel del bloque que los contiene.
    let mut done: Vec<(usize, Vec<Ps>)> = Vec::new();
    let mut started = false;
    let mut ops = 0usize;
    while let Some((at, t)) = lx.next_token()? {
        ops += 1;
        if ops > MAX_PS_OPS {
            return Err(Error::Limit("programa PostScript"));
        }
        if blocks.len() > MAX_STACK {
            return Err(Error::Limit("anidado de PostScript"));
        }
        let level = blocks.len();
        // Bloques cerrados de este nivel (como mucho dos: los de un `ifelse`).
        let pending = done.iter().rev().take_while(|(l, _)| *l == level).count();
        match t {
            Token::BraceOpen => {
                if started && blocks.is_empty() {
                    return Err(Error::Syntax("PostScript tras el programa", at));
                }
                if pending >= 2 {
                    return Err(Error::Syntax("bloque sin if", at));
                }
                started = true;
                blocks.push(Vec::new());
            }
            Token::BraceClose => {
                if pending > 0 {
                    return Err(Error::Syntax("bloque sin if", at));
                }
                let b = blocks.pop().ok_or(Error::Syntax("} sin {", at))?;
                if blocks.is_empty() {
                    return Ok(b);
                }
                done.push((blocks.len(), b));
            }
            Token::Keyword(b"if") => {
                if pending != 1 {
                    return Err(Error::Syntax("if sin su bloque", at));
                }
                let (_, a) = done.pop().ok_or(Error::Syntax("if sin bloque", at))?;
                let cur = blocks.last_mut().ok_or(Error::Syntax("if fuera del programa", at))?;
                cur.push(Ps::JumpIfFalse(a.len()));
                cur.extend(a);
            }
            Token::Keyword(b"ifelse") => {
                if pending != 2 {
                    return Err(Error::Syntax("ifelse sin sus bloques", at));
                }
                let (_, b) = done.pop().ok_or(Error::Syntax("ifelse sin bloques", at))?;
                let (_, a) = done.pop().ok_or(Error::Syntax("ifelse sin bloques", at))?;
                let cur = blocks.last_mut().ok_or(Error::Syntax("ifelse fuera del programa", at))?;
                cur.push(Ps::JumpIfFalse(a.len() + 1));
                cur.extend(a);
                cur.push(Ps::Jump(b.len()));
                cur.extend(b);
            }
            t => {
                let p = match t {
                    Token::Int(v) => Ps::Num(v as f64),
                    Token::Real(v) => Ps::Num(v),
                    Token::Keyword(b"true") => Ps::Bool(true),
                    Token::Keyword(b"false") => Ps::Bool(false),
                    Token::Keyword(k) => Ps::Op(ps_op(k).ok_or(Error::Unsupported("operador PostScript"))?),
                    _ => return Err(Error::Syntax("token PostScript", at)),
                };
                if pending > 0 {
                    return Err(Error::Syntax("bloque sin if", at));
                }
                blocks.last_mut().ok_or(Error::Syntax("PostScript fuera de { }", at))?.push(p);
            }
        }
    }
    Err(Error::Truncated(src.len()))
}

/// Ejecuta el programa y devuelve las instrucciones ejecutadas; `None` si la pila se sale de sus
/// limites o falta un operando.
fn run_ps(code: &[Ps], st: &mut Vec<f64>) -> (Option<()>, usize) {
    let mut steps = 0usize;
    let r = run_ps_counted(code, st, &mut steps);
    (r, steps)
}

fn run_ps_counted(code: &[Ps], st: &mut Vec<f64>, steps: &mut usize) -> Option<()> {
    use PsOp::*;
    let mut pc = 0usize;
    // Los booleanos van en la pila como 1.0 y 0.0, igual que hacen los lectores reales. Los
    // saltos van siempre hacia delante: cada instruccion se ejecuta como mucho una vez.
    while let Some(&ins) = code.get(pc) {
        *steps += 1;
        if st.len() > MAX_STACK {
            return None;
        }
        pc += 1;
        match ins {
            Ps::Num(v) => st.push(v),
            Ps::Bool(b) => st.push(b as u8 as f64),
            Ps::Jump(n) => pc += n,
            Ps::JumpIfFalse(n) => {
                if st.pop()? == 0.0 {
                    pc += n;
                }
            }
            Ps::Op(op) => match op {
                Abs | Ceiling | Cos | Cvi | Cvr | Floor | Ln | Log | Neg | Round | Sin | Sqrt | Truncate | Not => {
                    let a = st.pop()?;
                    st.push(match op {
                        Abs => a.abs(),
                        Ceiling => a.ceil(),
                        Cos => a.to_radians().cos(),
                        Cvi | Truncate => a.trunc(),
                        Cvr => a,
                        Floor => a.floor(),
                        Ln => a.ln(),
                        Log => a.log10(),
                        Neg => -a,
                        Round => (a + 0.5).floor(),
                        Sin => a.to_radians().sin(),
                        Sqrt => a.sqrt(),
                        // `not`: logico sobre booleanos y bit a bit sobre enteros.
                        _ => {
                            if a == 0.0 || a == 1.0 {
                                1.0 - a
                            } else {
                                !(a as i64) as f64
                            }
                        }
                    });
                }
                Add | Atan | Div | Exp | Idiv | Mod | Mul | Sub | And | Bitshift | Eq | Ge | Gt | Le | Lt | Ne | Or | Xor => {
                    let b = st.pop()?;
                    let a = st.pop()?;
                    let (ia, ib) = (a as i64, b as i64);
                    st.push(match op {
                        Add => a + b,
                        Atan => {
                            let d = a.atan2(b).to_degrees();
                            if d < 0.0 { d + 360.0 } else { d }
                        }
                        Div => {
                            if b == 0.0 {
                                return None;
                            }
                            a / b
                        }
                        Exp => a.powf(b),
                        Idiv => ia.checked_div(ib)? as f64,
                        Mod => ia.checked_rem(ib)? as f64,
                        Mul => a * b,
                        Sub => a - b,
                        And => (ia & ib) as f64,
                        Or => (ia | ib) as f64,
                        Xor => (ia ^ ib) as f64,
                        Bitshift => {
                            if ib >= 0 {
                                ia.checked_shl(ib.min(63) as u32).unwrap_or(0) as f64
                            } else {
                                ia.checked_shr((-ib).min(63) as u32).unwrap_or(0) as f64
                            }
                        }
                        Eq => (a == b) as u8 as f64,
                        Ge => (a >= b) as u8 as f64,
                        Gt => (a > b) as u8 as f64,
                        Le => (a <= b) as u8 as f64,
                        Lt => (a < b) as u8 as f64,
                        _ => (a != b) as u8 as f64,
                    });
                }
                Copy => {
                    let n = st.pop()?;
                    if !(0.0..=MAX_STACK as f64).contains(&n) {
                        return None;
                    }
                    let n = n as usize;
                    let base = st.len().checked_sub(n)?;
                    for i in 0..n {
                        st.push(st[base + i]);
                    }
                }
                Dup => st.push(*st.last()?),
                Exch => {
                    let n = st.len();
                    if n < 2 {
                        return None;
                    }
                    st.swap(n - 1, n - 2);
                }
                Index => {
                    let n = st.pop()?;
                    if !(0.0..=MAX_STACK as f64).contains(&n) {
                        return None;
                    }
                    let v = *st.get(st.len().checked_sub(1 + n as usize)?)?;
                    st.push(v);
                }
                Pop => {
                    st.pop()?;
                }
                Roll => {
                    let j = st.pop()?;
                    let n = st.pop()?;
                    if !(0.0..=MAX_STACK as f64).contains(&n) || !j.is_finite() {
                        return None;
                    }
                    let n = n as usize;
                    if n > 0 {
                        let base = st.len().checked_sub(n)?;
                        let j = (j as i64).rem_euclid(n as i64) as usize;
                        st[base..].rotate_right(j);
                    }
                }
            },
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ps(src: &str, input: &[f64]) -> Option<Vec<f64>> {
        let code = parse_ps(src.as_bytes(), &crate::Limits::default()).ok()?;
        let mut st = input.to_vec();
        run_ps(&code, &mut st).0?;
        Some(st)
    }

    #[test]
    fn postscript_calculator() {
        assert_eq!(ps("{ 2 mul 1 add }", &[3.0]), Some(vec![7.0]));
        assert_eq!(ps("{ dup 0.5 gt { pop 1 } { pop 0 } ifelse }", &[0.7]), Some(vec![1.0]));
        assert_eq!(ps("{ dup 0.5 gt { pop 1 } { pop 0 } ifelse }", &[0.2]), Some(vec![0.0]));
        assert_eq!(ps("{ 0.5 lt { 9 } if }", &[0.2]), Some(vec![9.0]));
        assert_eq!(ps("{ 1 2 3 3 1 roll }", &[]), Some(vec![3.0, 1.0, 2.0]));
        assert_eq!(ps("{ 1 2 2 copy }", &[]), Some(vec![1.0, 2.0, 1.0, 2.0]));
        assert_eq!(ps("{ 1 0 div }", &[]), None);
        assert_eq!(ps("{ pop }", &[]), None);
        // Bloques mal formados o sin cerrar.
        assert_eq!(ps("{ { 1 } }", &[]), None);
        assert_eq!(ps("{ 1 2 add", &[]), None);
        assert_eq!(ps("{ 1 foo }", &[]), None);
    }

    #[test]
    fn postscript_is_bounded() {
        // Crece la pila sin fin: se corta en MAX_STACK.
        let mut s = String::from("{ ");
        for _ in 0..200 {
            s.push_str("1 dup ");
        }
        s.push('}');
        assert_eq!(ps(&s, &[]), None);
        // Anidado profundo de bloques: error, no recursion.
        let deep = "{ ".repeat(5000);
        assert_eq!(ps(&deep, &[]), None);
    }

    #[test]
    fn bit_reader() {
        let mut r = BitReader { data: &[0b1010_1100, 0xFF], pos: 0 };
        assert_eq!(r.read(1), 1);
        assert_eq!(r.read(3), 0b010);
        r.align();
        assert_eq!(r.read(8), 0xFF);
        assert_eq!(r.read(16), 0);
    }
}
