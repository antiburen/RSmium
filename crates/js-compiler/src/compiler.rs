//! Compilador del arbol sintactico a bytecode de registros. Las variables se
//! resuelven aqui: registro local, celda capturada, captura externa o global.

use crate::ast::*;
use crate::bytecode::*;
use crate::lexer::*;
use crate::parser::{EvalCtx, Goal, LazyGoal, Parsed};
use crate::value::{IdMap, IdSet};
use std::sync::Arc;

#[doc(hidden)] // interno de rsm-js
pub type CResult<T> = PResult<T>;

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Loc {
    Reg(R),
    Cell(R),
    /// Celda recibida como captura de la funcion raiz (modulos).
    Up(u16),
    Global,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Var {
    pub loc: Loc,
    pub kind: DeclKind,
    /// La inicializacion ya se emitio en linea recta.
    pub init: bool,
}

#[doc(hidden)] // interno de rsm-js
pub struct CScope {
    pub id: ScopeId,
    pub f: usize,
    pub kind: ScopeKind,
    pub vars: IdMap<Name, Var>,
    pub sloppy_eval: bool,
    top: R,
    /// Instrucciones `LoadEmpty` de variables en registro: sobran si nadie comprueba la variable.
    empties: Vec<(R, usize)>,
}

#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Ref {
    Reg(R),
    Cell(R),
    Up(u16),
    Global,
    /// Busqueda dinamica en un objeto (`with` o variables de `eval`) antes de seguir.
    With(Box<Ref>, Box<Res>),
    /// Busqueda dinamica ya hecha: (objeto, hallado, alternativa).
    Found(R, R, Box<Res>),
}
#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Res {
    pub r: Ref,
    pub kind: DeclKind,
    pub chk: bool,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Exit {
    Break(usize),
    Continue(usize),
    Return(R),
}

#[doc(hidden)] // interno de rsm-js
pub enum Ctx {
    /// `kind`: 0 bloque etiquetado, 1 bucle, 2 switch.
    Loop {
        labels: Vec<Name>,
        breaks: Vec<usize>,
        conts: Vec<usize>,
        kind: u8,
        iter: Option<(R, bool)>,
    },
    Finally {
        kind: R,
        val: R,
        entries: Vec<usize>,
        exits: Vec<Exit>,
    },
}

/// Ambito con `using` a medio compilar.
#[doc(hidden)] // interno de rsm-js
pub struct Disposal {
    cap: R,
    /// Tipo de salida y, en el siguiente, su valor.
    kv: R,
    start: u32,
    is_async: bool,
}

#[doc(hidden)] // interno de rsm-js
pub struct FnState {
    pub out: FnOut,
    pub top: R,
    pub ctxs: Vec<Ctx>,
    /// Pilas de recursos de los ambitos con `using` abiertos.
    disposers: Vec<R>,
    pub func: FuncId,
    keys: IdMap<u32, R>,
    last_pos: (u32, i64),
    pub cur_pos: u32,
    pub kind: FuncKind,
    pub strict: bool,
    pub is_async: bool,
    pub is_gen: bool,
    /// Constructores derivados: registro del valor devuelto y saltos al epilogo, que
    /// queda fuera de todo manejador de excepciones.
    pub ctor_ret: Option<(R, Vec<usize>)>,
    /// Se estan evaluando valores por defecto de parametros.
    pub in_params: bool,
    /// Registro del valor de terminacion (scripts y eval).
    pub completion: Option<R>,
    pub labels: Vec<Name>,
    /// Etiquetas que adoptara el siguiente contexto de salto.
    pub loop_labels: Vec<Name>,
    pub opt_exits: Vec<Vec<usize>>,
    /// Registros con comprobacion de zona muerta: (registro, instruccion).
    checked: Vec<(R, usize)>,
    nops: bool,
}

#[doc(hidden)] // interno de rsm-js
pub struct Compiler<'a> {
    pub ast: &'a Ast,
    pub names: &'a Names,
    #[doc(hidden)] // interno de rsm-js
    pub annexb: &'a IdSet<N>,
    pub unit: Unit,
    pub fns: Vec<FnState>,
    pub scopes: Vec<CScope>,
    strs: IdMap<Name, u32>,
    eval_env: Option<Arc<EvalEnv>>,
    goal_eval: bool,
    /// El codigo pertenece a un modulo.
    module: bool,
    /// Posicion del texto analizado dentro del fuente.
    pub base: u32,
    /// Nivel de las funciones aplazadas que se encuentren.
    level: u8,
    depth: u32,
    max_depth: u32,
}

const TOO_BIG: &str = "Function is too large to compile";

/// Mensaje del error de profundidad del compilador (distinto del de anidamiento sintactico).
#[doc(hidden)] // interno de rsm-js
pub const TOO_DEEP: &str = "Expression is too deeply nested to compile";

#[doc(hidden)] // interno de rsm-js
pub fn compile(p: &Parsed, goal: &Goal, env: Option<Arc<EvalEnv>>, base: u32, max_depth: u32) -> CResult<Unit> {
    let mut c = Compiler {
        ast: &p.ast,
        names: &p.names,
        annexb: &p.annexb,
        unit: Unit::default(),
        fns: Vec::new(),
        scopes: Vec::new(),
        strs: IdMap::default(),
        eval_env: env,
        goal_eval: matches!(goal, Goal::Eval(_)),
        module: matches!(goal, Goal::Module) || matches!(goal, Goal::Lazy(g) if g.module),
        base,
        level: if let Goal::Lazy(g) = goal { g.level + 1 } else { 1 },
        depth: 0,
        max_depth,
    };
    if matches!(goal, Goal::Lazy(_)) {
        c.function(p.root, None)?;
        return Ok(c.unit);
    }
    if matches!(goal, Goal::Module) {
        c.module_root(p.root)?;
        return Ok(c.unit);
    }
    c.root(p.root, matches!(goal, Goal::Function(_)))?;
    Ok(c.unit)
}

impl<'a> Compiler<'a> {
    // ---- infraestructura ----
    /// Cuenta un nivel de recursion del compilador.
    #[doc(hidden)] // interno de rsm-js
    pub fn enter(&mut self) -> CResult<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(SynErr { msg: TOO_DEEP.into(), pos: self.f().cur_pos, too_deep: true });
        }
        Ok(())
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn leave(&mut self) {
        self.depth -= 1;
    }
    #[inline]
    #[doc(hidden)] // interno de rsm-js
    pub fn f(&mut self) -> &mut FnState {
        let i = self.fns.len() - 1;
        &mut self.fns[i]
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn emit(&mut self, op: Op) -> usize {
        let f = self.f();
        if f.cur_pos as i64 != f.last_pos.1 {
            let at = f.out.ops.len() as u32;
            push_varint(&mut f.out.pos, at - f.last_pos.0);
            let d = f.cur_pos as i64 - f.last_pos.1;
            push_varint(&mut f.out.pos, ((d << 1) ^ (d >> 63)) as u32);
            f.last_pos = (at, f.cur_pos as i64);
        }
        f.out.ops.push(op);
        f.out.ops.len() - 1
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn at(&mut self, n: N) {
        let p = self.ast.pos(n);
        self.f().cur_pos = p;
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn here(&mut self) -> u32 {
        self.f().out.ops.len() as u32
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn tmp(&mut self) -> CResult<R> {
        self.tmps(1)
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn tmps(&mut self, n: usize) -> CResult<R> {
        let f = self.f();
        let base = f.top;
        if base as usize + n >= 0xFFF0 {
            return err(f.cur_pos, TOO_BIG);
        }
        f.top += n as R;
        f.out.nregs = f.out.nregs.max(f.top);
        Ok(base)
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn mark(&mut self) -> R {
        self.f().top
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn release(&mut self, m: R) {
        self.f().top = m;
    }
    /// Emite un salto pendiente de destino.
    #[doc(hidden)] // interno de rsm-js
    pub fn jump(&mut self) -> usize {
        self.emit(Op::Jump(0))
    }
    /// Operacion seguida de `Target` pendiente.
    #[doc(hidden)] // interno de rsm-js
    pub fn emit_t(&mut self, op: Op) -> usize {
        self.emit(op);
        self.emit(Op::Target(0))
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn patch_to(&mut self, at: usize, target: u32) {
        let op = &mut self.f().out.ops[at];
        match op {
            Op::Jump(t) | Op::Loop(t) | Op::Target(t) => *t = target,
            Op::JTrue(_, t) | Op::JFalse(_, t) | Op::JNullish(_, t) | Op::JNotNullish(_, t) | Op::JNotUndef(_, t) | Op::JEmpty(_, t) => *t = target,
            _ => {}
        }
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn patch(&mut self, at: usize) {
        let h = self.here();
        self.patch_to(at, h);
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn patch_all(&mut self, v: Vec<usize>) {
        for j in v {
            self.patch(j);
        }
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn cstr(&mut self, name: Name) -> u32 {
        if let Some(&i) = self.strs.get(&name) {
            return i;
        }
        self.unit.consts.push(Const::Str(self.names.list[name as usize].clone()));
        let i = self.unit.consts.len() as u32 - 1;
        self.strs.insert(name, i);
        i
    }
    fn cnum(&mut self, v: f64) -> u32 {
        self.unit.consts.push(Const::Num(v));
        self.unit.consts.len() as u32 - 1
    }
    /// Indice de clave de propiedad dentro de la funcion actual.
    #[doc(hidden)] // interno de rsm-js
    pub fn key(&mut self, name: Name) -> CResult<R> {
        let c = self.cstr(name);
        self.key_const(c)
    }
    fn key_const(&mut self, c: u32) -> CResult<R> {
        let f = self.f();
        if let Some(&k) = f.keys.get(&c) {
            return Ok(k);
        }
        if f.out.keys.len() >= 0xFFFF {
            return err(f.cur_pos, TOO_BIG);
        }
        f.out.keys.push(c);
        let k = f.out.keys.len() as R - 1;
        f.keys.insert(c, k);
        Ok(k)
    }
    /// Lectura de la propiedad `name`.
    #[doc(hidden)] // interno de rsm-js
    pub fn get_field(&mut self, dst: R, o: R, name: Name) -> CResult<()> {
        let k = self.key(name)?;
        let length = self.names.list[name as usize].iter().copied().eq("length".encode_utf16());
        self.emit(if length { Op::GetLength(dst, o, k) } else { Op::GetField(dst, o, k) });
        Ok(())
    }
    /// Clave para un numero literal usado como nombre de propiedad.
    #[doc(hidden)] // interno de rsm-js
    pub fn key_num(&mut self, v: f64) -> CResult<R> {
        let s: Arc<[u16]> = crate::numconv::num_to_string(v).encode_utf16().collect::<Vec<u16>>().into();
        self.unit.consts.push(Const::Str(s));
        let c = self.unit.consts.len() as u32 - 1;
        self.key_const(c)
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn load_str(&mut self, dst: R, name: Name) {
        let c = self.cstr(name);
        self.emit(Op::LoadConst(dst, c));
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn load_num(&mut self, dst: R, v: f64) {
        if v.trunc() == v && v.abs() < 1e9 && !(v == 0.0 && v.is_sign_negative()) {
            self.emit(Op::LoadInt(dst, v as i32));
        } else {
            let c = self.cnum(v);
            self.emit(Op::LoadConst(dst, c));
        }
    }

    // ---- ambitos y variables ----
    /// Nombres internos (this, new.target, claves calculadas...) que no pasan por `with`.
    fn is_pseudo(&self, name: Name) -> bool {
        name == K_THIS || (K_NEWTARGET..=K_IMPORTMETA).contains(&name) || matches!(self.names.list[name as usize].first(), Some(35 | 37))
    }
    fn cur_fn(&self) -> usize {
        self.fns.len() - 1
    }
    /// Abre un ambito: asigna registros a sus declaraciones y emite su inicializacion.
    #[doc(hidden)] // interno de rsm-js
    pub fn enter_scope(&mut self, id: ScopeId) -> CResult<()> {
        let sc = &self.ast.scopes[id as usize];
        let top = self.mark();
        let f = self.cur_fn();
        let mut vars: IdMap<Name, Var> = IdMap::default();
        let global = matches!(sc.kind, ScopeKind::Script);
        for d in &sc.decls {
            if global && d.kind == DeclKind::Implicit {
                // `this` global se resuelve en ejecucion.
                continue;
            }
            let loc = if global && d.kind != DeclKind::Implicit {
                Loc::Global
            } else {
                let r = self.tmp()?;
                if d.captured { Loc::Cell(r) } else { Loc::Reg(r) }
            };
            vars.insert(d.name, Var { loc, kind: d.kind, init: !d.kind.tdz() && sc.kind != ScopeKind::Switch });
        }
        self.scopes.push(CScope { id, f, kind: sc.kind, vars, sloppy_eval: sc.sloppy_eval, top, empties: Vec::new() });
        self.init_scope_vars()?;
        Ok(())
    }
    /// Emite la inicializacion de las variables del ambito actual (se repite en cada iteracion).
    #[doc(hidden)] // interno de rsm-js
    pub fn init_scope_vars(&mut self) -> CResult<()> {
        let si = self.scopes.len() - 1;
        let id = self.scopes[si].id;
        let sc = &self.ast.scopes[id as usize];
        for d in &sc.decls {
            let Some(v) = self.scopes[si].vars.get(&d.name).copied() else { continue };
            let (Loc::Reg(r) | Loc::Cell(r)) = v.loc else { continue };
            match d.kind {
                k if k.tdz() => {
                    let at = self.emit(Op::LoadEmpty(r));
                    if matches!(v.loc, Loc::Reg(_)) {
                        self.scopes[si].empties.push((r, at));
                    }
                }
                DeclKind::PrivField | DeclKind::PrivMethod | DeclKind::PrivGet | DeclKind::PrivSet | DeclKind::PrivAccessor => {
                    let c = self.cstr(d.name);
                    self.emit(Op::NewPrivName(r, c));
                }
                DeclKind::Implicit if d.name == K_EVALVARS => {
                    self.emit(Op::NewObj(r, 0));
                    let t = self.tmp()?;
                    self.emit(Op::LoadNull(t));
                    self.emit(Op::SetProto(r, t));
                    self.release(t);
                }
                DeclKind::Catch | DeclKind::Param | DeclKind::Implicit if sc.kind != ScopeKind::Body => {
                    self.emit(Op::LoadUndef(r));
                }
                DeclKind::Var | DeclKind::Param | DeclKind::Implicit if sc.kind == ScopeKind::Body => {
                    // Cuerpo con ambito propio: parte del valor del parametro homonimo.
                    let outer = self.scopes[si - 1].vars.get(&d.name).copied();
                    match outer.map(|o| o.loc) {
                        Some(Loc::Reg(p)) => {
                            self.emit(Op::Move(r, p));
                        }
                        Some(Loc::Cell(p)) => {
                            self.emit(Op::GetCell(r, p));
                        }
                        _ => {
                            self.emit(Op::LoadUndef(r));
                        }
                    }
                }
                _ => {
                    self.emit(Op::LoadUndef(r));
                }
            }
            if matches!(v.loc, Loc::Cell(_)) {
                self.emit(Op::NewCell(r));
            }
        }
        // Las funciones declaradas se instancian al entrar.
        for &n in &sc.funcs {
            let &Node::FuncDecl(fid) = self.ast.get(n) else { continue };
            let Some(name) = self.ast.funcs[fid as usize].name else { continue };
            let name = if name == K_DEFAULT { K_STARDEFAULT } else { name };
            if matches!(self.scopes[si].vars.get(&name), Some(Var { loc: Loc::Up(_), .. })) {
                // Ya se creo al enlazar el modulo.
                continue;
            }
            let t = self.tmp()?;
            self.closure(fid, t, None)?;
            match self.scopes[si].vars.get(&name).map(|v| v.loc) {
                Some(Loc::Reg(r)) => {
                    self.emit(Op::Move(r, t));
                }
                Some(Loc::Cell(r)) => {
                    self.emit(Op::SetCell(r, t));
                }
                Some(Loc::Global) => {
                    let c = self.cstr(name);
                    self.emit(Op::DefGlobalFunc(t, c));
                }
                Some(Loc::Up(_)) => {}
                None => {
                    // Variable de `eval` que vive fuera: se resuelve como cualquier otra.
                    let res = self.resolve(name)?;
                    self.set_ref(&res, name, t)?;
                }
            }
            self.release(t);
        }
        Ok(())
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn exit_scope(&mut self) {
        if let Some(s) = self.scopes.pop() {
            self.drop_empties(&s);
            self.release(s.top);
        }
    }
    /// Anula las marcas de zona muerta que ninguna instruccion llega a comprobar.
    fn drop_empties(&mut self, s: &CScope) {
        let f = self.f();
        for &(r, at) in &s.empties {
            if !f.checked.iter().any(|&(c, i)| c == r && i > at) {
                f.out.ops[at] = Op::Nop;
                f.nops = true;
            }
        }
        // Las comprobaciones de este ambito ya no interesan a los exteriores.
        if let Some(&(_, first)) = s.empties.first() {
            f.checked.retain(|&(c, i)| i < first || s.empties.iter().all(|e| e.0 != c));
        }
    }
    fn check_init(&mut self, r: R, k: R) {
        let at = self.emit(Op::CheckInit(r, k));
        self.f().checked.push((r, at));
    }
    fn mark_init(&mut self, name: Name) {
        for s in self.scopes.iter_mut().rev() {
            if let Some(v) = s.vars.get_mut(&name) {
                if s.kind != ScopeKind::Switch {
                    v.init = true;
                }
                return;
            }
        }
    }

    /// Captura en la funcion `fi` la celda del registro `reg` de la funcion `owner`.
    fn upval(&mut self, fi: usize, owner: usize, reg: R) -> CResult<u16> {
        let desc = if owner + 1 == fi { UpDesc { from_reg: true, idx: reg } } else { UpDesc { from_reg: false, idx: self.upval(fi - 1, owner, reg)? } };
        self.add_upval(fi, desc)
    }
    /// Captura en `fi` la captura `i` de la funcion raiz (variables heredadas por `eval`).
    fn upval_root(&mut self, fi: usize, i: u16) -> CResult<u16> {
        if fi == 0 {
            return Ok(i);
        }
        let idx = self.upval_root(fi - 1, i)?;
        self.add_upval(fi, UpDesc { from_reg: false, idx })
    }
    fn add_upval(&mut self, fi: usize, desc: UpDesc) -> CResult<u16> {
        let ups = &mut self.fns[fi].out.upvals;
        if let Some(i) = ups.iter().position(|&u| u == desc) {
            return Ok(i as u16);
        }
        if ups.len() >= 0xFFF0 {
            return err(0, TOO_BIG);
        }
        ups.push(desc);
        Ok(ups.len() as u16 - 1)
    }
    fn loc_ref(&mut self, loc: Loc, owner: usize) -> CResult<Ref> {
        let cur = self.cur_fn();
        Ok(match loc {
            Loc::Global => Ref::Global,
            Loc::Reg(r) if owner == cur => Ref::Reg(r),
            Loc::Cell(r) if owner == cur => Ref::Cell(r),
            Loc::Up(i) => Ref::Up(self.upval_root(cur, i)?),
            // Una variable de otra funcion siempre esta en una celda.
            Loc::Reg(r) | Loc::Cell(r) => Ref::Up(self.upval(cur, owner, r)?),
        })
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn resolve(&mut self, name: Name) -> CResult<Res> {
        self.resolve_from(name, self.scopes.len())
    }
    /// Resuelve `name` a partir de los `upto` ambitos mas externos.
    #[doc(hidden)] // interno de rsm-js
    pub fn resolve_from(&mut self, name: Name, upto: usize) -> CResult<Res> {
        let cur = self.cur_fn();
        let mut withs: Vec<Ref> = Vec::new();
        let mut found: Option<Res> = None;
        for i in (0..upto).rev() {
            let s = &self.scopes[i];
            let owner = s.f;
            if let Some(v) = s.vars.get(&name).copied() {
                let chk = v.kind.tdz() && !(v.init && owner == cur)
                    || v.kind == DeclKind::Param && !v.init
                    || v.kind == DeclKind::Implicit && name == K_THIS && self.fns[owner].kind == FuncKind::DerivedCtor;
                let r = self.loc_ref(v.loc, owner)?;
                found = Some(Res { r, kind: v.kind, chk });
                break;
            }
            let dynamic = if s.kind == ScopeKind::With {
                Some(K_WITHOBJ)
            } else if s.sloppy_eval {
                Some(K_EVALVARS)
            } else {
                None
            };
            if let Some(d) = dynamic
                && !self.is_pseudo(name)
            {
                // El objeto dinamico esta declarado en este mismo ambito o, para eval, en el de la funcion.
                let mut j = i;
                let loc = loop {
                    if let Some(v) = self.scopes[j].vars.get(&d) {
                        break Some((v.loc, self.scopes[j].f));
                    }
                    if j == 0 {
                        break None;
                    }
                    j -= 1;
                };
                if let Some((loc, owner)) = loc {
                    withs.push(self.loc_ref(loc, owner)?);
                }
            }
        }
        let mut res = match found {
            Some(r) => r,
            None => self.resolve_env(name, &mut withs)?,
        };
        for w in withs.into_iter().rev() {
            res = Res { r: Ref::With(Box::new(w), Box::new(res)), kind: DeclKind::Var, chk: false };
        }
        Ok(res)
    }
    /// Busca en el entorno heredado por un `eval` directo; si no, es global.
    fn resolve_env(&mut self, name: Name, withs: &mut Vec<Ref>) -> CResult<Res> {
        let cur = self.cur_fn();
        if let Some(env) = self.eval_env.clone() {
            let text = &self.names.list[name as usize];
            for (i, v) in env.vars.iter().enumerate() {
                match v.kind {
                    EnvKind::Var(kind) if v.name[..] == text[..] => {
                        let up = self.upval_root(cur, i as u16)?;
                        let chk = v.chk;
                        return Ok(Res { r: Ref::Up(up), kind, chk });
                    }
                    EnvKind::With | EnvKind::EvalVars if !self.is_pseudo(name) => {
                        let up = self.upval_root(cur, i as u16)?;
                        withs.push(Ref::Up(up));
                    }
                    _ => {}
                }
            }
        }
        Ok(Res { r: Ref::Global, kind: DeclKind::Var, chk: false })
    }

    fn load_ref_obj(&mut self, r: &Ref, dst: R) {
        match *r {
            Ref::Reg(x) => self.emit(Op::Move(dst, x)),
            Ref::Cell(x) => self.emit(Op::GetCell(dst, x)),
            Ref::Up(i) => self.emit(Op::GetUp(dst, i)),
            _ => self.emit(Op::LoadUndef(dst)),
        };
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn get_ref(&mut self, res: &Res, name: Name, dst: R, type_of: bool) -> CResult<()> {
        match &res.r {
            &Ref::Reg(r) => {
                if res.chk {
                    let k = self.key(name)?;
                    // Un parametro posicional aun no ligado ya tiene su argumento en el registro.
                    let positional = res.kind == DeclKind::Param && r < self.f().out.nparams;
                    if positional {
                        self.emit(Op::ThrowUninit(k));
                    } else {
                        self.check_init(r, k);
                    }
                }
                if r != dst {
                    self.emit(Op::Move(dst, r));
                }
            }
            &Ref::Cell(r) => {
                if res.chk {
                    let k = self.key(name)?;
                    self.emit(Op::GetCellChk(dst, r, k));
                } else {
                    self.emit(Op::GetCell(dst, r));
                }
            }
            &Ref::Up(i) => {
                if res.chk {
                    let k = self.key(name)?;
                    self.emit(Op::GetUpChk(dst, i, k));
                } else {
                    self.emit(Op::GetUp(dst, i));
                }
            }
            Ref::Global => {
                if name == K_THIS {
                    self.emit(Op::GlobalThis(dst));
                } else if self.is_pseudo(name) {
                    self.emit(Op::LoadUndef(dst));
                } else {
                    let k = self.key(name)?;
                    self.emit(if type_of { Op::TypeofGlobal(dst, k) } else { Op::GetGlobal(dst, k) });
                }
            }
            Ref::With(o, inner) => {
                let t = self.tmps(2)?;
                self.load_ref_obj(o, t);
                let k = self.key(name)?;
                self.emit(Op::WithHas(t + 1, t, k));
                let j = self.emit(Op::JFalse(t + 1, 0));
                self.emit(Op::WithGet(dst, t, k));
                let end = self.jump();
                self.patch(j);
                self.get_ref(inner, name, dst, type_of)?;
                self.patch(end);
                self.release(t);
            }
            Ref::Found(o, f, inner) => {
                let k = self.key(name)?;
                let j = self.emit(Op::JFalse(*f, 0));
                self.emit(Op::WithGet(dst, *o, k));
                let end = self.jump();
                self.patch(j);
                self.get_ref(inner, name, dst, type_of)?;
                self.patch(end);
            }
        }
        Ok(())
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn set_ref(&mut self, res: &Res, name: Name, src: R) -> CResult<()> {
        let strict = self.f().strict;
        if matches!(res.kind, DeclKind::Const | DeclKind::Import | DeclKind::FuncName) && !matches!(res.r, Ref::Global | Ref::With(..) | Ref::Found(..)) {
            if res.chk {
                let t = self.tmp()?;
                self.get_ref(res, name, t, false)?;
                self.release(t);
            }
            if res.kind != DeclKind::FuncName || strict {
                self.emit(Op::ThrowConst);
            }
            return Ok(());
        }
        match &res.r {
            &Ref::Reg(r) => {
                if res.chk {
                    let k = self.key(name)?;
                    self.check_init(r, k);
                }
                if r != src {
                    self.emit(Op::Move(r, src));
                }
            }
            &Ref::Cell(r) => {
                if res.chk {
                    let (t, k) = (self.tmp()?, self.key(name)?);
                    self.emit(Op::GetCellChk(t, r, k));
                    self.release(t);
                }
                self.emit(Op::SetCell(r, src));
            }
            &Ref::Up(i) => {
                if res.chk {
                    let (t, k) = (self.tmp()?, self.key(name)?);
                    self.emit(Op::GetUpChk(t, i, k));
                    self.release(t);
                }
                self.emit(Op::SetUp(i, src));
            }
            Ref::Global => {
                if !self.is_pseudo(name) {
                    let k = self.key(name)?;
                    self.emit(Op::SetGlobal(src, k));
                }
            }
            Ref::With(o, inner) => {
                let t = self.tmps(2)?;
                self.load_ref_obj(o, t);
                let k = self.key(name)?;
                self.emit(Op::WithHas(t + 1, t, k));
                let j = self.emit(Op::JFalse(t + 1, 0));
                self.emit(Op::WithSet(t, k, src));
                let end = self.jump();
                self.patch(j);
                self.set_ref(inner, name, src)?;
                self.patch(end);
                self.release(t);
            }
            Ref::Found(o, f, inner) => {
                let k = self.key(name)?;
                let j = self.emit(Op::JFalse(*f, 0));
                self.emit(Op::WithSet(*o, k, src));
                let end = self.jump();
                self.patch(j);
                self.set_ref(inner, name, src)?;
                self.patch(end);
            }
        }
        Ok(())
    }

    /// Fija ahora en que objeto dinamico esta la variable: una asignacion resuelve
    /// su referencia antes de evaluar el valor. Los registros usados quedan reservados.
    #[doc(hidden)] // interno de rsm-js
    pub fn pin(&mut self, res: Res, name: Name) -> CResult<Res> {
        let Ref::With(o, inner) = res.r else { return Ok(res) };
        let t = self.tmps(2)?;
        self.load_ref_obj(&o, t);
        let k = self.key(name)?;
        self.emit(Op::WithHas(t + 1, t, k));
        let j = self.emit(Op::JTrue(t + 1, 0));
        let inner = self.pin(*inner, name)?;
        self.patch(j);
        Ok(Res { r: Ref::Found(t, t + 1, Box::new(inner)), kind: res.kind, chk: res.chk })
    }

    /// Inicializa una declaracion lexica (sin comprobaciones).
    #[doc(hidden)] // interno de rsm-js
    pub fn init_var(&mut self, name: Name, src: R) -> CResult<()> {
        let res = self.resolve(name)?;
        match res.r {
            Ref::Reg(r) => {
                if r != src {
                    self.emit(Op::Move(r, src));
                }
            }
            Ref::Cell(r) => {
                self.emit(Op::SetCell(r, src));
            }
            Ref::Up(i) => {
                self.emit(Op::SetUp(i, src));
            }
            Ref::Global => {
                let c = self.cstr(name);
                self.emit(Op::InitGlobal(src, c));
            }
            Ref::With(..) | Ref::Found(..) => {
                let res = Res { kind: DeclKind::Var, ..res };
                self.set_ref(&res, name, src)?;
            }
        }
        self.mark_init(name);
        Ok(())
    }

    // ---- funciones ----
    fn new_fn(&mut self, id: FuncId) -> FnState {
        let f = &self.ast.funcs[id as usize];
        FnState {
            out: FnOut { src: (f.start + self.base, f.end + self.base), ..FnOut::default() },
            top: 0,
            ctxs: Vec::new(),
            func: id,
            keys: IdMap::default(),
            last_pos: (0, -(self.base as i64)),
            cur_pos: f.start,
            kind: f.kind,
            strict: f.strict,
            is_async: f.is_async,
            is_gen: f.is_gen,
            ctor_ret: None,
            in_params: false,
            completion: None,
            disposers: Vec::new(),
            labels: Vec::new(),
            loop_labels: Vec::new(),
            opt_exits: Vec::new(),
            checked: Vec::new(),
            nops: false,
        }
    }
    fn finish_fn(&mut self) -> u32 {
        let mut f = self.fns.pop().map_or_else(FnOut::default, |mut f| {
            if f.nops {
                f.out.compact();
            }
            f.out
        });
        f.ops.shrink_to_fit();
        f.pos.shrink_to_fit();
        self.unit.funcs.push(f);
        self.unit.funcs.len() as u32 - 1
    }

    fn root(&mut self, id: FuncId, wrapper: bool) -> CResult<()> {
        let f = &self.ast.funcs[id as usize];
        let mut st = self.new_fn(id);
        st.out.flags = flags::NO_CTOR | if f.strict { flags::STRICT } else { 0 };
        st.out.name = self.cstr(K_EMPTY);
        self.fns.push(st);
        let c = self.tmp()?;
        self.emit(Op::LoadUndef(c));
        let sc = &self.ast.scopes[f.scope as usize];
        if wrapper {
            // `new Function`: el cuerpo es una unica expresion de funcion.
            self.enter_scope(f.scope)?;
            if let Some(&Node::Expr(e)) = f.body.first().map(|&s| self.ast.get(s)) {
                self.expr(e, c)?;
            }
            self.emit(Op::Ret(c));
            self.exit_scope();
            self.finish_fn();
            return Ok(());
        }
        self.f().completion = Some(c);
        if sc.kind == ScopeKind::Script {
            for d in &sc.decls {
                let is_fn = sc.funcs.iter().any(|&n| matches!(self.ast.get(n), &Node::FuncDecl(x) if self.ast.funcs[x as usize].name == Some(d.name)));
                let kind = match d.kind {
                    DeclKind::Var if is_fn => GlobalKind::Func,
                    DeclKind::Var => GlobalKind::Var,
                    DeclKind::Const => GlobalKind::Const,
                    DeclKind::Let | DeclKind::Class => GlobalKind::Let,
                    _ => continue,
                };
                let c = self.cstr(d.name);
                self.unit.globals.push((c, kind));
            }
            self.emit(Op::DeclareGlobals);
            self.enter_scope(f.scope)?;
        } else {
            self.enter_eval_scope(f.scope, f.strict)?;
        }
        self.stmt_list(&f.body)?;
        self.emit(Op::Ret(c));
        self.exit_scope();
        self.finish_fn();
        Ok(())
    }

    /// Codigo de un modulo: las importaciones y las variables que usan otras funciones (o se
    /// exportan) viven en celdas que crea el enlazado; el resto, en registros.
    fn module_root(&mut self, id: FuncId) -> CResult<()> {
        let ast = self.ast;
        let f = &ast.funcs[id as usize];
        let sc = &ast.scopes[f.scope as usize];
        let mut out = ModuleOut { has_tla: f.is_async, ..ModuleOut::default() };
        let mut vars: IdMap<Name, Var> = IdMap::default();
        for d in &sc.decls {
            if d.captured || d.kind == DeclKind::Import {
                if out.cells.len() >= 0xFFF0 {
                    return err(0, TOO_BIG);
                }
                vars.insert(d.name, Var { loc: Loc::Up(out.cells.len() as u16), kind: d.kind, init: !d.kind.tdz() });
                out.cells.push(d.kind.tdz());
            }
        }
        for &(spec, kind, pos) in &ast.module.requests {
            out.requests.push((self.cstr(spec), kind.map(|k| self.cstr(k)), pos));
        }
        let cell = |vars: &IdMap<Name, Var>, n: Name| match vars.get(&n) {
            Some(Var { loc: Loc::Up(i), .. }) => Ok(*i as u32),
            _ => err(0, TOO_BIG),
        };
        for e in &ast.module.imports {
            out.imports.push(EntryOut { request: e.request, name: e.name.map(|n| self.cstr(n)), target: cell(&vars, e.local)?, pos: e.pos });
        }
        for e in &ast.module.indirect {
            out.indirect.push(EntryOut { request: e.request, name: e.name.map(|n| self.cstr(n)), target: self.cstr(e.local), pos: e.pos });
        }
        for &(export, local) in &ast.exports {
            if let Some(l) = local {
                out.locals.push((self.cstr(export), cell(&vars, l)?));
            }
        }
        out.stars = ast.module.stars.clone();

        // Las funciones declaradas existen desde el enlazado, antes de evaluar nada.
        let mut st = self.new_fn(id);
        st.out.flags = flags::NO_CTOR | flags::STRICT;
        st.out.name = self.cstr(K_EMPTY);
        st.is_async = false;
        self.fns.push(st);
        self.scopes.push(CScope { id: f.scope, f: 0, kind: ScopeKind::Module, vars: vars.clone(), sloppy_eval: false, top: 0, empties: Vec::new() });
        for &n in &sc.funcs {
            let &Node::FuncDecl(fid) = ast.get(n) else { continue };
            let Some(name) = ast.funcs[fid as usize].name else { continue };
            let name = if name == K_DEFAULT { K_STARDEFAULT } else { name };
            if let Some(Var { loc: Loc::Up(i), .. }) = self.scopes[0].vars.get(&name).copied() {
                let t = self.tmp()?;
                self.closure(fid, t, None)?;
                self.emit(Op::SetUp(i, t));
                self.release(t);
                out.has_init = true;
            }
        }
        self.emit(Op::RetUndef);
        self.scopes.pop();
        let init = self.finish_fn();

        let mut st = self.new_fn(id);
        st.out.flags = flags::NO_CTOR | flags::STRICT | if f.is_async { flags::ASYNC } else { 0 };
        st.out.name = self.cstr(K_EMPTY);
        self.fns.push(st);
        if f.is_async {
            self.emit(Op::GenStart);
        }
        for d in &sc.decls {
            if let std::collections::hash_map::Entry::Vacant(e) = vars.entry(d.name) {
                e.insert(Var { loc: Loc::Reg(self.tmp()?), kind: d.kind, init: !d.kind.tdz() });
            }
        }
        self.scopes.push(CScope { id: f.scope, f: 0, kind: ScopeKind::Module, vars, sloppy_eval: false, top: 0, empties: Vec::new() });
        self.init_scope_vars()?;
        self.stmt_list(&f.body)?;
        self.emit(Op::RetUndef);
        self.exit_scope();
        self.f().out.children.push(init);
        self.finish_fn();
        self.unit.module = Some(Box::new(out));
        Ok(())
    }

    /// Ambito raiz de un `eval`: en modo laxo las `var` y funciones salen al exterior.
    fn enter_eval_scope(&mut self, id: ScopeId, strict: bool) -> CResult<()> {
        let sc = &self.ast.scopes[id as usize];
        let top = self.mark();
        let mut vars: IdMap<Name, Var> = IdMap::default();
        let env = self.eval_env.clone();
        let mut props: Vec<(Name, u16)> = Vec::new();
        let evalvars = env.as_ref().and_then(|e| e.vars.iter().position(|v| v.kind == EnvKind::EvalVars));
        let mut globals = Vec::new();
        for d in &sc.decls {
            let outer = d.kind == DeclKind::Var && !strict;
            let text = &self.names.list[d.name as usize];
            if outer && env.as_ref().is_some_and(|e| e.vars.iter().any(|v| v.conflict && v.name[..] == text[..])) {
                return err(0, format!("Identifier '{}' has already been declared", self.names.text(d.name)));
            }
            let loc = if !outer {
                let r = self.tmp()?;
                if d.captured { Loc::Cell(r) } else { Loc::Reg(r) }
            } else if let Some(e) = &env
                && let Some(ev) = evalvars
            {
                // Si la funcion contenedora ya tiene esa variable, se usa; si no, se crea en su objeto de variables.
                let text = &self.names.list[d.name as usize];
                let existing = e.vars[..ev].iter().position(|v| v.near && matches!(v.kind, EnvKind::Var(k) if !k.lexical()) && v.name[..] == text[..]);
                if existing.is_none() {
                    props.push((d.name, ev as u16));
                }
                continue;
            } else {
                let is_fn = sc.funcs.iter().any(|&n| matches!(self.ast.get(n), &Node::FuncDecl(x) if self.ast.funcs[x as usize].name == Some(d.name)));
                let c = self.cstr(d.name);
                globals.push((c, if is_fn { GlobalKind::Func } else { GlobalKind::Var }));
                Loc::Global
            };
            vars.insert(d.name, Var { loc, kind: d.kind, init: !d.kind.tdz() });
        }
        if !globals.is_empty() {
            self.unit.globals = globals;
            self.emit(Op::DeclareGlobals);
        }
        // Las variables nuevas del objeto de variables nacen como undefined si no existian.
        self.scopes.push(CScope { id, f: self.cur_fn(), kind: ScopeKind::Eval, vars, sloppy_eval: false, top, empties: Vec::new() });
        for (name, up) in props {
            let t = self.tmps(3)?;
            self.emit(Op::GetUp(t, up));
            let k = self.key(name)?;
            self.emit(Op::WithHas(t + 1, t, k));
            let j = self.emit(Op::JTrue(t + 1, 0));
            self.emit(Op::LoadUndef(t + 2));
            self.emit(Op::DefField(t, k, t + 2));
            self.patch(j);
            self.release(t);
        }
        self.init_scope_vars()
    }

    /// Compila la funcion `id` y emite la creacion del closure en `dst`.
    #[doc(hidden)] // interno de rsm-js
    pub fn closure(&mut self, id: FuncId, dst: R, name: Option<Name>) -> CResult<()> {
        let idx = self.function(id, name)?;
        let f = self.f();
        f.out.children.push(idx);
        let child = f.out.children.len() as u32 - 1;
        self.emit(Op::Closure(dst, child));
        Ok(())
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn function(&mut self, id: FuncId, name: Option<Name>) -> CResult<u32> {
        let f = &self.ast.funcs[id as usize];
        let mut st = self.new_fn(id);
        let mut fl = if f.strict { flags::STRICT } else { 0 };
        fl |= match f.kind {
            FuncKind::Arrow => flags::ARROW | flags::NO_CTOR,
            FuncKind::Method | FuncKind::Accessor | FuncKind::ClassInit => flags::NO_CTOR,
            FuncKind::BaseCtor => flags::CLASS,
            FuncKind::DerivedCtor => flags::CLASS | flags::DERIVED,
            FuncKind::Normal => 0,
        };
        if f.is_async {
            fl |= flags::ASYNC | flags::NO_CTOR;
        }
        if f.is_gen {
            fl |= flags::GEN | flags::NO_CTOR;
        }
        if !f.simple {
            fl |= flags::NON_SIMPLE;
        }
        let fname = match f.name {
            _ if matches!(f.kind, FuncKind::BaseCtor | FuncKind::DerivedCtor) => name.unwrap_or(K_EMPTY),
            Some(n) => n,
            None => name.unwrap_or(K_EMPTY),
        };
        st.out.name = self.cstr(fname);
        st.out.length = f.length.min(0xFFFF) as u16;
        self.fns.push(st);
        let fi = self.cur_fn();
        if let Some(lazy) = &f.lazy {
            // Las variables libres se capturan ya; el cuerpo se compilara al llamarla.
            let mut vars = Vec::new();
            for &n in &lazy.free {
                let res = self.resolve(n)?;
                match res.r {
                    Ref::Global => {}
                    Ref::Up(_) => vars.push((self.cstr(n), res.kind, res.chk)),
                    _ => return err(f.start, TOO_BIG),
                }
            }
            let goal = LazyGoal { kind: f.kind, is_async: f.is_async, is_gen: f.is_gen, level: self.level, module: self.module };
            let out = &mut self.fns[fi].out;
            out.flags = fl | flags::LAZY;
            out.lazy = Some(Box::new(LazyOut { vars: vars.into(), pos: lazy.pos + self.base, goal }));
            return Ok(self.finish_fn());
        }
        let sc = &self.ast.scopes[f.scope as usize];

        // Parametros posicionales: registros 0..n.
        let rest = f.params.last().is_some_and(|&p| matches!(self.ast.get(p), Node::Rest(_)));
        let npos = f.params.len() - rest as usize;
        if npos > 0xFFF {
            return err(f.start, "Too many parameters");
        }
        self.tmps(npos)?;
        self.fns[fi].out.nparams = npos as u16;
        let top = 0;
        let mut vars: IdMap<Name, Var> = IdMap::default();
        let captured = |name: Name| sc.find(name).is_some_and(|i| sc.decls[i].captured);
        for (i, &p) in f.params[..npos].iter().enumerate() {
            let target = match self.ast.get(p) {
                &Node::Default(t, _) => t,
                _ => p,
            };
            if let &Node::Ident(n) = self.ast.get(target) {
                // Con parametros no simples la celda va aparte: los closures de los
                // valores por defecto pueden capturarla antes de ligarse.
                let loc = match (captured(n), f.simple) {
                    (true, true) => Loc::Cell(i as R),
                    (true, false) => Loc::Cell(self.tmp()?),
                    _ => Loc::Reg(i as R),
                };
                vars.insert(n, Var { loc, kind: DeclKind::Param, init: f.simple });
            }
        }
        // Resto de declaraciones del ambito de funcion.
        let mut rest_reg = None;
        for d in &sc.decls {
            if vars.contains_key(&d.name) {
                continue;
            }
            let r = self.tmp()?;
            let loc = if d.captured { Loc::Cell(r) } else { Loc::Reg(r) };
            vars.insert(d.name, Var { loc, kind: d.kind, init: !d.kind.tdz() && d.kind != DeclKind::Param });
        }
        if rest {
            let Some(&Node::Rest(t)) = f.params.last().map(|&p| self.ast.get(p)) else { return err(f.start, TOO_BIG) };
            let r = match self.ast.get(t) {
                Node::Ident(n) => match vars.get(n).map(|v| v.loc) {
                    Some(Loc::Reg(r)) => r,
                    _ => self.tmp()?,
                },
                _ => self.tmp()?,
            };
            rest_reg = Some((r, t));
            self.fns[fi].out.rest_reg = r;
            fl |= flags::HAS_REST;
        }
        let args_var = vars.get(&K_ARGUMENTS).filter(|v| v.kind == DeclKind::Implicit).copied();
        if let Some(Var { loc: Loc::Reg(r) | Loc::Cell(r), .. }) = args_var
            && f.kind != FuncKind::Arrow
        {
            fl |= flags::HAS_ARGS;
            self.fns[fi].out.args_reg = r;
        }
        self.fns[fi].out.flags = fl;
        self.scopes.push(CScope { id: f.scope, f: fi, kind: sc.kind, vars, sloppy_eval: sc.sloppy_eval, top, empties: Vec::new() });

        // Las funciones async crean su promesa antes de evaluar los parametros.
        if f.is_async && !f.is_gen {
            self.emit(Op::GenStart);
        }
        // Variables implicitas.
        let si = self.scopes.len() - 1;
        let implicit: Vec<(Name, Var)> = self.scopes[si].vars.iter().filter(|(_, v)| v.kind == DeclKind::Implicit).map(|(&n, &v)| (n, v)).collect();
        for (name, v) in implicit {
            let (Loc::Reg(r) | Loc::Cell(r)) = v.loc else { continue };
            match name {
                K_THIS if f.kind == FuncKind::DerivedCtor => self.emit(Op::LoadEmpty(r)),
                K_THIS => self.emit(Op::CoerceThis(r)),
                K_NEWTARGET => self.emit(Op::NewTarget(r)),
                K_FUNC => self.emit(Op::Callee(r)),
                K_HOME => self.emit(Op::Home(r)),
                K_ARGUMENTS if f.kind != FuncKind::Arrow => continue,
                K_EVALVARS => {
                    self.emit(Op::NewObj(r, 0));
                    let t = self.tmp()?;
                    self.emit(Op::LoadNull(t));
                    self.emit(Op::SetProto(r, t));
                    self.release(t);
                    0
                }
                _ => self.emit(Op::LoadUndef(r)),
            };
            if matches!(v.loc, Loc::Cell(_)) && name != K_ARGUMENTS {
                self.emit(Op::NewCell(r));
            }
        }
        // Celdas de los parametros capturados.
        let mut celled: IdSet<R> = IdSet::default();
        for i in 0..npos as R {
            let is_cell = self.scopes[si].vars.values().any(|v| matches!(v.loc, Loc::Cell(r) if r == i));
            if is_cell && f.simple {
                self.emit(Op::NewCell(i));
                celled.insert(i);
            }
        }
        if let Some(Var { loc, .. }) = args_var
            && fl & flags::HAS_ARGS != 0
        {
            let (Loc::Reg(r) | Loc::Cell(r)) = loc else { return err(f.start, TOO_BIG) };
            if !f.strict && f.simple {
                self.emit(Op::MapArgs(r));
            }
            if matches!(loc, Loc::Cell(_)) {
                self.emit(Op::NewCell(r));
            }
        }
        // Variables locales no parametro: undefined o zona muerta.
        for d in &sc.decls {
            let Some(v) = self.scopes[si].vars.get(&d.name).copied() else { continue };
            let (Loc::Reg(r) | Loc::Cell(r)) = v.loc else { continue };
            if d.kind == DeclKind::Implicit || (r as usize) < npos || rest_reg.is_some_and(|x| x.0 == r) {
                continue;
            }
            // Los registros nacen como undefined.
            if d.kind.tdz() || d.kind == DeclKind::Param {
                let at = self.emit(Op::LoadEmpty(r));
                if matches!(v.loc, Loc::Reg(_)) {
                    self.scopes[si].empties.push((r, at));
                }
            }
            if matches!(v.loc, Loc::Cell(_)) {
                self.emit(Op::NewCell(r));
            }
        }
        self.f().in_params = true;
        // Parametros con valor por defecto o patron.
        if !f.simple {
            for (i, &p) in f.params[..npos].iter().enumerate() {
                let i = i as R;
                self.at(p);
                let (target, default) = match self.ast.get(p) {
                    &Node::Default(t, d) => (t, d),
                    _ => (p, NIL),
                };
                if default != NIL {
                    let j = self.emit(Op::JNotUndef(i, 0));
                    let name = if let &Node::Ident(n) = self.ast.get(target) { Some(n) } else { None };
                    self.named(default, i, name)?;
                    self.patch(j);
                }
                match self.ast.get(target) {
                    &Node::Ident(n) => {
                        if let Some(Loc::Cell(r)) = self.scopes[si].vars.get(&n).map(|v| v.loc) {
                            self.emit(Op::SetCell(r, i));
                        }
                        self.mark_init(n);
                    }
                    _ => self.bind(target, i, Some(VarKind::Let))?,
                }
            }
        }
        if let Some((r, t)) = rest_reg {
            match self.ast.get(t) {
                &Node::Ident(n) => {
                    if let Some(Loc::Cell(c)) = self.scopes[si].vars.get(&n).map(|v| v.loc) {
                        self.emit(Op::SetCell(c, r));
                    }
                    self.mark_init(n);
                }
                _ => self.bind(t, r, Some(VarKind::Let))?,
            }
        }
        self.f().in_params = false;
        if f.is_gen {
            self.emit(Op::GenStart);
        }
        if f.kind == FuncKind::BaseCtor {
            let t = self.tmps(2)?;
            self.emit(Op::Callee(t));
            self.emit(Op::CoerceThis(t + 1));
            self.emit(Op::InitFields(t, t + 1));
            self.release(t);
        }
        if f.kind == FuncKind::DerivedCtor {
            let v = self.tmp()?;
            self.f().ctor_ret = Some((v, Vec::new()));
        }
        // Funciones declaradas en el ambito de la funcion.
        self.hoist_funcs(si)?;
        let separate = f.body_scope != f.scope;
        if separate {
            self.enter_scope(f.body_scope)?;
        }
        if f.expr_body {
            let (t, _) = self.operand(f.body[0])?;
            self.emit(Op::Ret(t));
        } else {
            self.stmt_list(&f.body)?;
            if let Some((v, jumps)) = self.f().ctor_ret.take() {
                let t = self.tmp()?;
                self.emit(Op::LoadUndef(v));
                self.patch_all(jumps);
                self.emit(Op::RetCtor(v));
                let res = self.resolve(K_THIS)?;
                self.get_ref(&res, K_THIS, t, false)?;
                self.emit(Op::Ret(t));
            } else {
                self.emit(Op::RetUndef);
            }
        }
        if separate {
            self.exit_scope();
        }
        if let Some(s) = self.scopes.pop() {
            self.drop_empties(&s);
        }
        Ok(self.finish_fn())
    }

    /// Las sentencias de un bloque o cuerpo; con `using`, dentro de su liberacion.
    pub fn stmt_list(&mut self, stmts: &[N]) -> CResult<()> {
        let mut disposal = None;
        for &s in stmts {
            if let &Node::Var(k, _) = self.ast.get(s)
                && k.disposes()
            {
                *disposal.get_or_insert(false) |= k == VarKind::AwaitUsing;
            }
        }
        let open = match disposal {
            Some(is_async) => Some(self.open_disposal(is_async)?),
            None => None,
        };
        for &s in stmts {
            self.stmt(s)?;
        }
        match open {
            Some(d) => self.close_disposal(d),
            None => Ok(()),
        }
    }

    /// Empieza un ambito cuyos recursos se liberan al salir, como un `try`/`finally`.
    pub fn open_disposal(&mut self, is_async: bool) -> CResult<Disposal> {
        let cap = self.tmp()?;
        let kv = self.tmps(2)?;
        self.emit(Op::UsingOpen(cap));
        self.f().ctxs.push(Ctx::Finally { kind: kv, val: kv + 1, entries: Vec::new(), exits: Vec::new() });
        self.f().disposers.push(cap);
        Ok(Disposal { cap, kv, start: self.here(), is_async })
    }

    pub fn close_disposal(&mut self, d: Disposal) -> CResult<()> {
        let Disposal { cap, kv, start, is_async } = d;
        let end = self.here();
        self.f().disposers.pop();
        let (entries, exits) = match self.f().ctxs.pop() {
            Some(Ctx::Finally { entries, exits, .. }) => (entries, exits),
            _ => (Vec::new(), Vec::new()),
        };
        self.emit(Op::LoadInt(kv, 0));
        let normal = self.jump();
        let target = self.here();
        self.f().out.handlers.push(Handler { start, end, target, reg: kv + 1 });
        self.emit(Op::LoadInt(kv, 1));
        self.patch(normal);
        self.patch_all(entries);
        if is_async {
            // Los recursos se liberan de uno en uno, esperando entre ellos.
            self.emit(Op::UsingBegin(cap, kv));
            let v = self.tmp()?;
            let top = self.here();
            self.emit(Op::UsingNext(v, cap));
            let done = self.emit(Op::JEmpty(v, 0));
            let from = self.here();
            self.emit(Op::Await(v, v));
            let to = self.here();
            self.emit(Op::Loop(top));
            let failed = self.here();
            self.f().out.handlers.push(Handler { start: from, end: to, target: failed, reg: v });
            self.emit(Op::UsingFail(cap, v));
            self.emit(Op::Loop(top));
            self.patch(done);
            self.emit(Op::UsingEnd(cap, kv));
        } else {
            self.emit(Op::UsingDispose(cap, kv));
        }
        let not_throw = self.emit_t(Op::JKindNe(kv, 1));
        self.emit(Op::Throw(kv + 1));
        self.patch(not_throw);
        for (i, e) in exits.into_iter().enumerate() {
            let next = self.emit_t(Op::JKindNe(kv, i as R + 2));
            self.unwind(e)?;
            self.patch(next);
        }
        Ok(())
    }

    /// Anota el recurso de una declaracion `using` antes de ligar su nombre.
    pub fn add_resource(&mut self, kind: VarKind, v: R) -> CResult<()> {
        let Some(&cap) = self.f().disposers.last() else { return err(0, "using outside a disposal scope") };
        self.emit(if kind == VarKind::AwaitUsing { Op::UsingAddAsync(cap, v) } else { Op::UsingAdd(cap, v) });
        Ok(())
    }

    fn hoist_funcs(&mut self, si: usize) -> CResult<()> {
        let id = self.scopes[si].id;
        for &n in &self.ast.scopes[id as usize].funcs {
            let &Node::FuncDecl(fid) = self.ast.get(n) else { continue };
            let Some(name) = self.ast.funcs[fid as usize].name else { continue };
            let t = self.tmp()?;
            self.closure(fid, t, None)?;
            match self.scopes[si].vars.get(&name).map(|v| v.loc) {
                Some(Loc::Reg(r)) => {
                    self.emit(Op::Move(r, t));
                }
                Some(Loc::Cell(r)) => {
                    self.emit(Op::SetCell(r, t));
                }
                _ => {}
            }
            self.release(t);
        }
        Ok(())
    }

    /// Constructor por defecto de una clase.
    #[doc(hidden)] // interno de rsm-js
    pub fn default_ctor(&mut self, derived: bool, name: Name, range: (u32, u32)) -> u32 {
        let mut out = FnOut { src: (range.0 + self.base, range.1 + self.base), name: self.cstr(name), ..FnOut::default() };
        out.flags = flags::STRICT | flags::CLASS;
        if derived {
            out.flags |= flags::DERIVED | flags::HAS_REST;
            out.rest_reg = 0;
            out.nregs = 6;
            out.ops = vec![Op::Callee(1), Op::SuperCtor(2, 1), Op::NewTarget(3), Op::Move(4, 0), Op::SuperArr(2, 5), Op::InitFields(1, 5), Op::Ret(5)];
        } else {
            out.nregs = 3;
            out.ops = vec![Op::Callee(0), Op::CoerceThis(1), Op::InitFields(0, 1), Op::LoadUndef(2), Op::Ret(2)];
        }
        self.unit.funcs.push(out);
        self.unit.funcs.len() as u32 - 1
    }

    // ---- saltos no locales ----
    #[doc(hidden)] // interno de rsm-js
    pub fn iter_close(&mut self, it: R, is_async: bool) -> CResult<()> {
        if is_async {
            let t = self.tmp()?;
            self.emit(Op::IterCloseCall(t, it));
            let j = self.emit(Op::JEmpty(t, 0));
            self.emit(Op::Await(t, t));
            self.emit(Op::CheckObj(t));
            self.patch(j);
            self.release(t);
        } else {
            self.emit(Op::IterClose(it));
        }
        Ok(())
    }

    /// Emite la salida `exit` atravesando iteradores abiertos y bloques `finally`.
    #[doc(hidden)] // interno de rsm-js
    pub fn unwind(&mut self, exit: Exit) -> CResult<()> {
        let target = match exit {
            Exit::Break(i) | Exit::Continue(i) => Some(i),
            Exit::Return(_) => None,
        };
        let mut i = self.f().ctxs.len();
        while i > 0 {
            i -= 1;
            if target == Some(i) {
                break;
            }
            let (close, fin) = match &self.f().ctxs[i] {
                Ctx::Loop { iter, .. } => (*iter, None),
                Ctx::Finally { kind, val, exits, .. } => (None, Some((*kind, *val, exits.len()))),
            };
            if let Some((it, a)) = close {
                self.iter_close(it, a)?;
            }
            if let Some((kind, val, n)) = fin {
                if let Exit::Return(r) = exit {
                    self.emit(Op::Move(val, r));
                }
                self.emit(Op::LoadInt(kind, n as i32 + 2));
                let j = self.jump();
                if let Ctx::Finally { entries, exits, .. } = &mut self.f().ctxs[i] {
                    entries.push(j);
                    exits.push(match exit {
                        Exit::Return(_) => Exit::Return(val),
                        e => e,
                    });
                }
                return Ok(());
            }
        }
        match exit {
            Exit::Return(r) => {
                if let Some((v, _)) = self.f().ctor_ret {
                    self.emit(Op::Move(v, r));
                    let j = self.jump();
                    if let Some((_, jumps)) = &mut self.f().ctor_ret {
                        jumps.push(j);
                    }
                    return Ok(());
                }
                self.emit(Op::Ret(r));
            }
            Exit::Break(i) => {
                let j = self.jump();
                if let Ctx::Loop { breaks, .. } = &mut self.f().ctxs[i] {
                    breaks.push(j);
                }
            }
            Exit::Continue(i) => {
                let j = self.jump();
                if let Ctx::Loop { conts, .. } = &mut self.f().ctxs[i] {
                    conts.push(j);
                }
            }
        }
        Ok(())
    }

    /// Entorno visible desde un `eval` directo en este punto.
    #[doc(hidden)] // interno de rsm-js
    pub fn eval_site(&mut self) -> CResult<u32> {
        let cur = self.cur_fn();
        let mut vars = Vec::new();
        let mut cells = Vec::new();
        let mut private = Vec::new();
        for i in (0..self.scopes.len()).rev() {
            let owner = self.scopes[i].f;
            let mut list: Vec<(Name, Var)> = self.scopes[i].vars.iter().map(|(&n, &v)| (n, v)).collect();
            // El objeto de variables de `eval` se consulta despues de las declaraciones de su ambito.
            list.sort_unstable_by_key(|&(n, _)| (n == K_EVALVARS, n));
            for (name, v) in list {
                let desc = match v.loc {
                    Loc::Reg(r) | Loc::Cell(r) if owner == cur => UpDesc { from_reg: true, idx: r },
                    Loc::Reg(r) | Loc::Cell(r) => UpDesc { from_reg: false, idx: self.upval(cur, owner, r)? },
                    Loc::Up(i) => UpDesc { from_reg: false, idx: self.upval_root(cur, i)? },
                    Loc::Global => continue,
                };
                let text = self.names.list[name as usize].clone();
                if text.first() == Some(&35) {
                    private.push(text.to_vec());
                }
                let k = match name {
                    K_WITHOBJ => EnvKind::With,
                    K_EVALVARS => EnvKind::EvalVars,
                    _ => EnvKind::Var(v.kind),
                };
                let near = owner == cur;
                // Entre el `eval` y el ambito de variables no puede haber declaraciones lexicas
                // homonimas; en los parametros, tampoco parametros ni `arguments`.
                let conflict =
                    near && matches!(k, EnvKind::Var(_)) && (v.kind.lexical() || self.f().in_params && (v.kind == DeclKind::Param || name == K_ARGUMENTS));
                let chk = v.kind.tdz() || name == K_THIS;
                vars.push(EnvVar { name: text, kind: k, near, conflict, chk });
                cells.push(desc);
            }
        }
        let mut ctx = EvalCtx::default();
        if let Some(env) = self.eval_env.clone() {
            for (i, v) in env.vars.iter().enumerate() {
                let up = self.upval_root(cur, i as u16)?;
                vars.push(EnvVar { near: false, conflict: false, ..v.clone() });
                cells.push(UpDesc { from_reg: false, idx: up });
            }
            ctx = env.ctx.clone();
        }
        // Contexto sintactico de la funcion no flecha mas cercana.
        if let Some(f) = self.fns.iter().rev().find(|f| f.kind != FuncKind::Arrow && f.func != u32::MAX)
            && (self.fns.len() > 1 || !self.goal_eval)
            && self.fns.iter().rev().take_while(|x| x.kind == FuncKind::Arrow).count() < self.fns.len()
        {
            let root =
                std::ptr::eq(f, &self.fns[0]) && self.scopes.first().is_some_and(|s| matches!(s.kind, ScopeKind::Script | ScopeKind::Eval | ScopeKind::Module));
            if !root {
                ctx.super_prop = !matches!(f.kind, FuncKind::Normal);
                ctx.super_call = f.kind == FuncKind::DerivedCtor;
                ctx.new_target = true;
                ctx.no_arguments = f.kind == FuncKind::ClassInit;
            }
        }
        ctx.private.extend(private);
        let strict = self.f().strict;
        let f = self.f();
        f.out.evals.push(EvalSite { env: Arc::new(EvalEnv { vars, ctx, strict }), cells });
        Ok(f.out.evals.len() as u32 - 1)
    }

    /// Valor con nombre inferido para funciones y clases anonimas.
    #[doc(hidden)] // interno de rsm-js
    pub fn named(&mut self, n: N, dst: R, name: Option<Name>) -> CResult<()> {
        if let Some(name) = name {
            match self.ast.get(n) {
                &Node::Func(f) if self.ast.funcs[f as usize].name.is_none() => return self.closure(f, dst, Some(name)),
                Node::Class(c) if c.name.is_none() => return self.class(c, dst, Some(name)),
                _ => {}
            }
        }
        self.expr(n, dst)
    }

    /// Indica si `n` puede compilarse directamente sobre el registro de una variable.
    #[doc(hidden)] // interno de rsm-js
    pub fn safe_direct(&self, n: N) -> bool {
        matches!(
            self.ast.get(n),
            Node::Num(_)
                | Node::Str(_)
                | Node::Null
                | Node::True
                | Node::False
                | Node::Ident(_)
                | Node::Binary(..)
                | Node::Unary(..)
                | Node::Call(..)
                | Node::New(..)
                | Node::Member(_, _, false)
                | Node::Index(_, _, false)
                | Node::Func(_)
        )
    }

    /// Indica si `n` no contiene asignaciones a variables locales (las capturadas viven en
    /// celdas, asi que una llamada no las altera). Sin `funcs`, tampoco funciones, para que
    /// la expresion se pueda compilar dos veces. `budget` acota los nodos visitados.
    #[doc(hidden)] // interno de rsm-js
    pub fn plain(&self, n: N, budget: &mut u32, funcs: bool) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let mut all = |list: &[N]| list.iter().all(|&x| self.plain(x, budget, funcs));
        match self.ast.get(n) {
            Node::Num(_) | Node::Str(_) | Node::BigInt(_) | Node::Null | Node::True | Node::False | Node::Ident(_) | Node::This | Node::Hole => true,
            Node::Func(_) => funcs,
            Node::Unary(op, a) => *op != UnOp::Delete && all(&[*a]),
            Node::Binary(_, a, b) | Node::Logical(_, a, b) | Node::Index(a, b, _) => all(&[*a, *b]),
            Node::Member(a, ..) | Node::OptChain(a) | Node::Spread(a) | Node::PrivMember(a, ..) => all(&[*a]),
            Node::Cond(a, b, c) => all(&[*a, *b, *c]),
            Node::Call(f, args, _) | Node::New(f, args) => all(&[*f]) && all(args),
            Node::Template(_, e) | Node::Array(e) => all(e),
            _ => false,
        }
    }
    /// Registro de trabajo para un valor que acabara en `dst`: el propio `dst`, salvo que
    /// sea el del valor de terminacion, que solo debe cambiar cuando la expresion acaba.
    #[doc(hidden)] // interno de rsm-js
    pub fn work_reg(&mut self, dst: R) -> CResult<R> {
        if self.f().completion == Some(dst) { self.tmp() } else { Ok(dst) }
    }
    #[doc(hidden)] // interno de rsm-js
    pub fn move_to(&mut self, dst: R, r: R) {
        if dst != r {
            self.emit(Op::Move(dst, r));
        }
    }

    /// Operando: devuelve un registro con el valor; si es el de una variable, `true`.
    #[doc(hidden)] // interno de rsm-js
    pub fn operand(&mut self, n: N) -> CResult<(R, bool)> {
        if let &Node::Ident(name) = self.ast.get(n)
            && name >= RESERVED
        {
            let res = self.resolve(name)?;
            if let Ref::Reg(r) = res.r
                && !res.chk
            {
                return Ok((r, true));
            }
        }
        let t = self.tmp()?;
        self.expr(n, t)?;
        Ok((t, false))
    }
    /// Operando izquierdo que debe sobrevivir a la evaluacion de `rhs`.
    #[doc(hidden)] // interno de rsm-js
    pub fn operand_before(&mut self, n: N, rhs: N) -> CResult<R> {
        let (r, is_var) = self.operand(n)?;
        if is_var && !self.plain(rhs, &mut 32, true) {
            let t = self.tmp()?;
            self.emit(Op::Move(t, r));
            return Ok(t);
        }
        Ok(r)
    }
}
