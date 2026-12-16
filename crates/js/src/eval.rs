//! Del texto fuente al codigo cargado en el heap: scripts, `eval` y `Function`.

use crate::bytecode::{Const, EvalEnv, Unit};
use crate::heap::*;
use crate::lexer::SynErr;
use crate::parser::{EvalCtx, Goal};
use crate::runtime::*;
use crate::strings::Str;
use crate::value::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// Tamano maximo de un fuente en unidades UTF-16.
pub(crate) const MAX_SOURCE: usize = 64 << 20;

/// Fuentes de hasta este tamano se compilan en el hilo actual.
const INLINE_SOURCE: usize = 2048;
/// Profundidades admitidas en el hilo actual: el analisis y la compilacion son
/// recursivos y la pila del llamante puede ser pequena.
const INLINE_PARSE_DEPTH: u32 = 48;
const INLINE_COMPILE_DEPTH: u32 = 96;
/// Pila del hilo auxiliar y profundidad de compilacion que admite.
const BIG_STACK: usize = 192 << 20;
const BIG_COMPILE_DEPTH: u32 = 20_000;

fn parse_compile(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, compile_depth: u32, env: Option<Arc<EvalEnv>>) -> Result<Unit, SynErr> {
    let parsed = crate::parser::parse(text, goal, strict, parse_depth)?;
    crate::compiler::compile(&parsed, goal, env, compile_depth)
}

/// Profundidad sintactica maxima admitida por la pila del hilo auxiliar.
const MAX_PARSE_DEPTH: u32 = 4000;

/// Ejecuta `f(profundidad de analisis, profundidad de compilacion)`. Los fuentes
/// pequenos y poco anidados se procesan en el hilo actual; el resto, en un hilo
/// auxiliar con pila amplia (el resultado no depende del heap).
fn on_big_stack<T: Send>(len: usize, parse_depth: u32, f: impl Fn(u32, u32) -> Result<T, SynErr> + Sync) -> Result<T, SynErr> {
    let parse_depth = parse_depth.min(MAX_PARSE_DEPTH);
    let small = || f(parse_depth.min(INLINE_PARSE_DEPTH), INLINE_COMPILE_DEPTH);
    if len <= INLINE_SOURCE {
        match small() {
            Err(e) if e.too_deep => {}
            r => return r,
        }
    }
    let r = std::thread::scope(|s| {
        let h = std::thread::Builder::new().stack_size(BIG_STACK).spawn_scoped(s, || f(parse_depth, BIG_COMPILE_DEPTH));
        h.ok().and_then(|h| h.join().ok())
    });
    // Sin hilo auxiliar solo se admite lo que cabe en la pila actual.
    r.unwrap_or_else(small)
}

fn front_end(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, env: Option<Arc<EvalEnv>>) -> Result<Unit, SynErr> {
    on_big_stack(text.len(), parse_depth, |p, c| parse_compile(text, goal, strict, p, c, env.clone()))
}
fn parse_only(text: &[u16], goal: &Goal, parse_depth: u32) -> Result<(), SynErr> {
    on_big_stack(text.len(), parse_depth, |p, _| crate::parser::parse(text, goal, false, p).map(|_| ()))
}

impl Runtime {
    pub(crate) fn syntax_err(&mut self, e: &SynErr, src: &Source) -> Value {
        let (l, c) = src.line_col(e.pos);
        let kind = if e.too_deep { ErrKind::Range } else { ErrKind::Syntax };
        let v = self.err(kind, &e.msg);
        if let Some(o) = v.as_obj() {
            let s = self.str(&format!("    at {}:{l}:{c}", src.name));
            self.def(o, atom::STACK, s, A_WC);
        }
        v
    }

    /// Carga una unidad compilada; devuelve el codigo raiz.
    pub(crate) fn load_unit(&mut self, unit: Unit, source: Rc<Source>, eval: bool) -> Res<(CodeId, Rc<Code>)> {
        let mut consts = Vec::with_capacity(unit.consts.len());
        for c in &unit.consts {
            consts.push(match c {
                Const::Str(s) => {
                    let id = self.heap.intern(Str::from_u16(s));
                    self.tmp.push(Value::str(id));
                    Value::str(id)
                }
                Const::Num(n) => Value::number(*n),
                Const::BigInt(hex) => {
                    let digits: Vec<u8> = hex.iter().map(|&c| c as u8).collect();
                    let b = crate::bigint::Big::parse(&digits, 16).unwrap_or_default();
                    self.new_big(b)?
                }
            });
        }
        let globals = unit.globals.iter().filter_map(|&(c, k)| consts[c as usize].as_str().map(|s| (s, k))).collect();
        let data = Rc::new(UnitData::new(consts, source, globals, eval));
        let mut ids: Vec<CodeId> = Vec::with_capacity(unit.funcs.len());
        let mut last = None;
        for f in unit.funcs {
            let mut keys = Vec::with_capacity(f.keys.len());
            for &k in &f.keys {
                let key = match data.consts[k as usize].as_str() {
                    Some(s) => {
                        let st = self.s(s);
                        self.key_of_str(st)
                    }
                    None => atom::EMPTY,
                };
                keys.push(key);
            }
            let as_str = |i: u32| data.consts[i as usize].as_str().unwrap_or(sk(atom::EMPTY));
            let templates: Vec<Vec<(Option<StrId>, StrId)>> = f.templates.iter().map(|t| t.iter().map(|&(c, r)| (c.map(as_str), as_str(r))).collect()).collect();
            let code = Rc::new(Code {
                ops: f.ops,
                keys,
                consts: data.clone(),
                handlers: f.handlers,
                pos: f.pos,
                nparams: f.nparams,
                nregs: f.nregs.max(1),
                length: f.length,
                flags: f.flags,
                name: as_str(f.name),
                args_reg: f.args_reg,
                rest_reg: f.rest_reg,
                upvals: f.upvals,
                src: f.src,
                children: f.children.iter().map(|&c| ids[c as usize]).collect(),
                evals: f.evals,
                tpl_cache: RefCell::new(vec![Value::UNDEFINED; templates.len()]),
                templates,
            });
            let id = self.heap.alloc_code(code.clone());
            ids.push(id);
            last = Some((id, code));
        }
        if self.heap.bytes > self.heap.limit {
            return Err(self.oom());
        }
        last.ok_or_else(|| self.type_err("empty unit"))
    }

    /// Analiza y compila; devuelve la funcion raiz lista para llamar.
    pub(crate) fn compile_source(&mut self, text: &[u16], name: &str, goal: Goal, strict: bool, env: Option<Arc<EvalEnv>>, ups: Rc<[Value]>) -> Res<ObjId> {
        if text.len() > MAX_SOURCE {
            return Err(self.range_err("Source text is too large"));
        }
        self.charge(text.len())?;
        let source = Rc::new(Source::new(name, text));
        let is_eval = matches!(goal, Goal::Eval(_));
        let unit = match front_end(text, &goal, strict, self.limits.parse_depth, env) {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        let (id, code) = self.load_unit(unit, source, is_eval)?;
        Ok(self.make_closure(id, code, ups))
    }

    /// Compila codigo de `eval`; con `env` es un eval directo.
    pub(crate) fn compile_eval(&mut self, src: StrId, env: Option<Arc<EvalEnv>>, ups: Rc<[Value]>) -> Res<ObjId> {
        let text = self.s(src).to_units();
        let (ctx, strict) = match &env {
            Some(e) => (e.ctx.clone(), e.strict),
            None => (EvalCtx::default(), false),
        };
        self.compile_source(&text, "<eval>", Goal::Eval(ctx), strict, env, ups)
    }

    /// Evalua un script global.
    pub(crate) fn eval_script(&mut self, text: &[u16], name: &str) -> Res<Value> {
        let f = self.compile_source(text, name, Goal::Script, false, None, Rc::from([]))?;
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }

    /// Solo analisis sintactico (scripts o modulos).
    pub(crate) fn check_syntax(&mut self, text: &[u16], name: &str, module: bool) -> Res<()> {
        let goal = if module { Goal::Module } else { Goal::Script };
        match parse_only(text, &goal, self.limits.parse_depth) {
            Ok(()) => Ok(()),
            Err(e) => {
                let source = Source::new(name, text);
                Err(self.syntax_err(&e, &source))
            }
        }
    }

    /// `new Function(...)` y parientes: `kind` 0 normal, 1 generador, 2 async, 3 generador async.
    pub(crate) fn make_dynamic_function(&mut self, params: &[Value], body: Value, kind: u8) -> Res<Value> {
        let mut text: Vec<u16> = Vec::new();
        let prefix = ["function", "function*", "async function", "async function*"][kind as usize & 3];
        text.extend(format!("({prefix} anonymous(").encode_utf16());
        for (i, &p) in params.iter().enumerate() {
            if i > 0 {
                text.push(44);
            }
            let s = self.to_str(p)?;
            text.extend(s.view().iter());
        }
        text.extend("\n) {\n".encode_utf16());
        let brace = text.len() as u32 - 2;
        let b = self.to_str(body)?;
        // Los parametros y el cuerpo deben ser validos por separado.
        let mut probe: Vec<u16> = format!("({prefix} anonymous(\n) {{\n").encode_utf16().collect();
        probe.extend(b.view().iter());
        probe.extend("\n})".encode_utf16());
        let src = Source::new("<function>", &probe);
        if let Err(e) = parse_only(&probe, &Goal::Script, self.limits.parse_depth) {
            return Err(self.syntax_err(&e, &src));
        }
        text.extend(b.view().iter());
        text.extend("\n})".encode_utf16());
        // Se analiza sin el parentesis exterior; la llave del cuerpo debe estar donde se espera.
        let inner = &text[1..text.len() - 1];
        let f = self.compile_source(inner, "<function>", Goal::Function(brace - 1), false, None, Rc::from([]))?;
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }
}
