//! Del texto fuente al codigo cargado en el heap: scripts, `eval` y `Function`.

use crate::bytecode::{Const, EnvKind, EnvVar, EvalEnv, Unit, flags};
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
/// Lo mismo para las funciones aplazadas: son muchas y ya se sabe que son validas.
const INLINE_LAZY: usize = 64 << 10;
/// Profundidades admitidas en el hilo actual: el analisis y la compilacion son
/// recursivos y la pila del llamante puede ser pequena.
const INLINE_PARSE_DEPTH: u32 = 48;
const INLINE_COMPILE_DEPTH: u32 = 96;
/// Pila del hilo auxiliar y profundidad de compilacion que admite.
const BIG_STACK: usize = 192 << 20;
const BIG_COMPILE_DEPTH: u32 = 20_000;

fn parse_compile(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, compile_depth: u32, env: Option<Arc<EvalEnv>>, base: u32) -> Result<Unit, SynErr> {
    let parsed = crate::parser::parse(text, goal, strict, parse_depth)?;
    crate::compiler::compile(&parsed, goal, env, base, compile_depth)
}

/// Profundidad sintactica maxima admitida por la pila del hilo auxiliar.
const MAX_PARSE_DEPTH: u32 = 4000;

/// Ejecuta `f(profundidad de analisis, profundidad de compilacion)`. Los fuentes
/// pequenos y poco anidados se procesan en el hilo actual; el resto, en un hilo
/// auxiliar con pila amplia (el resultado no depende del heap).
fn on_big_stack<T: Send>(inline: bool, parse_depth: u32, f: impl Fn(u32, u32) -> Result<T, SynErr> + Sync) -> Result<T, SynErr> {
    let parse_depth = parse_depth.min(MAX_PARSE_DEPTH);
    let small = || f(parse_depth.min(INLINE_PARSE_DEPTH), INLINE_COMPILE_DEPTH);
    if inline {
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

pub(crate) fn front_end(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, env: Option<Arc<EvalEnv>>, base: u32) -> Result<Unit, SynErr> {
    let inline = text.len() <= if matches!(goal, Goal::Lazy(_)) { INLINE_LAZY } else { INLINE_SOURCE };
    on_big_stack(inline, parse_depth, |p, c| parse_compile(text, goal, strict, p, c, env.clone(), base))
}
fn parse_only(text: &[u16], goal: &Goal, parse_depth: u32) -> Result<(), SynErr> {
    on_big_stack(text.len() <= INLINE_SOURCE, parse_depth, |p, _| crate::parser::parse(text, goal, false, p).map(|_| ()))
}

impl Runtime {
    pub(crate) fn syntax_err(&mut self, e: &SynErr, src: &Source) -> Value {
        let (l, c) = src.line_col(e.pos);
        let kind = if e.too_deep { ErrKind::Range } else { ErrKind::Syntax };
        let v = self.err(kind, &e.msg);
        if let Some(o) = v.as_obj() {
            let s = format!("{}    at {}:{l}:{c}", self.stack_header(o), src.name);
            let s = self.str(&s);
            self.def(o, atom::STACK, s, A_WC);
        }
        v
    }

    /// Carga una unidad compilada; devuelve el codigo raiz. Con `stub`, el codigo raiz
    /// ocupa el lugar de una funcion aplazada y conserva su identidad.
    pub(crate) fn load_unit(&mut self, unit: Unit, source: Rc<Source>, eval: bool, stub: Option<(CodeId, &Code)>) -> Res<(CodeId, Rc<Code>)> {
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
        let root = unit.funcs.len().wrapping_sub(1);
        for (i, f) in unit.funcs.into_iter().enumerate() {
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
            let rare = !f.handlers.is_empty() || !f.evals.is_empty() || !templates.is_empty() || f.lazy.is_some();
            let rare = rare.then(|| {
                let tpl_cache = RefCell::new(vec![Value::UNDEFINED; templates.len()]);
                Box::new(RareCode { handlers: f.handlers, evals: f.evals, templates, tpl_cache, lazy: f.lazy })
            });
            let mut code = Code {
                ops: f.ops.into(),
                keys: keys.into(),
                consts: data.clone(),
                pos: f.pos.into(),
                upvals: f.upvals.into(),
                children: f.children.iter().map(|&c| ids[c as usize]).collect(),
                rare,
                ics: Default::default(),
                heat: Default::default(),
                name: as_str(f.name),
                src: f.src,
                nparams: f.nparams,
                nregs: f.nregs.max(1),
                length: f.length,
                flags: f.flags,
                args_reg: f.args_reg,
                rest_reg: f.rest_reg,
            };
            let (id, code) = match stub {
                Some((id, old)) if i == root => {
                    (code.name, code.src, code.upvals) = (old.name, old.src, old.upvals.clone());
                    let code = Rc::new(code);
                    self.heap.replace_code(id, code.clone());
                    (id, code)
                }
                _ => {
                    let code = Rc::new(code);
                    (self.heap.alloc_code(code.clone()), code)
                }
            };
            ids.push(id);
            last = Some((id, code));
        }
        if self.heap.bytes > self.heap.limit {
            return Err(self.oom());
        }
        last.ok_or_else(|| self.type_err("empty unit"))
    }

    /// Compila una funcion aplazada la primera vez que se llama.
    #[cold]
    pub(crate) fn compile_lazy(&mut self, func: ObjId) -> Res<()> {
        let Some(d) = self.heap.func(func) else { return Err(self.type_err("not a function")) };
        let (id, stub) = (d.code_id, d.code.clone());
        // Otro closure de la misma funcion puede haberla compilado ya.
        let code = match self.code(id) {
            Some(c) if c.flags & flags::LAZY == 0 => c,
            _ => self.compile_stub(id, &stub)?,
        };
        let Kind::Func(d) = &mut self.heap.obj_mut(func).kind else { return Ok(()) };
        match Rc::get_mut(d) {
            Some(d) => d.code = code,
            None => {
                let new = FuncData { code, code_id: id, upvals: d.upvals.clone(), home: d.home.clone(), class: Default::default() };
                *d = Rc::new(new);
            }
        }
        Ok(())
    }
    fn compile_stub(&mut self, id: CodeId, stub: &Code) -> Res<Rc<Code>> {
        let Some(lazy) = stub.rare.as_ref().and_then(|r| r.lazy.as_ref()) else { return Err(self.type_err("bad bytecode")) };
        let source = stub.consts.source.clone();
        let mut vars = Vec::with_capacity(lazy.vars.len());
        for &(name, kind, chk) in &lazy.vars {
            let name = match stub.consts.consts[name as usize].as_str() {
                Some(s) => self.s(s).to_units().into(),
                None => Arc::from([]),
            };
            vars.push(EnvVar { name, kind: EnvKind::Var(kind), near: false, conflict: false, chk });
        }
        let strict = stub.flags & flags::STRICT != 0;
        let env = Arc::new(EvalEnv { vars, ctx: EvalCtx::default(), strict });
        let text = source.text.view().slice(lazy.pos as usize, stub.src.1 as usize).to_units();
        let unit = match front_end(&text, &Goal::Lazy(lazy.goal), strict, self.limits.parse_depth, Some(env), lazy.pos) {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        Ok(self.load_unit(unit, source, false, Some((id, stub)))?.1)
    }

    /// Analiza y compila; devuelve la funcion raiz lista para llamar.
    pub(crate) fn compile_source(&mut self, text: &[u16], name: &str, goal: Goal, strict: bool, env: Option<Arc<EvalEnv>>, ups: Box<[Value]>) -> Res<ObjId> {
        if text.len() > MAX_SOURCE {
            return Err(self.range_err("Source text is too large"));
        }
        self.charge(text.len())?;
        let mut source = Source::new(name, text);
        if !matches!(goal, Goal::Script) {
            // El codigo dinamico importa en nombre de quien lo ejecuta.
            let caller = self.frames.last().and_then(|f| self.heap.func(f.func)).map(|f| f.code.consts.source.clone());
            if let Some(c) = caller {
                source.referrer = Some(c.referrer.clone().unwrap_or_else(|| c.name.as_str().into()));
                source.module = c.module;
            }
        }
        let source = Rc::new(source);
        let is_eval = matches!(goal, Goal::Eval(_));
        let unit = match front_end(text, &goal, strict, self.limits.parse_depth, env, 0) {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        let (id, code) = self.load_unit(unit, source, is_eval, None)?;
        Ok(self.make_closure(id, code, ups))
    }

    /// Compila codigo de `eval`; con `env` es un eval directo.
    pub(crate) fn compile_eval(&mut self, src: StrId, env: Option<Arc<EvalEnv>>, ups: Box<[Value]>) -> Res<ObjId> {
        let text = self.s(src).to_units();
        let (ctx, strict) = match &env {
            Some(e) => (e.ctx.clone(), e.strict),
            None => (EvalCtx::default(), false),
        };
        self.compile_source(&text, "<eval>", Goal::Eval(ctx), strict, env, ups)
    }

    /// Evalua un script global.
    pub(crate) fn eval_script(&mut self, text: &[u16], name: &str) -> Res<Value> {
        let f = self.compile_source(text, name, Goal::Script, false, None, Box::default())?;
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
        let f = self.compile_source(inner, "<function>", Goal::Function(brace - 1), false, None, Box::default())?;
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }
}
