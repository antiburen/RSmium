//! Analizador sintactico descendente con analisis de ambitos integrado.
//!
//! Los identificadores usados se anotan en el ambito actual y se resuelven al
//! cerrarlo; asi se sabe que variables capturan los closures antes de compilar.

use crate::ast::*;
use crate::lexer::*;
use crate::value::IdSet;

/// Contexto sintactico heredado por un `eval` directo.
#[derive(Clone, Default, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct EvalCtx {
    pub super_prop: bool,
    pub super_call: bool,
    pub new_target: bool,
    pub no_arguments: bool,
    /// Nombres privados visibles (con `#`).
    pub private: Vec<Vec<u16>>,
}

#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Goal {
    Script,
    Module,
    /// Ambito de variables propio si es estricto.
    Eval(EvalCtx),
    /// Fuente sintetizado por `new Function`; contiene la posicion del `{` del cuerpo.
    Function(u32),
    /// Una sola funcion cuyo analisis ya se hizo; el fuente empieza en sus parametros.
    Lazy(LazyGoal),
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct LazyGoal {
    pub kind: FuncKind,
    pub is_async: bool,
    pub is_gen: bool,
    /// La funcion pertenece a un modulo.
    pub module: bool,
    /// Veces que el texto ya se ha leido como parte de otra funcion.
    pub level: u8,
}
/// Nivel a partir del cual las funciones interiores se compilan enseguida, para que un
/// fuente muy anidado no se lea una y otra vez.
const MAX_LAZY_LEVEL: u8 = 3;
/// Tamanos minimos del fuente y de la funcion para aplazar su compilacion.
const LAZY_SOURCE: usize = 4096;
const LAZY_FUNC: u32 = 64;

#[derive(Clone)]
struct FnCtx {
    is_async: bool,
    is_gen: bool,
    strict: bool,
    in_func: bool,
    super_prop: bool,
    super_call: bool,
    new_target: bool,
    /// `arguments` prohibido (inicializadores de campo).
    no_args: bool,
    /// `await` prohibido como identificador (bloque estatico).
    no_await: bool,
    labels: Vec<(Name, bool)>,
    loops: u32,
    switches: u32,
}

#[derive(Default)]
struct Extra {
    /// nombre << 1 | cruza funcion
    refs: Vec<u32>,
    hoisted: IdSet<Name>,
    /// Funciones de bloque ordinarias: en modo laxo pueden repetirse.
    plain_funcs: IdSet<Name>,
    /// Funciones en bloque candidatas a `var` (anexo B).
    annexb: Vec<(Name, N)>,
}

#[doc(hidden)] // interno de rsm-js
pub struct Parser<'a> {
    lx: Lexer<'a>,
    tok: Token,
    prev_end: u32,
    ast: Ast,
    extra: Vec<Extra>,
    stack: Vec<ScopeId>,
    fc: FnCtx,
    no_in: bool,
    cover_err: Option<u32>,
    arrow_at: u32,
    depth: u32,
    max_depth: u32,
    fn_depth: u32,
    /// Arrays con coma tras `...x`: no pueden ser patrones.
    spread_comma: IdSet<N>,
    pub annexb: IdSet<N>,
    key_vars: u32,
    await_pos: u32,
    dup_param: Option<u32>,
    default_export: bool,
    /// Posicion (+1) del ultimo `eval` directo leido.
    eval_pos: u32,
    /// La ultima lista de argumentos acababa en coma.
    args_comma: bool,
    /// Ultima posicion donde `await` se uso como identificador.
    await_ident: std::cell::Cell<u32>,
    /// Se aplaza la compilacion de las funciones.
    lazy: bool,
    /// Posicion de una expresion que probablemente sea una funcion que se llama enseguida.
    called_at: u32,
    /// La funcion que se pide compilar con `Goal::Lazy` empieza en 0; en otro caso, u32::MAX.
    root_at: u32,
    /// Altas en `annexb` y `spread_comma`, para deshacerlas al descartar un cuerpo.
    annexb_log: Vec<N>,
    spread_log: Vec<N>,
    /// Peticiones de modulos ya anotadas, por especificador y tipo.
    requests: crate::value::IdMap<u64, u32>,
    /// Aparece un `eval` directo o un `with`: hay que repetir el analisis sin aplazar nada.
    abort: &'a std::cell::Cell<bool>,
}

#[doc(hidden)] // interno de rsm-js
pub struct Parsed {
    pub ast: Ast,
    pub names: Names,
    pub annexb: IdSet<N>,
    pub root: FuncId,
}

/// Profundidad maxima de funciones anidadas.
const MAX_FN_DEPTH: u32 = 400;

fn prec(op: BinOp) -> u8 {
    use BinOp::*;
    match op {
        Nullish => 1,
        Or => 2,
        And => 3,
        BitOr => 4,
        BitXor => 5,
        BitAnd => 6,
        Eq | Ne | SEq | SNe => 7,
        Lt | Gt | Le | Ge | In | InstanceOf => 8,
        Shl | Shr | UShr => 9,
        Add | Sub => 10,
        Mul | Div | Mod => 11,
        Exp => 12,
    }
}

#[doc(hidden)] // interno de rsm-js
pub fn parse(src: &[u16], goal: &Goal, strict: bool, max_depth: u32) -> PResult<Parsed> {
    let lazy = match goal {
        Goal::Script | Goal::Module => src.len() >= LAZY_SOURCE,
        Goal::Lazy(g) => g.level < MAX_LAZY_LEVEL,
        _ => false,
    };
    let abort = std::cell::Cell::new(false);
    let r = parse_with(src, goal, strict, max_depth, lazy, &abort);
    if abort.get() { parse_with(src, goal, strict, max_depth, false, &abort) } else { r }
}

fn parse_with(src: &[u16], goal: &Goal, strict: bool, max_depth: u32, lazy: bool, abort: &std::cell::Cell<bool>) -> PResult<Parsed> {
    let module = matches!(goal, Goal::Module);
    let mut p = Parser {
        lx: Lexer::new(src, module || matches!(goal, Goal::Lazy(g) if g.module)),
        tok: Token { t: T::Eof, start: 0, end: 0, nl: false, esc: false, legacy: false, name: 0, raw: 0, num: 0.0 },
        prev_end: 0,
        ast: Ast { nodes: vec![Node::Nil], pos: vec![0], funcs: Vec::new(), scopes: Vec::new(), exports: Vec::new(), module: ModuleAst::default() },
        extra: Vec::new(),
        stack: Vec::new(),
        fc: FnCtx {
            is_async: module,
            is_gen: false,
            strict: strict || module,
            in_func: false,
            super_prop: false,
            super_call: false,
            new_target: false,
            no_args: false,
            no_await: false,
            labels: Vec::new(),
            loops: 0,
            switches: 0,
        },
        no_in: false,
        cover_err: None,
        arrow_at: u32::MAX,
        depth: 0,
        max_depth,
        fn_depth: 0,
        spread_comma: IdSet::default(),
        annexb: IdSet::default(),
        key_vars: 0,
        await_pos: u32::MAX,
        dup_param: None,
        default_export: false,
        eval_pos: 0,
        args_comma: false,
        await_ident: std::cell::Cell::new(0),
        lazy,
        called_at: u32::MAX,
        root_at: if matches!(goal, Goal::Lazy(_)) { 0 } else { u32::MAX },
        annexb_log: Vec::new(),
        spread_log: Vec::new(),
        requests: Default::default(),
        abort,
    };
    let kind = match goal {
        Goal::Script | Goal::Function(_) | Goal::Lazy(_) => ScopeKind::Script,
        Goal::Module => ScopeKind::Module,
        Goal::Eval(c) => {
            p.fc.super_prop = c.super_prop;
            p.fc.super_call = c.super_call;
            p.fc.new_target = c.new_target;
            p.fc.no_args = c.no_arguments;
            ScopeKind::Eval
        }
    };
    let scope = p.open(kind);
    p.next()?;
    let mut body = Vec::new();
    if let Goal::Lazy(g) = goal {
        // Las comprobaciones de contexto ya se hicieron en el primer analisis.
        let root = if g.kind == FuncKind::Arrow {
            (p.fc.super_prop, p.fc.super_call, p.fc.new_target, p.fc.in_func) = (true, true, true, true);
            let n = p.assign()?;
            match p.ast.get(n) {
                &Node::Func(f) => f,
                _ => return p.unexpected(),
            }
        } else {
            p.function(None, g.kind, g.is_async, g.is_gen, 0, None)?
        };
        return Ok(Parsed { ast: p.ast, names: p.lx.names, annexb: p.annexb, root });
    }
    if let Goal::Function(brace) = goal {
        let start = p.tok.start;
        let is_async = p.eat_kw(K_ASYNC)?;
        p.next()?; // function
        let is_gen = p.eat(T::Op(BinOp::Mul))?;
        let name = p.tok.name;
        p.next()?;
        let f = p.function(Some(name), FuncKind::Normal, is_async, is_gen, start, Some(*brace))?;
        p.ast.funcs[f as usize].is_decl = true;
        if p.tok.t != T::Eof {
            return p.unexpected();
        }
        let n = p.node(Node::Func(f), 0);
        body.push(p.node(Node::Expr(n), 0));
    } else {
        p.directives(&mut body)?;
        while p.tok.t != T::Eof {
            let s = p.item()?;
            body.push(s);
        }
        if module {
            p.check_exports()?;
        }
    }
    let strict = p.fc.strict;
    p.ast.scopes[scope as usize].strict = strict;
    p.close()?;
    if let Some(r) = p.extra[scope as usize].refs.iter().find(|&&r| p.lx.names.list[(r >> 1) as usize].first() == Some(&35)) {
        let name = &p.lx.names.list[(r >> 1) as usize];
        let known = matches!(goal, Goal::Eval(c) if c.private.iter().any(|x| x[..] == name[..]));
        if !known {
            let name = p.lx.names.text(r >> 1);
            return err(0, format!("Private field '{name}' must be declared in an enclosing class"));
        }
    }
    let end = src.len() as u32;
    p.ast.funcs.push(Func {
        name: None,
        kind: FuncKind::Normal,
        is_async: p.ast.module.has_tla,
        is_gen: false,
        strict,
        is_decl: false,
        params: Box::new([]),
        simple: true,
        body: body.into(),
        expr_body: false,
        scope,
        body_scope: scope,
        start: 0,
        end,
        length: 0,
        lazy: None,
    });
    let root = p.ast.funcs.len() as u32 - 1;
    Ok(Parsed { ast: p.ast, names: p.lx.names, annexb: p.annexb, root })
}

impl Parser<'_> {
    // ---- utilidades ----
    fn node(&mut self, n: Node, pos: u32) -> N {
        self.ast.nodes.push(n);
        self.ast.pos.push(pos);
        self.ast.nodes.len() as N - 1
    }
    fn next(&mut self) -> PResult<()> {
        self.prev_end = self.tok.end;
        self.tok = self.lx.next()?;
        Ok(())
    }
    fn peek(&mut self) -> PResult<Token> {
        let p = self.lx.pos;
        let t = self.lx.next()?;
        self.lx.pos = p;
        Ok(t)
    }
    fn eat(&mut self, t: T) -> PResult<bool> {
        let r = self.tok.t == t;
        if r {
            self.next()?;
        }
        Ok(r)
    }
    fn expect(&mut self, t: T) -> PResult<()> {
        if self.tok.t != t {
            return self.unexpected();
        }
        self.next()
    }
    fn kw(&self, k: Name) -> bool {
        self.tok.t == T::Name && self.tok.name == k && !self.tok.esc
    }
    fn eat_kw(&mut self, k: Name) -> PResult<bool> {
        let r = self.kw(k);
        if r {
            self.next()?;
        }
        Ok(r)
    }
    fn expect_kw(&mut self, k: Name) -> PResult<()> {
        if !self.eat_kw(k)? { self.unexpected() } else { Ok(()) }
    }
    fn unexpected<X>(&self) -> PResult<X> {
        let t = &self.tok;
        let msg = match t.t {
            T::Eof => "Unexpected end of input".into(),
            T::Num | T::BigInt => "Unexpected number".into(),
            T::Str => "Unexpected string".into(),
            T::Template => "Unexpected template string".into(),
            T::Name if t.name >= STRICT_RESERVED => format!("Unexpected identifier '{}'", self.lx.names.text(t.name)),
            T::Name if t.name >= RESERVED && self.fc.strict => "Unexpected strict mode reserved word".into(),
            _ => {
                let s = String::from_utf16_lossy(&self.lx.src[t.start as usize..t.end as usize]);
                format!("Unexpected token '{s}'")
            }
        };
        err(t.start, msg)
    }
    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(SynErr { msg: "Maximum nesting depth exceeded".into(), pos: self.tok.start, too_deep: true });
        }
        Ok(())
    }
    fn semicolon(&mut self) -> PResult<()> {
        if self.tok.t == T::Semi {
            return self.next();
        }
        if matches!(self.tok.t, T::RBrace | T::Eof) || self.tok.nl { Ok(()) } else { self.unexpected() }
    }

    // ---- ambitos ----
    fn open(&mut self, kind: ScopeKind) -> ScopeId {
        self.ast.scopes.push(Scope::new(kind, self.fc.strict));
        self.extra.push(Extra::default());
        let id = self.ast.scopes.len() as ScopeId - 1;
        self.stack.push(id);
        id
    }
    fn cur(&self) -> usize {
        self.stack.last().copied().unwrap_or(0) as usize
    }
    fn reference(&mut self, n: Name) {
        let c = self.cur();
        self.extra[c].refs.push(n << 1);
    }
    fn close(&mut self) -> PResult<()> {
        self.close_free(None)
    }
    /// Cierra el ambito; en `free` deja los nombres que no resuelve.
    fn close_free(&mut self, free: Option<&mut Vec<Name>>) -> PResult<()> {
        let id = self.cur();
        self.stack.pop();
        let parent = self.stack.last().map(|&p| p as usize);
        let ex = std::mem::take(&mut self.extra[id]);
        let kind = self.ast.scopes[id].kind;
        let fn_level = !matches!(kind, ScopeKind::Block | ScopeKind::Switch | ScopeKind::Catch | ScopeKind::Class | ScopeKind::With);
        for (name, n) in ex.annexb {
            let existing = self.ast.scopes[id].find(name).map(|i| self.ast.scopes[id].decls[i].kind);
            if fn_level {
                // Con parametros en ambito aparte tambien cuentan sus nombres.
                let in_params = kind == ScopeKind::Body && parent.is_some_and(|p| self.ast.scopes[p].find(name).is_some());
                if !in_params && !existing.is_some_and(|k| k.lexical() || k == DeclKind::Param) {
                    self.ast.scopes[id].add(name, DeclKind::Var);
                    self.annexb.insert(n);
                    self.annexb_log.push(n);
                }
            } else if !existing.is_some_and(|k| k != DeclKind::Catch)
                && let Some(p) = parent
            {
                self.extra[p].annexb.push((name, n));
            }
        }
        let mut refs = ex.refs;
        refs.sort_unstable();
        refs.dedup();
        if kind == ScopeKind::Body
            && self.ast.scopes[id].find(K_ARGUMENTS).is_some()
            && let Some(p) = parent
        {
            self.extra[p].refs.push(K_ARGUMENTS << 1);
        }
        let funcs = &self.ast.scopes[id].funcs;
        let fn_args = funcs.iter().any(|&n| matches!(self.ast.get(n), &Node::FuncDecl(f) if self.ast.funcs[f as usize].name == Some(K_ARGUMENTS)));
        let sc = &mut self.ast.scopes[id];
        // `var arguments` no oculta el objeto implicito: comparte su variable.
        if kind == ScopeKind::Function
            && !fn_args
            && let Some(i) = sc.find(K_ARGUMENTS)
            && sc.decls[i].kind == DeclKind::Var
        {
            sc.decls[i].kind = DeclKind::Implicit;
        }
        let own_this = matches!(kind, ScopeKind::Function | ScopeKind::Script | ScopeKind::Module);
        if own_this {
            for (r, name) in [K_THIS, K_NEWTARGET, K_FUNC, K_HOME, K_ARGUMENTS].into_iter().enumerate() {
                let used = refs.binary_search(&(name << 1)).is_ok() || refs.binary_search(&(name << 1 | 1)).is_ok();
                let allowed = r == 0 || kind == ScopeKind::Function;
                if allowed && (used || sc.has_eval) {
                    sc.add(name, DeclKind::Implicit);
                }
            }
        }
        if sc.has_eval {
            for d in &mut sc.decls {
                d.captured = true;
            }
        }
        // `arguments` mapeado: los parametros se comparten mediante celdas.
        if kind == ScopeKind::Function && !sc.strict && sc.find(K_ARGUMENTS).is_some_and(|i| sc.decls[i].kind == DeclKind::Implicit) {
            for d in sc.decls.iter_mut().filter(|d| d.kind == DeclKind::Param) {
                d.captured = true;
            }
        }
        let crossing = matches!(kind, ScopeKind::Function | ScopeKind::Arrow);
        let mut up = Vec::new();
        for r in refs {
            match sc.find(r >> 1) {
                Some(i) => sc.decls[i].captured |= r & 1 == 1,
                None => up.push(r | crossing as u32),
            }
        }
        let eval = sc.has_eval;
        if let Some(f) = free {
            f.extend(up.iter().map(|r| r >> 1));
            f.dedup();
        }
        match parent {
            Some(p) => {
                self.extra[p].refs.append(&mut up);
                self.ast.scopes[p].has_eval |= eval;
            }
            None => self.extra[id].refs = up,
        }
        Ok(())
    }

    fn dup<X>(&self, name: Name, pos: u32) -> PResult<X> {
        err(pos, format!("Identifier '{}' has already been declared", self.lx.names.text(name)))
    }

    fn declare(&mut self, name: Name, kind: DeclKind, pos: u32) -> PResult<()> {
        let c = self.cur();
        if kind == DeclKind::Param {
            self.ast.scopes[c].add(name, kind);
            return Ok(());
        }
        if kind == DeclKind::Var {
            for i in (0..self.stack.len()).rev() {
                let id = self.stack[i] as usize;
                let sc = &mut self.ast.scopes[id];
                let found = sc.find(name).map(|i| sc.decls[i].kind);
                match sc.kind {
                    ScopeKind::Block | ScopeKind::Switch | ScopeKind::Catch | ScopeKind::With | ScopeKind::Class => {
                        if found.is_some_and(|k| k.lexical()) {
                            return self.dup(name, pos);
                        }
                        self.extra[id].hoisted.insert(name);
                    }
                    _ => {
                        if found.is_some_and(|k| k.lexical()) {
                            return self.dup(name, pos);
                        }
                        sc.add(name, DeclKind::Var);
                        return Ok(());
                    }
                }
            }
            return Ok(());
        }
        let sc = &self.ast.scopes[c];
        if let Some(i) = sc.find(name) {
            let old = sc.decls[i].kind;
            if !(old == DeclKind::BlockFunc && kind == DeclKind::BlockFunc && !self.fc.strict && sc.kind != ScopeKind::Module) {
                return self.dup(name, pos);
            }
        }
        if self.extra[c].hoisted.contains(&name) {
            return self.dup(name, pos);
        }
        if self.ast.scopes[c].kind == ScopeKind::Body && self.stack.len() > 1 {
            let f = self.stack[self.stack.len() - 2] as usize;
            if self.ast.scopes[f].find(name).is_some() {
                return self.dup(name, pos);
            }
        }
        self.ast.scopes[c].add(name, kind);
        Ok(())
    }

    /// Declara los nombres ligados por un patron.
    fn declare_pattern(&mut self, n: N, kind: DeclKind) -> PResult<()> {
        self.enter()?;
        let pos = self.ast.pos(n);
        match self.ast.get(n) {
            &Node::Ident(name) => {
                if self.ast.is_paren(n) {
                    return err(pos, "Invalid destructuring assignment target");
                }
                self.check_binding(name, pos)?;
                if name == K_LET && kind.lexical() {
                    return err(pos, "let is disallowed as a lexically bound name");
                }
                if kind == DeclKind::Param && self.ast.scopes[self.cur()].find(name).is_some() {
                    // Marca de duplicado: solo es valida en funciones laxas con parametros simples.
                    self.dup_param = Some(pos);
                }
                self.declare(name, kind, pos)?;
            }
            Node::ArrPat(v) => {
                for i in v.clone() {
                    self.declare_pattern(i, kind)?;
                }
            }
            Node::ObjPat(v, rest) => {
                let rest = *rest;
                for (_, i) in v.clone() {
                    self.declare_pattern(i, kind)?;
                }
                if rest != NIL {
                    if !matches!(self.ast.get(rest), Node::Ident(_)) {
                        return err(self.ast.pos(rest), "`...` must be followed by an identifier in declaration contexts");
                    }
                    self.declare_pattern(rest, kind)?;
                }
            }
            &Node::Default(t, _) | &Node::Rest(t) => self.declare_pattern(t, kind)?,
            Node::Hole | Node::Nil => {}
            _ => return err(pos, "Invalid destructuring assignment target"),
        }
        self.depth -= 1;
        Ok(())
    }

    fn check_binding(&self, name: Name, pos: u32) -> PResult<()> {
        self.check_name(name, pos)?;
        if self.fc.strict && (name == K_EVAL || name == K_ARGUMENTS) {
            return err(pos, "Unexpected eval or arguments in strict mode");
        }
        Ok(())
    }
    /// Comprueba que `name` pueda usarse como identificador aqui.
    fn check_name(&self, name: Name, pos: u32) -> PResult<()> {
        if name < RESERVED {
            return err(pos, format!("Unexpected token '{}'", self.lx.names.text(name)));
        }
        if (self.fc.strict && name < STRICT_RESERVED) || (name == K_YIELD && self.fc.is_gen) {
            return err(pos, "Unexpected strict mode reserved word");
        }
        if name == K_AWAIT {
            if self.fc.is_async || self.lx.module || self.fc.no_await {
                return err(pos, "Unexpected reserved word");
            }
            self.await_ident.set(self.await_ident.get().max(pos + 1));
        }
        if name == K_ARGUMENTS && self.fc.no_args {
            return err(pos, "'arguments' is not allowed in class field initializer or static initialization block");
        }
        Ok(())
    }
    fn ident(&mut self) -> PResult<Name> {
        if self.tok.t != T::Name {
            return self.unexpected();
        }
        let n = self.tok.name;
        self.check_name(n, self.tok.start)?;
        self.next()?;
        Ok(n)
    }
    /// Las etiquetas pueden llamarse `arguments` incluso donde no hay `arguments`.
    fn label_name(&mut self) -> PResult<Name> {
        if self.tok.t == T::Name && self.tok.name == K_ARGUMENTS {
            self.next()?;
            return Ok(K_ARGUMENTS);
        }
        self.ident()
    }
    fn is_ident(&self) -> bool {
        self.tok.t == T::Name && self.check_name(self.tok.name, 0).is_ok()
    }

    // ---- sentencias ----
    /// Prologo de directivas; devuelve si contiene `use strict`.
    fn directives(&mut self, body: &mut Vec<N>) -> PResult<bool> {
        let mut found = false;
        let mut legacy = None;
        while self.tok.t == T::Str {
            let t = self.tok;
            if t.legacy {
                legacy = legacy.or(Some(t.start));
            }
            let s = self.item()?;
            body.push(s);
            let &Node::Expr(e) = self.ast.get(s) else { break };
            if !matches!(self.ast.get(e), Node::Str(_)) || self.ast.is_paren(e) {
                break;
            }
            if t.name == K_USE_STRICT && !t.esc {
                self.fc.strict = true;
                found = true;
                if let Some(p) = legacy {
                    return err(p, "Octal escape sequences are not allowed in strict mode.");
                }
                // El token ya leido se comprueba con las reglas estrictas al consumirlo.
            }
        }
        Ok(found)
    }

    /// StatementListItem o ModuleItem.
    fn item(&mut self) -> PResult<N> {
        if self.tok.t == T::Name && !self.tok.esc {
            let start = self.tok.start;
            let name = self.tok.name;
            let is_let = name == K_LET && self.let_decl()?;
            if (name == K_USING || name == K_AWAIT)
                && self.using_scope()
                && let Some(kind) = self.using_decl(false)?
            {
                self.start_using(kind)?;
                let n = self.var_list(kind, start)?;
                self.semicolon()?;
                return Ok(n);
            }
            match name {
                K_FUNCTION => return self.func_decl(false, start),
                K_ASYNC => {
                    let p = self.peek()?;
                    if p.t == T::Name && p.name == K_FUNCTION && !p.esc && !p.nl {
                        self.next()?;
                        return self.func_decl(true, start);
                    }
                }
                K_CLASS => {
                    let c = self.class(true, false)?;
                    let n = self.node(Node::Class(Box::new(c)), start);
                    return Ok(self.node(Node::Expr(n), start));
                }
                K_CONST => {
                    self.next()?;
                    let n = self.var_list(VarKind::Const, start)?;
                    self.semicolon()?;
                    return Ok(n);
                }
                K_LET if is_let => {
                    self.next()?;
                    let n = self.var_list(VarKind::Let, start)?;
                    self.semicolon()?;
                    return Ok(n);
                }
                K_IMPORT => {
                    let p = self.peek()?;
                    if !matches!(p.t, T::LParen | T::Dot) {
                        return self.import_decl();
                    }
                }
                K_EXPORT => return self.export_decl(),
                _ => {}
            }
        }
        self.statement()
    }

    fn let_decl(&mut self) -> PResult<bool> {
        if self.fc.strict {
            return Ok(true);
        }
        let p = self.peek()?;
        Ok(match p.t {
            T::LBracket | T::LBrace => true,
            T::Name => p.esc || !matches!(p.name, K_IN | K_INSTANCEOF | K_OF) && p.name >= RESERVED || p.name == K_OF,
            _ => false,
        })
    }

    /// `using` no vale en el nivel superior de un script o de `eval` ni suelto en un `case`.
    fn using_scope(&self) -> bool {
        matches!(self.ast.scopes[self.cur()].kind, ScopeKind::Block | ScopeKind::Function | ScopeKind::Arrow | ScopeKind::Body | ScopeKind::Module)
    }

    /// Si aqui empieza `using x` o `await using x`, sin saltos de linea entre ellos. En la
    /// cabecera de un `for`, `using of` es el identificador `using` salvo que declare `of`.
    fn using_decl(&mut self, in_for: bool) -> PResult<Option<VarKind>> {
        let (p, t, e) = (self.lx.pos, self.tok, self.prev_end);
        let mut kind = VarKind::Using;
        if self.kw(K_AWAIT) {
            if !(self.fc.is_async && !self.fc.no_await) {
                return Ok(None);
            }
            self.next()?;
            if self.tok.nl {
                (self.lx.pos, self.tok, self.prev_end) = (p, t, e);
                return Ok(None);
            }
            kind = VarKind::AwaitUsing;
        }
        let mut found = false;
        if self.kw(K_USING) {
            let n = self.peek()?;
            found = n.t == T::Name && !n.nl && (n.esc || n.name >= RESERVED);
            if found && in_for && n.name == K_OF && !n.esc {
                self.next()?;
                self.next()?;
                found = matches!(self.tok.t, T::Assign | T::Semi | T::Comma) || kind == VarKind::AwaitUsing && self.kw(K_OF);
            }
        }
        (self.lx.pos, self.tok, self.prev_end) = (p, t, e);
        Ok(found.then_some(kind))
    }

    /// Consume `using` o `await using`.
    fn start_using(&mut self, kind: VarKind) -> PResult<()> {
        if kind == VarKind::AwaitUsing {
            self.note_await();
            self.ast.module.has_tla |= !self.fc.in_func;
            self.next()?;
        }
        self.next()?;
        Ok(())
    }

    fn func_decl(&mut self, is_async: bool, start: u32) -> PResult<N> {
        self.next()?;
        let is_gen = self.eat(T::Op(BinOp::Mul))?;
        let pos = self.tok.start;
        let name = if self.tok.t == T::LParen && self.default_export { K_DEFAULT } else { self.ident()? };
        let anon = name == K_DEFAULT;
        if !anon {
            self.check_binding(name, pos)?;
        }
        let local = if anon { K_STARDEFAULT } else { name };
        let sk = self.ast.scopes[self.cur()].kind;
        let top = matches!(sk, ScopeKind::Function | ScopeKind::Arrow | ScopeKind::Body | ScopeKind::Script | ScopeKind::Eval);
        let c = self.cur();
        let plain = !is_async && !is_gen;
        if !top && self.ast.scopes[c].find(local).is_some() && !(plain && self.extra[c].plain_funcs.contains(&local)) {
            return self.dup(local, pos);
        }
        self.declare(local, if top { DeclKind::Var } else { DeclKind::BlockFunc }, pos)?;
        if plain {
            self.extra[c].plain_funcs.insert(local);
        }
        let f = self.function(Some(name), FuncKind::Normal, is_async, is_gen, start, None)?;
        self.ast.funcs[f as usize].is_decl = true;
        let n = self.node(Node::FuncDecl(f), start);
        let c = self.cur();
        self.ast.scopes[c].funcs.push(n);
        if !top && sk != ScopeKind::Module && !self.fc.strict && !is_async && !is_gen {
            // Se comprueba a partir del ambito exterior al bloque.
            self.extra_annexb(name, n);
        }
        Ok(n)
    }
    fn extra_annexb(&mut self, name: Name, n: N) {
        let p = self.stack[self.stack.len() - 2] as usize;
        self.extra[p].annexb.push((name, n));
    }

    fn var_list(&mut self, kind: VarKind, start: u32) -> PResult<N> {
        let mut v = Vec::new();
        loop {
            let t = self.binding_target()?;
            let dk = match kind {
                VarKind::Var => DeclKind::Var,
                VarKind::Let => DeclKind::Let,
                VarKind::Const | VarKind::Using | VarKind::AwaitUsing => DeclKind::Const,
            };
            if kind.disposes() && !matches!(self.ast.get(t), Node::Ident(_)) {
                return err(self.ast.pos(t), "Using declarations may not have binding patterns");
            }
            self.declare_pattern(t, dk)?;
            let mut init = NIL;
            if self.eat(T::Assign)? {
                init = self.assign()?;
            } else if !(self.no_in && (self.kw(K_IN) || self.kw(K_OF))) {
                if kind == VarKind::Const {
                    return err(self.tok.start, "Missing initializer in const declaration");
                }
                if kind.disposes() {
                    return err(self.tok.start, "Missing initializer in using declaration");
                }
                if !matches!(self.ast.get(t), Node::Ident(_)) {
                    return err(self.tok.start, "Missing initializer in destructuring declaration");
                }
            }
            if kind == VarKind::Var
                && let &Node::Ident(n) = self.ast.get(t)
            {
                self.reference(n);
            }
            v.push((t, init));
            if !self.eat(T::Comma)? {
                break;
            }
        }
        Ok(self.node(Node::Var(kind, v.into()), start))
    }

    fn binding_target(&mut self) -> PResult<N> {
        self.enter()?;
        let start = self.tok.start;
        let r = match self.tok.t {
            T::LBracket => {
                self.next()?;
                let mut v = Vec::new();
                while self.tok.t != T::RBracket {
                    if self.tok.t == T::Comma {
                        v.push(self.node(Node::Hole, start));
                        self.next()?;
                        continue;
                    }
                    if self.eat(T::Ellipsis)? {
                        let t = self.binding_target()?;
                        v.push(self.node(Node::Rest(t), start));
                        break;
                    }
                    v.push(self.binding_element()?);
                    if self.tok.t != T::RBracket {
                        self.expect(T::Comma)?;
                    }
                }
                self.expect(T::RBracket)?;
                self.node(Node::ArrPat(v.into()), start)
            }
            T::LBrace => {
                self.next()?;
                let mut v = Vec::new();
                let mut rest = NIL;
                while self.tok.t != T::RBrace {
                    if self.eat(T::Ellipsis)? {
                        let p = self.tok.start;
                        let n = self.ident()?;
                        rest = self.node(Node::Ident(n), p);
                        break;
                    }
                    let t = self.tok;
                    let key = self.key()?;
                    let target = if self.eat(T::Colon)? {
                        self.binding_element()?
                    } else {
                        let Key::Name(name) = key else { return self.unexpected() };
                        if t.t != T::Name {
                            return self.unexpected();
                        }
                        self.check_name(name, t.start)?;
                        let id = self.node(Node::Ident(name), t.start);
                        self.default_of(id)?
                    };
                    v.push((key, target));
                    if self.tok.t != T::RBrace {
                        self.expect(T::Comma)?;
                    }
                }
                self.expect(T::RBrace)?;
                self.node(Node::ObjPat(v.into(), rest), start)
            }
            _ => {
                let n = self.ident()?;
                self.node(Node::Ident(n), start)
            }
        };
        self.depth -= 1;
        Ok(r)
    }
    fn default_of(&mut self, t: N) -> PResult<N> {
        let pos = self.ast.pos(t);
        if self.eat(T::Assign)? {
            let old = std::mem::replace(&mut self.no_in, false);
            let d = self.assign()?;
            self.no_in = old;
            return Ok(self.node(Node::Default(t, d), pos));
        }
        Ok(t)
    }
    fn binding_element(&mut self) -> PResult<N> {
        let t = self.binding_target()?;
        self.default_of(t)
    }

    fn block_body(&mut self) -> PResult<Box<[N]>> {
        let mut v = Vec::new();
        while self.tok.t != T::RBrace {
            v.push(self.item()?);
        }
        self.next()?;
        Ok(v.into())
    }
    fn block(&mut self) -> PResult<N> {
        let start = self.tok.start;
        self.expect(T::LBrace)?;
        let s = self.open(ScopeKind::Block);
        let v = self.block_body()?;
        self.close()?;
        Ok(self.node(Node::Block(s, v), start))
    }

    /// Sentencia en posicion donde no se admiten declaraciones.
    fn statement(&mut self) -> PResult<N> {
        self.enter()?;
        let r = self.statement_inner()?;
        self.depth -= 1;
        if let Some(p) = self.cover_err {
            return err(p, "Invalid shorthand property initializer");
        }
        Ok(r)
    }

    fn sub_statement(&mut self, in_if: bool) -> PResult<N> {
        // Anexo B: `if (x) function f(){}` en modo laxo.
        if in_if && !self.fc.strict && self.kw(K_FUNCTION) {
            let start = self.tok.start;
            if self.peek()?.t == T::Op(BinOp::Mul) {
                return err(start, "Generators can only be declared in a block.");
            }
            let s = self.open(ScopeKind::Block);
            let f = self.func_decl(false, start)?;
            self.close()?;
            return Ok(self.node(Node::Block(s, Box::new([f])), start));
        }
        let r = self.statement()?;
        if let Node::Labeled(_, mut b) = *self.ast.get(r) {
            while let &Node::Labeled(_, x) = self.ast.get(b) {
                b = x;
            }
            if matches!(self.ast.get(b), Node::FuncDecl(_)) {
                return err(self.ast.pos(r), "Unexpected token 'function'");
            }
        }
        Ok(r)
    }
    fn loop_body(&mut self) -> PResult<N> {
        self.fc.loops += 1;
        let r = self.sub_statement(false)?;
        self.fc.loops -= 1;
        Ok(r)
    }
    fn paren_expr(&mut self) -> PResult<N> {
        self.expect(T::LParen)?;
        let e = self.expr()?;
        self.expect(T::RParen)?;
        Ok(e)
    }

    fn statement_inner(&mut self) -> PResult<N> {
        let t = self.tok;
        let start = t.start;
        let let_bracket = t.t == T::Name && !t.esc && t.name == K_LET && self.peek()?.t == T::LBracket;
        match t.t {
            T::LBrace => return self.block(),
            T::Semi => {
                self.next()?;
                return Ok(self.node(Node::Empty, start));
            }
            T::Name if !t.esc => match t.name {
                K_VAR => {
                    self.next()?;
                    let n = self.var_list(VarKind::Var, start)?;
                    self.semicolon()?;
                    return Ok(n);
                }
                K_IF => {
                    // Las cadenas else-if se procesan en bucle para no recurrir.
                    let mut chain = Vec::new();
                    let mut last = NIL;
                    loop {
                        let pos = self.tok.start;
                        self.next()?;
                        let c = self.paren_expr()?;
                        let a = self.sub_statement(true)?;
                        chain.push((c, a, pos));
                        if !self.eat_kw(K_ELSE)? {
                            break;
                        }
                        if !self.kw(K_IF) {
                            last = self.sub_statement(true)?;
                            break;
                        }
                    }
                    for (c, a, pos) in chain.into_iter().rev() {
                        last = self.node(Node::If(c, a, last), pos);
                    }
                    return Ok(last);
                }
                K_FOR => return self.for_statement(),
                K_WHILE => {
                    self.next()?;
                    let c = self.paren_expr()?;
                    let b = self.loop_body()?;
                    return Ok(self.node(Node::While(c, b), start));
                }
                K_DO => {
                    self.next()?;
                    let b = self.loop_body()?;
                    self.expect_kw(K_WHILE)?;
                    let c = self.paren_expr()?;
                    self.eat(T::Semi)?;
                    return Ok(self.node(Node::DoWhile(c, b), start));
                }
                K_RETURN => {
                    if !self.fc.in_func {
                        return err(start, "Illegal return statement");
                    }
                    self.next()?;
                    let mut e = NIL;
                    if !matches!(self.tok.t, T::Semi | T::RBrace | T::Eof) && !self.tok.nl {
                        e = self.expr()?;
                    }
                    self.semicolon()?;
                    return Ok(self.node(Node::Return(e), start));
                }
                K_BREAK | K_CONTINUE => {
                    let is_break = t.name == K_BREAK;
                    self.next()?;
                    let mut label = None;
                    if self.tok.t == T::Name && !self.tok.nl {
                        let pos = self.tok.start;
                        let n = self.label_name()?;
                        match self.fc.labels.iter().rev().find(|l| l.0 == n) {
                            None => return err(pos, format!("Undefined label '{}'", self.lx.names.text(n))),
                            Some((_, false)) if !is_break => {
                                let n = self.lx.names.text(n);
                                return err(pos, format!("Illegal continue statement: '{n}' does not denote an iteration statement"));
                            }
                            _ => label = Some(n),
                        }
                    } else if self.fc.loops == 0 && !(is_break && self.fc.switches > 0) {
                        return err(start, if is_break { "Illegal break statement" } else { "Illegal continue statement: no surrounding iteration statement" });
                    }
                    self.semicolon()?;
                    let n = if is_break { Node::Break(label) } else { Node::Continue(label) };
                    return Ok(self.node(n, start));
                }
                K_THROW => {
                    self.next()?;
                    if self.tok.nl {
                        return err(start, "Illegal newline after throw");
                    }
                    let e = self.expr()?;
                    self.semicolon()?;
                    return Ok(self.node(Node::Throw(e), start));
                }
                K_TRY => return self.try_statement(),
                K_SWITCH => return self.switch_statement(),
                K_WITH => {
                    if self.fc.strict {
                        return err(start, "Strict mode code may not include a with statement");
                    }
                    self.next()?;
                    let o = self.paren_expr()?;
                    self.no_lazy()?;
                    let s = self.open(ScopeKind::With);
                    self.ast.scopes[s as usize].add(K_WITHOBJ, DeclKind::Implicit);
                    self.ast.scopes[s as usize].decls[0].captured = true;
                    let b = self.sub_statement(false)?;
                    self.close()?;
                    return Ok(self.node(Node::With(s, o, b), start));
                }
                K_DEBUGGER => {
                    self.next()?;
                    self.semicolon()?;
                    return Ok(self.node(Node::Empty, start));
                }
                K_FUNCTION | K_CLASS => return self.unexpected(),
                K_LET if let_bracket => {
                    return err(start, "Lexical declaration cannot appear in a single-statement context");
                }
                K_ASYNC => {
                    let p = self.peek()?;
                    if p.t == T::Name && p.name == K_FUNCTION && !p.nl {
                        return err(start, "Async functions can only be declared at the top level or inside a block.");
                    }
                }
                _ => {}
            },
            _ => {}
        }
        if t.t == T::Name && (self.is_ident() || t.name == K_ARGUMENTS) && self.peek()?.t == T::Colon {
            self.next()?;
            self.next()?;
            if self.fc.labels.iter().any(|l| l.0 == t.name) {
                return err(start, format!("Label '{}' has already been declared", self.lx.names.text(t.name)));
            }
            // Es etiqueta de bucle si tras todas las etiquetas hay un bucle.
            let is_loop = self.label_targets_loop()?;
            self.fc.labels.push((t.name, is_loop));
            let b = if self.kw(K_FUNCTION) && !self.fc.strict {
                if self.peek()?.t == T::Op(BinOp::Mul) {
                    return self.unexpected();
                }
                let p = self.tok.start;
                self.func_decl(false, p)?
            } else {
                self.statement()?
            };
            self.fc.labels.pop();
            return Ok(self.node(Node::Labeled(t.name, b), start));
        }
        let e = self.expr()?;
        self.semicolon()?;
        Ok(self.node(Node::Expr(e), start))
    }

    fn label_targets_loop(&mut self) -> PResult<bool> {
        let (p, t, e) = (self.lx.pos, self.tok, self.prev_end);
        while self.tok.t == T::Name && self.tok.name >= RESERVED && self.peek()?.t == T::Colon {
            self.next()?;
            self.next()?;
        }
        let r = self.kw(K_FOR) || self.kw(K_WHILE) || self.kw(K_DO);
        (self.lx.pos, self.tok, self.prev_end) = (p, t, e);
        Ok(r)
    }

    fn try_statement(&mut self) -> PResult<N> {
        let start = self.tok.start;
        self.next()?;
        let b = self.block()?;
        let (mut param, mut body, mut fin, mut scope) = (NIL, NIL, NIL, 0);
        if self.eat_kw(K_CATCH)? {
            scope = self.open(ScopeKind::Catch);
            if self.eat(T::LParen)? {
                param = self.binding_target()?;
                let simple = matches!(self.ast.get(param), Node::Ident(_));
                self.declare_pattern(param, if simple { DeclKind::Catch } else { DeclKind::Let })?;
                self.expect(T::RParen)?;
            }
            body = self.block()?;
            if let &Node::Block(s, _) = self.ast.get(body) {
                for d in &self.ast.scopes[s as usize].decls {
                    if self.ast.scopes[scope as usize].find(d.name).is_some() {
                        return self.dup(d.name, self.ast.pos(body));
                    }
                }
            }
            self.close()?;
        }
        if self.eat_kw(K_FINALLY)? {
            fin = self.block()?;
        }
        if body == NIL && fin == NIL {
            return err(self.tok.start, "Missing catch or finally after try");
        }
        Ok(self.node(Node::Try(Box::new((b, param, body, fin, scope))), start))
    }

    fn switch_statement(&mut self) -> PResult<N> {
        let start = self.tok.start;
        self.next()?;
        let d = self.paren_expr()?;
        self.expect(T::LBrace)?;
        let s = self.open(ScopeKind::Switch);
        self.fc.switches += 1;
        let mut cases = Vec::new();
        let mut has_default = false;
        while self.tok.t != T::RBrace {
            let mut test = NIL;
            if self.eat_kw(K_CASE)? {
                test = self.expr()?;
            } else {
                let p = self.tok.start;
                self.expect_kw(K_DEFAULT)?;
                if has_default {
                    return err(p, "More than one default clause in switch statement");
                }
                has_default = true;
            }
            self.expect(T::Colon)?;
            let mut body = Vec::new();
            while self.tok.t != T::RBrace && !self.kw(K_CASE) && !self.kw(K_DEFAULT) {
                body.push(self.item()?);
            }
            cases.push(Case { test, body: body.into() });
        }
        self.next()?;
        self.fc.switches -= 1;
        self.close()?;
        Ok(self.node(Node::Switch(d, cases.into(), s), start))
    }

    fn for_statement(&mut self) -> PResult<N> {
        let start = self.tok.start;
        self.next()?;
        let mut is_await = false;
        if self.kw(K_AWAIT) {
            if !self.fc.is_async {
                return self.unexpected();
            }
            self.note_await();
            self.ast.module.has_tla |= !self.fc.in_func;
            self.next()?;
            is_await = true;
        }
        self.expect(T::LParen)?;
        let s = self.open(ScopeKind::Block);
        let mut init = NIL;
        let istart = self.tok.start;
        let mut decl = None;
        let mut async_of = false;
        let mut let_start = false;
        if self.tok.t != T::Semi {
            self.no_in = true;
            decl = if self.kw(K_VAR) {
                Some(VarKind::Var)
            } else if self.kw(K_CONST) {
                Some(VarKind::Const)
            } else if self.kw(K_LET) && {
                let p = self.peek()?;
                matches!(p.t, T::LBracket | T::LBrace) || p.t == T::Name && !(p.name == K_IN || p.name == K_OF && !self.let_of()?)
            } {
                Some(VarKind::Let)
            } else {
                self.using_decl(true)?
            };
            if let Some(k) = decl {
                if k.disposes() {
                    self.start_using(k)?;
                } else {
                    self.next()?;
                }
                init = self.var_list(k, istart)?;
            } else {
                let_start = self.kw(K_LET);
                async_of = self.kw(K_ASYNC) && {
                    let p = self.peek()?;
                    p.t == T::Name && p.name == K_OF && !p.esc
                };
                init = self.expr()?;
            }
            self.no_in = false;
        }
        let is_of = self.kw(K_OF);
        if (is_of || self.kw(K_IN)) && init != NIL {
            if is_await && !is_of {
                return self.unexpected();
            }
            if !is_of && decl.is_some_and(VarKind::disposes) {
                return err(istart, "Using declarations are not allowed in for-in loops");
            }
            if is_of && (let_start || async_of && !is_await) {
                return err(istart, "The left-hand side of a for-of loop may not be 'async' or 'let'.");
            }
            if decl.is_some() {
                let Node::Var(k, v) = self.ast.get(init) else { return self.unexpected() };
                if v.len() != 1 {
                    return err(istart, "Invalid left-hand side in for-loop: Must have a single binding.");
                }
                if v[0].1 != NIL {
                    let annexb = !is_of && *k == VarKind::Var && !self.fc.strict && matches!(self.ast.get(v[0].0), Node::Ident(_));
                    if !annexb {
                        return err(istart, "for-in/of loop variable declaration may not have an initializer.");
                    }
                }
            } else {
                init = self.to_target(init)?;
            }
            self.next()?;
            let r = if is_of { self.assign()? } else { self.expr()? };
            self.expect(T::RParen)?;
            let b = self.loop_body()?;
            self.close()?;
            let n = if is_of { Node::ForOf(s, init, r, b, is_await) } else { Node::ForIn(s, init, r, b) };
            return Ok(self.node(n, start));
        }
        if is_await {
            return self.unexpected();
        }
        self.expect(T::Semi)?;
        let test = if self.tok.t == T::Semi { NIL } else { self.expr()? };
        self.expect(T::Semi)?;
        let upd = if self.tok.t == T::RParen { NIL } else { self.expr()? };
        self.expect(T::RParen)?;
        let b = self.loop_body()?;
        self.close()?;
        Ok(self.node(Node::For(s, Box::new([init, test, upd, b])), start))
    }
    /// `for (let of ...`: es declaracion si tras `of` viene `=`, `;`, `,`, `of` o `in`.
    fn let_of(&mut self) -> PResult<bool> {
        let (p, t, e) = (self.lx.pos, self.tok, self.prev_end);
        self.next()?;
        self.next()?;
        let r = matches!(self.tok.t, T::Assign | T::Semi | T::Comma) || self.kw(K_OF) || self.kw(K_IN);
        (self.lx.pos, self.tok, self.prev_end) = (p, t, e);
        Ok(r)
    }

    // ---- modulos ----
    fn module_name(&mut self) -> PResult<Name> {
        if self.tok.t == T::Str {
            let n = self.tok.name;
            let s = &self.lx.names.list[n as usize];
            if char::decode_utf16(s.iter().copied()).any(|c| c.is_err()) {
                return err(self.tok.start, "Invalid module export name: contains unpaired surrogate character");
            }
            self.next()?;
            return Ok(n);
        }
        if self.tok.t != T::Name {
            return self.unexpected();
        }
        let n = self.tok.name;
        self.next()?;
        Ok(n)
    }
    /// Cadena con el especificador de un modulo y sus atributos; devuelve el indice de la peticion.
    fn request(&mut self) -> PResult<u32> {
        if self.tok.t != T::Str {
            return self.unexpected();
        }
        let (name, pos) = (self.tok.name, self.tok.start);
        self.next()?;
        let mut kind = None;
        if self.eat_kw(K_WITH)? {
            self.expect(T::LBrace)?;
            while self.tok.t != T::RBrace {
                let at = self.tok.start;
                let key = self.module_name()?;
                let text = self.lx.names.text(key);
                if text != "type" {
                    return err(at, format!("Import attribute '{text}' is not supported"));
                }
                self.expect(T::Colon)?;
                if self.tok.t != T::Str {
                    return self.unexpected();
                }
                if kind.replace(self.tok.name).is_some() {
                    return err(at, "Import attributes has a duplicate key 'type'");
                }
                self.next()?;
                if self.tok.t != T::RBrace {
                    self.expect(T::Comma)?;
                }
            }
            self.next()?;
        }
        let key = (name as u64) << 32 | kind.map_or(0, |k| k as u64 + 1);
        let list = &mut self.ast.module.requests;
        Ok(*self.requests.entry(key).or_insert_with(|| {
            list.push((name, kind, pos));
            list.len() as u32 - 1
        }))
    }
    fn import_decl(&mut self) -> PResult<N> {
        let start = self.tok.start;
        if !self.lx.module || self.stack.len() != 1 {
            return err(start, "Cannot use import statement outside a module");
        }
        self.next()?;
        // Nombre importado (None: espacio de nombres), local y posicion.
        let mut names: Vec<(Option<Name>, Name, u32)> = Vec::new();
        if self.tok.t != T::Str {
            let mut more = true;
            if self.tok.t == T::Name {
                let p = self.tok.start;
                let n = self.ident()?;
                names.push((Some(K_DEFAULT), n, p));
                more = self.eat(T::Comma)?;
            }
            if more && self.eat(T::Op(BinOp::Mul))? {
                self.expect_kw(K_AS)?;
                let p = self.tok.start;
                let n = self.ident()?;
                names.push((None, n, p));
            } else if more {
                self.expect(T::LBrace)?;
                while self.tok.t != T::RBrace {
                    let t = self.tok;
                    let n = self.module_name()?;
                    let mut local = n;
                    let mut p = t.start;
                    if self.eat_kw(K_AS)? {
                        p = self.tok.start;
                        local = self.ident()?;
                    } else if t.t == T::Str {
                        return self.unexpected();
                    } else {
                        self.check_name(n, t.start)?;
                    }
                    names.push((Some(n), local, p));
                    if self.tok.t != T::RBrace {
                        self.expect(T::Comma)?;
                    }
                }
                self.next()?;
            }
            self.expect_kw(K_FROM)?;
        }
        let request = self.request()?;
        self.semicolon()?;
        for (name, local, pos) in names {
            self.check_binding(local, pos)?;
            self.declare(local, DeclKind::Import, pos)?;
            self.ast.module.imports.push(ModuleEntry { request, name, local, pos });
        }
        Ok(self.node(Node::Empty, start))
    }
    fn export_decl(&mut self) -> PResult<N> {
        let start = self.tok.start;
        if !self.lx.module || self.stack.len() != 1 {
            return err(start, "Unexpected token 'export'");
        }
        self.next()?;
        if self.eat(T::Op(BinOp::Mul))? {
            let e = if self.eat_kw(K_AS)? { Some(self.module_name()?) } else { None };
            self.expect_kw(K_FROM)?;
            let request = self.request()?;
            self.semicolon()?;
            match e {
                Some(local) => {
                    self.ast.exports.push((local, None));
                    self.ast.module.indirect.push(ModuleEntry { request, name: None, local, pos: start });
                }
                None => self.ast.module.stars.push(request),
            }
            return Ok(self.node(Node::Empty, start));
        }
        if self.eat(T::LBrace)? {
            let mut v = Vec::new();
            let mut bad = None;
            while self.tok.t != T::RBrace {
                let t = self.tok;
                let local = self.module_name()?;
                if t.t == T::Str || self.check_name(local, t.start).is_err() {
                    bad = bad.or(Some(t.start));
                }
                let export = if self.eat_kw(K_AS)? { self.module_name()? } else { local };
                v.push((local, export, t.start));
                if self.tok.t != T::RBrace {
                    self.expect(T::Comma)?;
                }
            }
            self.next()?;
            if self.eat_kw(K_FROM)? {
                let request = self.request()?;
                self.ast.exports.extend(v.iter().map(|&(_, export, _)| (export, None)));
                self.ast.module.indirect.extend(v.into_iter().map(|(name, local, pos)| ModuleEntry { request, name: Some(name), local, pos }));
            } else {
                if let Some(p) = bad {
                    return err(p, "Unexpected token in export list");
                }
                self.ast.exports.extend(v.into_iter().map(|(local, export, _)| (export, Some(local))));
            }
            self.semicolon()?;
            return Ok(self.node(Node::Empty, start));
        }
        if self.eat_kw(K_DEFAULT)? {
            let p = self.tok.start;
            let is_async_fn = self.kw(K_ASYNC) && {
                let p = self.peek()?;
                p.t == T::Name && p.name == K_FUNCTION && !p.nl
            };
            if is_async_fn {
                self.next()?;
            }
            let mut local = K_STARDEFAULT;
            let n = if self.kw(K_FUNCTION) {
                self.default_export = true;
                let n = self.func_decl(is_async_fn, p)?;
                self.default_export = false;
                if let &Node::FuncDecl(f) = self.ast.get(n)
                    && let Some(x) = self.ast.funcs[f as usize].name
                    && x != K_DEFAULT
                {
                    local = x;
                }
                n
            } else if self.kw(K_CLASS) {
                let c = self.class(true, true)?;
                if let Some(x) = c.name {
                    local = x;
                }
                let anon = c.name.is_none();
                let n = self.node(Node::Class(Box::new(c)), p);
                if anon {
                    self.declare(K_STARDEFAULT, DeclKind::Const, p)?;
                    self.node(Node::ExportDefault(n), p)
                } else {
                    self.node(Node::Expr(n), p)
                }
            } else {
                let e = self.assign()?;
                self.semicolon()?;
                self.declare(K_STARDEFAULT, DeclKind::Const, p)?;
                self.node(Node::ExportDefault(e), p)
            };
            self.ast.exports.push((K_DEFAULT, Some(local)));
            return Ok(n);
        }
        let n = if self.kw(K_VAR) {
            self.statement()?
        } else if self.kw(K_LET) || self.kw(K_CONST) || self.kw(K_FUNCTION) || self.kw(K_CLASS) || self.kw(K_ASYNC) {
            self.item()?
        } else {
            return self.unexpected();
        };
        let mut names = Vec::new();
        match self.ast.get(n) {
            Node::Var(_, v) => {
                for (t, _) in v.clone() {
                    self.bound_names(t, &mut names);
                }
            }
            &Node::FuncDecl(f) => names.extend(self.ast.funcs[f as usize].name),
            &Node::Expr(c) => match self.ast.get(c) {
                Node::Class(c) => names.extend(c.name),
                _ => return err(start, "Unexpected token 'export'"),
            },
            _ => return err(start, "Unexpected token 'export'"),
        }
        for x in names {
            self.ast.exports.push((x, Some(x)));
        }
        Ok(n)
    }
    fn bound_names(&self, n: N, out: &mut Vec<Name>) {
        match self.ast.get(n) {
            &Node::Ident(x) => out.push(x),
            Node::ArrPat(v) => v.iter().for_each(|&i| self.bound_names(i, out)),
            Node::ObjPat(v, r) => {
                v.iter().for_each(|&(_, i)| self.bound_names(i, out));
                self.bound_names(*r, out);
            }
            &Node::Default(t, _) | &Node::Rest(t) => self.bound_names(t, out),
            _ => {}
        }
    }
    fn check_exports(&mut self) -> PResult<()> {
        let mut seen = IdSet::default();
        let imports: crate::value::IdMap<Name, ModuleEntry> = self.ast.module.imports.iter().map(|e| (e.local, *e)).collect();
        for (i, (export, local)) in self.ast.exports.clone().into_iter().enumerate() {
            if !seen.insert(export) {
                return err(0, format!("Duplicate export of '{}'", self.lx.names.text(export)));
            }
            if let Some(l) = local {
                let c = self.cur();
                if let Some(&ModuleEntry { request, name, pos, .. }) = imports.get(&l) {
                    // Exportar lo importado equivale a reexportarlo.
                    self.ast.module.indirect.push(ModuleEntry { request, name, local: export, pos });
                    self.ast.exports[i].1 = None;
                    continue;
                }
                match self.ast.scopes[c].find(l) {
                    None => return err(0, format!("Export '{}' is not defined in module", self.lx.names.text(l))),
                    Some(i) => self.ast.scopes[c].decls[i].captured = true,
                }
            }
        }
        Ok(())
    }

    // ---- funciones ----
    /// Parametros y cuerpo; el token actual es `(`.
    fn function(&mut self, name: Option<Name>, kind: FuncKind, is_async: bool, is_gen: bool, start: u32, brace: Option<u32>) -> PResult<FuncId> {
        let method = !matches!(kind, FuncKind::Normal);
        let fc = FnCtx {
            is_async,
            is_gen,
            strict: self.fc.strict,
            in_func: true,
            super_prop: method,
            super_call: kind == FuncKind::DerivedCtor,
            new_target: true,
            no_args: false,
            no_await: false,
            labels: Vec::new(),
            loops: 0,
            switches: 0,
        };
        let old = std::mem::replace(&mut self.fc, fc);
        let old_in = std::mem::replace(&mut self.no_in, false);
        let scope = self.open(ScopeKind::Function);
        if kind == FuncKind::DerivedCtor {
            // El retorno implicito lee `this`.
            self.reference(K_THIS);
        }
        let lparen = self.tok.start;
        self.expect(T::LParen)?;
        let mut params = Vec::new();
        let await_mark = std::mem::replace(&mut self.await_pos, u32::MAX);
        while self.tok.t != T::RParen {
            let p = self.tok.start;
            if self.eat(T::Ellipsis)? {
                let t = self.binding_target()?;
                params.push(self.node(Node::Rest(t), p));
                break;
            }
            params.push(self.binding_element()?);
            if self.tok.t != T::RParen {
                self.expect(T::Comma)?;
            }
        }
        if self.await_pos != u32::MAX {
            return err(self.await_pos, "Yield or await expression not allowed in formal parameter");
        }
        self.await_pos = await_mark;
        self.expect(T::RParen)?;
        let f = self.function_rest(scope, params, name, kind, (start, lparen), brace)?;
        // Lo mismo con el cuerpo de una funcion: `(f = async function () { await x }) => 0`.
        self.await_pos = await_mark;
        self.fc = old;
        self.no_in = old_in;
        // La posicion del token actual ya se leyo con el contexto interior; no influye en el lexico.
        Ok(f)
    }

    /// Declara los parametros, analiza el cuerpo y cierra el ambito.
    fn function_rest(
        &mut self,
        scope: ScopeId,
        params: Vec<N>,
        name: Option<Name>,
        kind: FuncKind,
        (start, read_at): (u32, u32),
        brace: Option<u32>,
    ) -> PResult<FuncId> {
        // Posicion de partida por si el cuerpo se descarta.
        let marks = (self.ast.nodes.len(), self.ast.funcs.len(), self.annexb_log.len(), self.spread_log.len());
        let eager = !self.lazy || start == self.called_at || start == self.root_at || self.no_in && kind == FuncKind::Arrow;
        self.fn_depth += 1;
        if self.fn_depth > MAX_FN_DEPTH {
            return err(start, "Too many nested functions");
        }
        self.dup_param = None;
        let simple = params.iter().all(|&p| matches!(self.ast.get(p), Node::Ident(_)));
        for &p in &params {
            self.declare_pattern(p, DeclKind::Param)?;
        }
        let dup = self.dup_param;
        if let Some(p) = dup
            && (!simple || kind != FuncKind::Normal || self.fc.strict)
        {
            return err(p, "Duplicate parameter name not allowed in this context");
        }
        let has_exprs = !simple && params.iter().any(|&p| self.has_exprs(p));
        let mut body_scope = scope;
        let mut body = Vec::new();
        let mut expr_body = false;
        let was_strict = self.fc.strict;
        if kind == FuncKind::Arrow && self.tok.t != T::LBrace {
            expr_body = true;
            body.push(self.assign()?);
        } else {
            if brace.is_some_and(|b| b != self.tok.start) {
                return self.unexpected();
            }
            // En las flechas `in` vuelve a permitirse dentro del cuerpo.
            let old_in = std::mem::replace(&mut self.no_in, false);
            self.expect(T::LBrace)?;
            if has_exprs {
                body_scope = self.open(ScopeKind::Body);
            }
            if self.directives(&mut body)? && !simple {
                return err(start, "Illegal 'use strict' directive in function with non-simple parameter list");
            }
            if self.fc.strict && !was_strict {
                if let Some(p) = dup {
                    return err(p, "Duplicate parameter name not allowed in this context");
                }
                for i in 0..self.ast.scopes[scope as usize].decls.len() {
                    let d = self.ast.scopes[scope as usize].decls[i];
                    if d.kind == DeclKind::Param {
                        self.check_binding(d.name, start)?;
                    }
                }
                if let Some(n) = name
                    && kind == FuncKind::Normal
                {
                    self.check_binding(n, start)?;
                }
                self.ast.scopes[scope as usize].strict = true;
                self.ast.scopes[body_scope as usize].strict = true;
            }
            while self.tok.t != T::RBrace {
                body.push(self.item()?);
            }
            self.no_in = old_in;
            let end = self.tok.end;
            if body_scope != scope {
                self.close()?;
            }
            // El token siguiente se lee ya fuera de la funcion.
            self.next()?;
            self.prev_end = end;
        }
        let end = self.prev_end;
        let length = params.iter().position(|&p| matches!(self.ast.get(p), Node::Default(..) | Node::Rest(_))).unwrap_or(params.len()) as u32;
        let strict = self.fc.strict;
        let mut free = Vec::new();
        self.close_free(Some(&mut free))?;
        self.fn_depth -= 1;
        let mut lazy = None;
        if !eager && end - start >= LAZY_FUNC && matches!(kind, FuncKind::Normal | FuncKind::Arrow | FuncKind::Method | FuncKind::Accessor) {
            // Solo se conservan los nombres libres: el cuerpo se volvera a leer si hace falta.
            lazy = Some(Box::new(LazyFunc { free, pos: read_at }));
            body = Vec::new();
            self.ast.nodes.truncate(marks.0);
            self.ast.pos.truncate(marks.0);
            self.ast.funcs.truncate(marks.1);
            self.ast.scopes.truncate(scope as usize);
            self.extra.truncate(scope as usize);
            for n in self.annexb_log.drain(marks.2..) {
                self.annexb.remove(&n);
            }
            for n in self.spread_log.drain(marks.3..) {
                self.spread_comma.remove(&n);
            }
        }
        self.ast.funcs.push(Func {
            lazy,
            name,
            kind,
            is_async: self.fc.is_async,
            is_gen: self.fc.is_gen,
            strict,
            is_decl: false,
            params: params.into(),
            simple,
            body: body.into(),
            expr_body,
            scope,
            body_scope,
            start,
            end,
            length,
        });
        Ok(self.ast.funcs.len() as u32 - 1)
    }
    fn has_exprs(&self, n: N) -> bool {
        match self.ast.get(n) {
            Node::Default(..) => true,
            Node::ArrPat(v) => v.iter().any(|&i| self.has_exprs(i)),
            Node::ObjPat(v, _) => v.iter().any(|&(k, i)| matches!(k, Key::Computed(_)) || self.has_exprs(i)),
            &Node::Rest(t) => self.has_exprs(t),
            _ => false,
        }
    }

    fn arrow(&mut self, params: Vec<N>, mark: usize, is_async: bool, start: u32) -> PResult<N> {
        if self.await_pos != u32::MAX && self.await_pos >= start {
            return err(self.await_pos, "Yield or await expression not allowed in formal parameter");
        }
        if is_async && self.await_ident.get() > start {
            return err(start, "Unexpected reserved word in async arrow function parameters");
        }
        let c = self.cur();
        let mark = mark.min(self.extra[c].refs.len());
        let moved = self.extra[c].refs.split_off(mark);
        self.expect(T::Arrow)?;
        let scope = self.open(ScopeKind::Arrow);
        self.extra[scope as usize].refs = moved;
        if self.eval_pos > start {
            // El `eval` de los parametros se leyo antes de saber que habia una flecha.
            self.ast.scopes[scope as usize].has_eval = true;
            if !self.fc.strict {
                self.mark_sloppy_eval();
            }
        }
        let mut fc = self.fc.clone();
        fc.is_async = is_async;
        fc.is_gen = false;
        fc.in_func = true;
        fc.labels.clear();
        fc.loops = 0;
        fc.switches = 0;
        fc.no_await = false;
        let old = std::mem::replace(&mut self.fc, fc);
        // Las flechas no reinician `in`: la expresion del cuerpo hereda la restriccion.
        // Un `await` o `yield` del cuerpo no esta en los parametros de una flecha que la contenga:
        // `(r = async e => await e) => 0` vale.
        let outer = self.await_pos;
        let f = self.function_rest(scope, params, None, FuncKind::Arrow, (start, start), None)?;
        self.await_pos = outer;
        self.fc = old;
        Ok(self.node(Node::Func(f), start))
    }

    fn class(&mut self, is_decl: bool, optional_name: bool) -> PResult<Class> {
        let start = self.tok.start;
        self.next()?;
        let old_strict = std::mem::replace(&mut self.fc.strict, true);
        let mut name = None;
        if self.tok.t == T::Name && !self.kw(K_EXTENDS) {
            let p = self.tok.start;
            let n = self.ident()?;
            self.check_binding(n, p)?;
            name = Some(n);
            if is_decl {
                self.declare(n, DeclKind::Class, p)?;
            }
        } else if is_decl && !optional_name {
            return self.unexpected();
        }
        let scope = self.open(ScopeKind::Class);
        if let Some(n) = name {
            self.declare(n, DeclKind::Const, start)?;
        }
        // `class extends class extends ...` no pasa por ningun otro punto que cuente el anidamiento.
        let heritage = if self.eat_kw(K_EXTENDS)? {
            self.enter()?;
            let h = self.lhs_expr()?;
            self.depth -= 1;
            h
        } else {
            NIL
        };
        // Los nombres privados de la herencia pertenecen a la clase exterior.
        let refs = std::mem::take(&mut self.extra[scope as usize].refs);
        let (private, rest): (Vec<u32>, Vec<u32>) = refs.into_iter().partition(|&r| self.lx.names.list[(r >> 1) as usize].first() == Some(&35));
        self.extra[scope as usize].refs = rest;
        let outer = self.stack[self.stack.len() - 2] as usize;
        self.extra[outer].refs.extend(private);
        self.expect(T::LBrace)?;
        let mut members: Vec<Member> = Vec::new();
        let mut ctor = NO_FUNC;
        let mut inits: [Option<(ScopeId, Vec<N>)>; 2] = [None, None];
        while self.tok.t != T::RBrace {
            if self.eat(T::Semi)? {
                continue;
            }
            self.member(&mut members, &mut ctor, &mut inits, heritage != NIL)?;
        }
        let end = self.tok.end;
        self.fc.strict = old_strict;
        self.next()?;
        self.fc.strict = true;
        let mut funcs = [NO_FUNC; 2];
        for (i, x) in inits.into_iter().enumerate() {
            let Some((s, body)) = x else { continue };
            self.stack.push(s);
            self.close()?;
            self.ast.funcs.push(Func {
                name: None,
                kind: FuncKind::ClassInit,
                is_async: false,
                is_gen: false,
                strict: true,
                is_decl: false,
                params: Box::new([]),
                simple: true,
                body: body.into(),
                expr_body: false,
                scope: s,
                body_scope: s,
                start,
                end,
                length: 0,
                lazy: None,
            });
            funcs[i] = self.ast.funcs.len() as u32 - 1;
        }
        self.close()?;
        self.fc.strict = old_strict;
        Ok(Class { name, heritage, ctor, members: members.into(), inst_init: funcs[0], static_init: funcs[1], scope, start, end })
    }

    fn member(&mut self, members: &mut Vec<Member>, ctor: &mut FuncId, inits: &mut [Option<(ScopeId, Vec<N>)>; 2], derived: bool) -> PResult<()> {
        let mut start = self.tok.start;
        let ends = |t: T| matches!(t, T::LParen | T::Assign | T::Semi | T::RBrace);
        let mut is_static = false;
        if self.kw(K_STATIC) {
            let p = self.peek()?;
            if p.t == T::LBrace {
                self.next()?;
                let f = self.static_block(start)?;
                let n = self.node(Node::StaticBlock(f), start);
                self.init_scope(&mut inits[1])?;
                self.reference(K_THIS);
                self.reference(K_HOME);
                if let Some((_, v)) = &mut inits[1] {
                    v.push(n);
                }
                self.stack.pop();
                return Ok(());
            }
            if !ends(p.t) {
                is_static = true;
                self.next()?;
                start = self.tok.start;
            }
        }
        let (mut kind, mut is_async, mut is_gen) = (MemberKind::Method, false, false);
        if self.tok.t == T::Name && !self.tok.esc && matches!(self.tok.name, K_GET | K_SET | K_ASYNC) {
            let p = self.peek()?;
            if !ends(p.t) {
                match self.tok.name {
                    K_ASYNC if !p.nl => {
                        is_async = true;
                        self.next()?;
                    }
                    K_GET if p.t != T::Op(BinOp::Mul) => {
                        kind = MemberKind::Get;
                        self.next()?;
                    }
                    K_SET if p.t != T::Op(BinOp::Mul) => {
                        kind = MemberKind::Set;
                        self.next()?;
                    }
                    _ => {}
                }
            }
        }
        if kind == MemberKind::Method && self.eat(T::Op(BinOp::Mul))? {
            is_gen = true;
        }
        let kt = self.tok;
        let key = self.key_or_private()?;
        let plain = kind == MemberKind::Method && !is_async && !is_gen;
        let is_name = |n: Name| matches!(key, Key::Name(x) if x == n);
        if self.tok.t == T::LParen {
            let is_ctor = !is_static && is_name(K_CONSTRUCTOR);
            if is_ctor && (!plain || *ctor != NO_FUNC) {
                return err(
                    kt.start,
                    if plain { "A class may only have one constructor" } else { "Class constructor may not be an accessor, generator or async" },
                );
            }
            if is_static && is_name(K_PROTOTYPE) {
                return err(kt.start, "Classes may not have a static property named 'prototype'");
            }
            if let Key::Private(n) = key {
                let dk = match kind {
                    MemberKind::Get => DeclKind::PrivGet,
                    MemberKind::Set => DeclKind::PrivSet,
                    _ => DeclKind::PrivMethod,
                };
                self.declare_private(n, dk, is_static, kt.start)?;
            }
            let fk = if is_ctor {
                if derived { FuncKind::DerivedCtor } else { FuncKind::BaseCtor }
            } else if plain || is_async || is_gen {
                FuncKind::Method
            } else {
                FuncKind::Accessor
            };
            let name = if let Key::Name(n) | Key::Private(n) = key { Some(n) } else { None };
            let f = self.function(name, fk, is_async, is_gen, start, None)?;
            self.check_accessor(f, kind == MemberKind::Get, kind == MemberKind::Set)?;
            if is_ctor {
                *ctor = f;
            } else {
                members.push(Member { kind, is_static, key, func: f, key_var: 0 });
            }
            return Ok(());
        }
        if !plain {
            return self.unexpected();
        }
        if is_name(K_CONSTRUCTOR) || is_static && is_name(K_PROTOTYPE) {
            return err(kt.start, "Classes may not have a field named 'constructor'");
        }
        let mut key_var = 0;
        let mut fkey = key;
        match key {
            Key::Private(n) => self.declare_private(n, DeclKind::PrivField, is_static, kt.start)?,
            Key::Computed(_) => {
                key_var = self.lx.names.intern_str(&format!("%key{}", self.key_vars));
                self.key_vars += 1;
                let c = self.cur();
                let i = self.ast.scopes[c].add(key_var, DeclKind::Implicit);
                self.ast.scopes[c].decls[i].captured = true;
                let id = self.node(Node::Ident(key_var), kt.start);
                fkey = Key::Computed(id);
            }
            _ => {}
        }
        self.init_scope(&mut inits[is_static as usize])?;
        let mut value = NIL;
        if self.tok.t == T::Assign {
            let fc = FnCtx {
                is_async: false,
                is_gen: false,
                strict: true,
                in_func: false,
                super_prop: true,
                super_call: false,
                new_target: true,
                no_args: true,
                no_await: false,
                labels: Vec::new(),
                loops: 0,
                switches: 0,
            };
            let old = std::mem::replace(&mut self.fc, fc);
            let old_in = std::mem::replace(&mut self.no_in, false);
            self.next()?;
            value = self.assign()?;
            self.fc = old;
            self.no_in = old_in;
            if let Some(p) = self.cover_err {
                return err(p, "Invalid shorthand property initializer");
            }
        }
        if key_var != 0 {
            self.reference(key_var);
        } else if let Key::Private(n) = key {
            self.reference(n);
        }
        self.reference(K_THIS);
        let n = self.node(Node::Field(fkey, value), kt.start);
        if let Some((_, v)) = &mut inits[is_static as usize] {
            v.push(n);
        }
        self.stack.pop();
        members.push(Member { kind: MemberKind::Field, is_static, key, func: NO_FUNC, key_var });
        self.semicolon()
    }
    /// Abre (o reabre) el ambito de la funcion sintetica de inicializacion.
    fn init_scope(&mut self, x: &mut Option<(ScopeId, Vec<N>)>) -> PResult<()> {
        match x {
            Some((s, _)) => self.stack.push(*s),
            None => *x = Some((self.open(ScopeKind::Function), Vec::new())),
        }
        Ok(())
    }
    fn static_block(&mut self, start: u32) -> PResult<FuncId> {
        // El bloque pertenece a la funcion estatica sintetica, pero la captura de `this`
        // es propia: se abre como funcion independiente dentro de la clase.
        let fc = FnCtx {
            is_async: false,
            is_gen: false,
            strict: true,
            in_func: false,
            super_prop: true,
            super_call: false,
            new_target: true,
            no_args: true,
            no_await: true,
            labels: Vec::new(),
            loops: 0,
            switches: 0,
        };
        let old = std::mem::replace(&mut self.fc, fc);
        let old_in = std::mem::replace(&mut self.no_in, false);
        let scope = self.open(ScopeKind::Function);
        self.expect(T::LBrace)?;
        let mut body = Vec::new();
        while self.tok.t != T::RBrace {
            body.push(self.item()?);
        }
        self.fc = old;
        self.no_in = old_in;
        let end = self.tok.end;
        self.next()?;
        self.close()?;
        self.ast.funcs.push(Func {
            name: None,
            kind: FuncKind::ClassInit,
            is_async: false,
            is_gen: false,
            strict: true,
            is_decl: false,
            params: Box::new([]),
            simple: true,
            body: body.into(),
            expr_body: false,
            scope,
            body_scope: scope,
            start,
            end,
            length: 0,
            lazy: None,
        });
        Ok(self.ast.funcs.len() as u32 - 1)
    }
    fn declare_private(&mut self, n: Name, kind: DeclKind, is_static: bool, pos: u32) -> PResult<()> {
        if n == K_PRIV_CTOR {
            return err(pos, "Classes may not have a private field named '#constructor'");
        }
        let c = self.cur();
        let sc = &mut self.ast.scopes[c];
        if let Some(i) = sc.find(n) {
            let d = &mut sc.decls[i];
            let pair = matches!((d.kind, kind), (DeclKind::PrivGet, DeclKind::PrivSet) | (DeclKind::PrivSet, DeclKind::PrivGet));
            if !pair || d.is_static != is_static {
                return self.dup(n, pos);
            }
            d.kind = DeclKind::PrivAccessor;
            return Ok(());
        }
        let i = sc.add(n, kind);
        sc.decls[i].is_static = is_static;
        Ok(())
    }
    fn check_accessor(&self, f: FuncId, get: bool, set: bool) -> PResult<()> {
        let f = &self.ast.funcs[f as usize];
        if get && !f.params.is_empty() {
            return err(f.start, "Getter must not have any formal parameters.");
        }
        if set && (f.params.len() != 1 || matches!(self.ast.get(f.params[0]), Node::Rest(_))) {
            return err(f.start, "Setter must have exactly one formal parameter.");
        }
        Ok(())
    }

    fn key(&mut self) -> PResult<Key> {
        let t = self.tok;
        let k = match t.t {
            T::Name => Key::Name(t.name),
            T::Str => {
                self.check_legacy(t)?;
                Key::Name(t.name)
            }
            T::Num => {
                self.check_legacy(t)?;
                Key::Num(t.num)
            }
            T::BigInt => {
                let hex: Vec<u8> = self.lx.names.list[t.name as usize].iter().map(|&c| c as u8).collect();
                let b = crate::bigint::Big::parse(&hex, 16).unwrap_or_default();
                Key::Name(self.lx.names.intern_str(&b.to_string_radix(10)))
            }
            T::LBracket => {
                self.next()?;
                let old = std::mem::replace(&mut self.no_in, false);
                let e = self.assign()?;
                self.no_in = old;
                self.expect(T::RBracket)?;
                return Ok(Key::Computed(e));
            }
            _ => return self.unexpected(),
        };
        self.next()?;
        Ok(k)
    }
    fn key_or_private(&mut self) -> PResult<Key> {
        if self.tok.t == T::PrivName {
            let n = self.tok.name;
            self.next()?;
            return Ok(Key::Private(n));
        }
        self.key()
    }
    fn check_legacy(&self, t: Token) -> PResult<()> {
        if t.legacy && self.fc.strict {
            return err(t.start, "Octal literals and escape sequences are not allowed in strict mode.");
        }
        Ok(())
    }

    // ---- expresiones ----
    fn expr(&mut self) -> PResult<N> {
        let start = self.tok.start;
        let e = self.assign()?;
        if self.tok.t != T::Comma {
            return Ok(e);
        }
        let mut v = vec![e];
        while self.eat(T::Comma)? {
            v.push(self.assign()?);
        }
        Ok(self.node(Node::Seq(v.into()), start))
    }

    fn is_arrow(&self, n: N) -> bool {
        matches!(self.ast.get(n), &Node::Func(f) if self.ast.funcs[f as usize].kind == FuncKind::Arrow) && !self.ast.is_paren(n)
    }
    fn note_await(&mut self) {
        if self.await_pos == u32::MAX {
            self.await_pos = self.tok.start;
        }
    }

    fn assign(&mut self) -> PResult<N> {
        self.enter()?;
        let start = self.tok.start;
        if self.kw(K_YIELD) && self.fc.is_gen {
            let r = self.yield_expr(start)?;
            self.depth -= 1;
            return Ok(r);
        }
        self.arrow_at = start;
        let await_mark = std::mem::replace(&mut self.await_pos, u32::MAX);
        let lhs = self.binary(0)?;
        if self.await_pos == u32::MAX {
            self.await_pos = await_mark;
        }
        if self.is_arrow(lhs) {
            self.depth -= 1;
            return Ok(lhs);
        }
        let r = match self.tok.t {
            T::Question => {
                // Los ternarios encadenados a la derecha se procesan en bucle.
                let mut chain = Vec::new();
                let mut test = lhs;
                let last = loop {
                    let p = self.tok.start;
                    self.next()?;
                    let old = std::mem::replace(&mut self.no_in, false);
                    let a = self.assign()?;
                    self.no_in = old;
                    self.expect(T::Colon)?;
                    chain.push((test, a, p));
                    if self.kw(K_YIELD) && self.fc.is_gen {
                        break self.assign()?;
                    }
                    self.arrow_at = self.tok.start;
                    let n = self.binary(0)?;
                    if self.is_arrow(n) || self.tok.t != T::Question {
                        break self.assign_tail(n)?;
                    }
                    test = n;
                };
                let mut r = last;
                for (t, a, p) in chain.into_iter().rev() {
                    r = self.node(Node::Cond(t, a, r), p);
                }
                r
            }
            _ => self.assign_tail(lhs)?,
        };
        self.depth -= 1;
        Ok(r)
    }

    fn assign_tail(&mut self, lhs: N) -> PResult<N> {
        let pos = self.tok.start;
        match self.tok.t {
            T::Assign => {
                let t = self.to_target(lhs)?;
                self.next()?;
                let r = self.assign()?;
                Ok(self.node(Node::Assign(t, r), pos))
            }
            T::OpAssign(op) => {
                if matches!(op, BinOp::And | BinOp::Or | BinOp::Nullish) && matches!(self.ast.get(lhs), Node::Call(..)) {
                    return err(self.ast.pos(lhs), "Invalid left-hand side in assignment");
                }
                self.simple_target(lhs, "Invalid left-hand side in assignment")?;
                self.next()?;
                let r = self.assign()?;
                Ok(self.node(Node::OpAssign(op, lhs, r), pos))
            }
            _ => Ok(lhs),
        }
    }

    fn yield_expr(&mut self, start: u32) -> PResult<N> {
        self.note_await();
        self.next()?;
        if self.tok.nl || matches!(self.tok.t, T::RParen | T::RBracket | T::RBrace | T::Comma | T::Semi | T::Colon | T::Eof) || self.kw(K_IN) || self.kw(K_OF) {
            return Ok(self.node(Node::Yield(NIL), start));
        }
        if self.eat(T::Op(BinOp::Mul))? {
            let e = self.assign()?;
            return Ok(self.node(Node::YieldStar(e), start));
        }
        let e = self.assign()?;
        Ok(self.node(Node::Yield(e), start))
    }

    fn simple_target(&mut self, n: N, msg: &str) -> PResult<()> {
        let pos = self.ast.pos(n);
        match self.ast.get(n) {
            &Node::Ident(name) => {
                if self.fc.strict && (name == K_EVAL || name == K_ARGUMENTS) {
                    return err(pos, "Unexpected eval or arguments in strict mode");
                }
                Ok(())
            }
            Node::Member(..) | Node::Index(..) | Node::PrivMember(..) | Node::SuperMember(_) | Node::SuperIndex(_) => Ok(()),
            // Anexo B: `f() = 1` en modo laxo es un error de ejecucion.
            Node::Call(..) if !self.fc.strict && !msg.contains("destructuring") => Ok(()),
            _ => err(pos, msg),
        }
    }

    /// Convierte una expresion en destino de asignacion.
    fn to_target(&mut self, n: N) -> PResult<N> {
        let pos = self.ast.pos(n);
        if matches!(self.ast.get(n), Node::Array(_) | Node::Object(_)) {
            if self.ast.is_paren(n) {
                return err(pos, "Invalid left-hand side in assignment");
            }
            if self.cover_err.is_some_and(|p| p >= pos) {
                self.cover_err = None;
            }
            self.to_pattern(n)?;
            return Ok(n);
        }
        self.simple_target(n, "Invalid left-hand side in assignment")?;
        Ok(n)
    }

    fn to_pattern(&mut self, n: N) -> PResult<()> {
        const MSG: &str = "Invalid destructuring assignment target";
        self.enter()?;
        let pos = self.ast.pos(n);
        let paren = self.ast.is_paren(n);
        let node = std::mem::replace(&mut self.ast.nodes[n as usize], Node::Nil);
        let new = match node {
            Node::Array(_) | Node::Object(_) | Node::Assign(..) | Node::ArrPat(_) | Node::ObjPat(..) if paren => {
                return err(pos, MSG);
            }
            Node::Array(v) => {
                let last = v.len().wrapping_sub(1);
                for (i, &x) in v.iter().enumerate() {
                    if let &Node::Spread(t) = self.ast.get(x) {
                        if i != last || self.spread_comma.contains(&n) {
                            return err(self.ast.pos(x), "Rest element must be last element");
                        }
                        if matches!(self.ast.get(t), Node::Assign(..)) {
                            return err(self.ast.pos(x), MSG);
                        }
                        self.to_pattern(t)?;
                        self.ast.nodes[x as usize] = Node::Rest(t);
                    } else if !matches!(self.ast.get(x), Node::Hole) {
                        self.to_pattern(x)?;
                    }
                }
                Node::ArrPat(v)
            }
            Node::Object(props) => {
                let mut out = Vec::new();
                let mut rest = NIL;
                for (i, p) in props.iter().enumerate() {
                    match p.kind {
                        PropKind::Init | PropKind::Shorthand => {
                            self.to_pattern(p.value)?;
                            out.push((p.key, p.value));
                        }
                        PropKind::Spread if i + 1 == props.len() && !self.spread_comma.contains(&n) => {
                            if matches!(self.ast.get(p.value), Node::Array(_) | Node::Object(_) | Node::Assign(..)) {
                                return err(self.ast.pos(p.value), "`...` must be followed by an assignable reference in assignment contexts");
                            }
                            self.to_pattern(p.value)?;
                            rest = p.value;
                        }
                        PropKind::Spread => return err(pos, "Rest element must be last element"),
                        _ => return err(pos, MSG),
                    }
                }
                Node::ObjPat(out.into(), rest)
            }
            Node::Assign(t, d) => Node::Default(t, d),
            Node::CoverInit(name, d) => {
                let t = self.node(Node::Ident(name), pos);
                self.simple_target(t, MSG)?;
                Node::Default(t, d)
            }
            x @ (Node::ArrPat(_) | Node::ObjPat(..) | Node::Default(..)) => x,
            x => {
                self.ast.nodes[n as usize] = x;
                self.simple_target(n, MSG)?;
                self.depth -= 1;
                return Ok(());
            }
        };
        self.ast.nodes[n as usize] = new;
        self.depth -= 1;
        Ok(())
    }

    fn binary(&mut self, min: u8) -> PResult<N> {
        let mut left;
        if self.tok.t == T::PrivName {
            // `#x in obj`
            let t = self.tok;
            self.next()?;
            if !self.kw(K_IN) || self.no_in || min >= 8 {
                return self.unexpected();
            }
            self.reference(t.name);
            self.next()?;
            let r = self.binary(8)?;
            left = self.node(Node::PrivIn(t.name, r), t.start);
        } else {
            left = self.unary()?;
            if self.is_arrow(left) {
                return Ok(left);
            }
        }
        loop {
            let op = match self.tok.t {
                T::Op(op) => op,
                T::Name if !self.tok.esc && self.tok.name == K_IN && !self.no_in => BinOp::In,
                T::Name if !self.tok.esc && self.tok.name == K_INSTANCEOF => BinOp::InstanceOf,
                _ => return Ok(left),
            };
            let p = prec(op);
            if p <= min {
                return Ok(left);
            }
            let pos = self.tok.start;
            if op == BinOp::Exp && matches!(self.ast.get(left), Node::Unary(..) | Node::Await(_)) && !self.ast.is_paren(left) {
                return err(
                    pos,
                    "Unary operator used immediately before exponentiation expression. Parenthesis must be used to disambiguate operator precedence",
                );
            }
            self.next()?;
            let right = if op == BinOp::Exp {
                self.enter()?;
                let r = self.binary(p - 1)?;
                self.depth -= 1;
                r
            } else {
                self.binary(p)?
            };
            if self.is_arrow(right) {
                return err(self.ast.pos(right), "Malformed arrow function parameter list");
            }
            left = match op {
                BinOp::And | BinOp::Or | BinOp::Nullish => {
                    for x in [left, right] {
                        if !self.ast.is_paren(x)
                            && let &Node::Logical(o, ..) = self.ast.get(x)
                            && (o == BinOp::Nullish) != (op == BinOp::Nullish)
                        {
                            return err(pos, format!("Unexpected token '{}'", if op == BinOp::Nullish { "??" } else { "||" }));
                        }
                    }
                    self.node(Node::Logical(op, left, right), pos)
                }
                _ => self.node(Node::Binary(op, left, right), pos),
            };
        }
    }

    fn unary(&mut self) -> PResult<N> {
        let t = self.tok;
        let op = match t.t {
            T::Not => UnOp::Not,
            T::Tilde => UnOp::BitNot,
            T::Op(BinOp::Add) => UnOp::Plus,
            T::Op(BinOp::Sub) => UnOp::Neg,
            T::Inc | T::Dec => {
                self.next()?;
                self.enter()?;
                let e = self.unary()?;
                self.depth -= 1;
                self.simple_target(e, "Invalid left-hand side expression in prefix operation")?;
                return Ok(self.node(Node::Update(true, t.t == T::Inc, e), t.start));
            }
            T::Name if !t.esc => match t.name {
                K_TYPEOF => UnOp::TypeOf,
                K_VOID => UnOp::Void,
                K_DELETE => UnOp::Delete,
                K_AWAIT if self.fc.is_async => {
                    if self.fc.no_args && self.fc.no_await {
                        return self.unexpected();
                    }
                    self.note_await();
                    self.ast.module.has_tla |= !self.fc.in_func;
                    self.next()?;
                    self.enter()?;
                    let e = self.unary()?;
                    self.depth -= 1;
                    return Ok(self.node(Node::Await(e), t.start));
                }
                _ => return self.postfix(),
            },
            _ => return self.postfix(),
        };
        self.next()?;
        self.called_at = self.tok.start;
        self.enter()?;
        let e = self.unary()?;
        self.depth -= 1;
        if op == UnOp::Delete {
            match self.ast.get(e) {
                Node::Ident(_) if self.fc.strict => {
                    return err(t.start, "Delete of an unqualified identifier in strict mode.");
                }
                Node::PrivMember(..) => return err(t.start, "Private fields can not be deleted"),
                &Node::OptChain(x) if matches!(self.ast.get(x), Node::PrivMember(..)) => {
                    return err(t.start, "Private fields can not be deleted");
                }
                _ => {}
            }
        }
        Ok(self.node(Node::Unary(op, e), t.start))
    }

    fn postfix(&mut self) -> PResult<N> {
        let e = self.lhs_expr()?;
        if matches!(self.tok.t, T::Inc | T::Dec) && !self.tok.nl {
            self.simple_target(e, "Invalid left-hand side expression in postfix operation")?;
            let inc = self.tok.t == T::Inc;
            let p = self.tok.start;
            self.next()?;
            return Ok(self.node(Node::Update(false, inc, e), p));
        }
        Ok(e)
    }

    fn args(&mut self) -> PResult<Box<[N]>> {
        self.expect(T::LParen)?;
        let old = std::mem::replace(&mut self.no_in, false);
        let mut v = Vec::new();
        let mut comma = false;
        while self.tok.t != T::RParen {
            let p = self.tok.start;
            if self.eat(T::Ellipsis)? {
                let e = self.assign()?;
                v.push(self.node(Node::Spread(e), p));
            } else {
                v.push(self.assign()?);
            }
            comma = self.tok.t == T::Comma;
            if self.tok.t != T::RParen && !self.eat(T::Comma)? {
                return err(self.tok.start, "missing ) after argument list");
            }
        }
        self.no_in = old;
        self.next()?;
        self.args_comma = comma;
        Ok(v.into())
    }

    fn lhs_expr(&mut self) -> PResult<N> {
        let e = if self.kw(K_NEW) { self.new_expr()? } else { self.primary()? };
        if self.is_arrow(e) {
            return Ok(e);
        }
        self.tail(e, true)
    }

    /// Accesos, llamadas y plantillas etiquetadas tras una expresion.
    fn tail(&mut self, mut e: N, calls: bool) -> PResult<N> {
        let mut chain = false;
        loop {
            let pos = self.tok.start;
            match self.tok.t {
                T::Dot => {
                    self.next()?;
                    e = self.dot_name(e, false, pos)?;
                }
                T::QuestionDot => {
                    if !calls {
                        return err(pos, "Invalid optional chain from new expression");
                    }
                    chain = true;
                    self.next()?;
                    e = match self.tok.t {
                        T::LParen => {
                            let a = self.args()?;
                            self.node(Node::Call(e, a, true), pos)
                        }
                        T::LBracket => {
                            let i = self.index()?;
                            self.node(Node::Index(e, i, true), pos)
                        }
                        T::Template => return err(self.tok.start, "Invalid tagged template on optional chain"),
                        _ => self.dot_name(e, true, pos)?,
                    };
                }
                T::LBracket => {
                    let i = self.index()?;
                    e = self.node(Node::Index(e, i, false), pos);
                }
                T::LParen if calls => {
                    let is_eval = matches!(self.ast.get(e), Node::Ident(K_EVAL)) && !self.ast.is_paren(e);
                    let a = self.args()?;
                    if is_eval {
                        self.no_lazy()?;
                        self.eval_pos = pos + 1;
                        let c = self.cur();
                        self.ast.scopes[c].has_eval = true;
                        if !self.fc.strict {
                            self.mark_sloppy_eval();
                        }
                        self.reference(K_THIS);
                    }
                    e = self.node(Node::Call(e, a, false), pos);
                }
                T::Template => {
                    if chain {
                        return err(pos, "Invalid tagged template on optional chain");
                    }
                    let (c, r, x) = self.template_parts(true)?;
                    let strs = c.into_iter().zip(r).collect();
                    e = self.node(Node::Tagged(e, strs, x.into()), pos);
                }
                _ => break,
            }
        }
        if chain {
            let p = self.ast.pos(e);
            e = self.node(Node::OptChain(e), p);
        }
        Ok(e)
    }
    /// Los ambitos dinamicos impiden resolver de antemano los nombres libres.
    fn no_lazy(&self) -> PResult<()> {
        if self.lazy {
            self.abort.set(true);
            return err(0, "lazy compilation aborted");
        }
        Ok(())
    }
    fn mark_sloppy_eval(&mut self) {
        for &s in self.stack.iter().rev() {
            let sc = &mut self.ast.scopes[s as usize];
            if matches!(sc.kind, ScopeKind::Function | ScopeKind::Arrow | ScopeKind::Body) {
                sc.sloppy_eval = true;
                let i = sc.add(K_EVALVARS, DeclKind::Implicit);
                sc.decls[i].captured = true;
                return;
            }
        }
    }
    fn index(&mut self) -> PResult<N> {
        self.next()?;
        let old = std::mem::replace(&mut self.no_in, false);
        let i = self.expr()?;
        self.no_in = old;
        self.expect(T::RBracket)?;
        Ok(i)
    }
    /// `e.nombre`: el nodo lleva la posicion del nombre, como las columnas de V8 (`a.b()` y
    /// `null.x` se situan en `b` y en `x`).
    fn dot_name(&mut self, e: N, opt: bool, _pos: u32) -> PResult<N> {
        let t = self.tok;
        match t.t {
            T::Name => {
                self.next()?;
                Ok(self.node(Node::Member(e, t.name, opt), t.start))
            }
            T::PrivName => {
                self.next()?;
                self.reference(t.name);
                Ok(self.node(Node::PrivMember(e, t.name, opt), t.start))
            }
            _ => self.unexpected(),
        }
    }

    fn new_expr(&mut self) -> PResult<N> {
        self.enter()?;
        let start = self.tok.start;
        self.next()?;
        if self.eat(T::Dot)? {
            if !self.kw(K_TARGET) || !self.fc.new_target {
                return self.unexpected();
            }
            self.next()?;
            self.reference(K_NEWTARGET);
            self.depth -= 1;
            return Ok(self.node(Node::NewTarget, start));
        }
        let c = if self.kw(K_NEW) {
            self.new_expr()?
        } else {
            if self.kw(K_IMPORT) && self.peek()?.t == T::LParen {
                return err(self.tok.start, "Cannot use new with import");
            }
            self.primary()?
        };
        let c = self.tail(c, false)?;
        let a = if self.tok.t == T::LParen { self.args()? } else { Box::new([]) };
        self.depth -= 1;
        Ok(self.node(Node::New(c, a), start))
    }

    /// Devuelve textos cocidos, crudos y expresiones; el token actual es la primera parte.
    fn template_parts(&mut self, tagged: bool) -> PResult<(Vec<Name>, Vec<Name>, Vec<N>)> {
        let (mut c, mut r, mut x) = (Vec::new(), Vec::new(), Vec::new());
        loop {
            let t = self.tok;
            if t.name == NO_COOKED && !tagged {
                return err(t.start, "Invalid escape sequence in template");
            }
            c.push(t.name);
            r.push(t.raw);
            if t.esc {
                self.next()?;
                return Ok((c, r, x));
            }
            self.next()?;
            let old = std::mem::replace(&mut self.no_in, false);
            x.push(self.expr()?);
            self.no_in = old;
            if self.tok.t != T::RBrace {
                return self.unexpected();
            }
            self.lx.pos = self.tok.start as usize + 1;
            let tok = self.tok;
            self.tok = self.lx.template(tok)?;
        }
    }

    fn primary(&mut self) -> PResult<N> {
        let t = self.tok;
        let start = t.start;
        let n = match t.t {
            T::Num => {
                self.check_legacy(t)?;
                Node::Num(t.num)
            }
            T::Str => {
                self.check_legacy(t)?;
                Node::Str(t.name)
            }
            T::BigInt => Node::BigInt(t.name),
            T::Template => {
                let (c, _, x) = self.template_parts(false)?;
                return Ok(self.node(Node::Template(c.into(), x.into()), start));
            }
            T::LParen => return self.paren(start),
            T::LBracket => return self.array(start),
            T::LBrace => return self.object(start),
            T::Op(BinOp::Div) | T::OpAssign(BinOp::Div) => {
                let (p, f, end) = self.lx.regex(start)?;
                let (ps, fs) = (self.lx.names.list[p as usize].clone(), self.lx.names.list[f as usize].clone());
                if let Err(e) = crate::regexp::compile(&ps, &fs) {
                    let (ps, fs) = (self.lx.names.text(p), self.lx.names.text(f));
                    return err(start, format!("Invalid regular expression: /{ps}/{fs}: {e}"));
                }
                self.tok.end = end;
                Node::Regex(p, f)
            }
            T::Name if !t.esc => match t.name {
                K_THIS => {
                    self.reference(K_THIS);
                    Node::This
                }
                K_NULL => Node::Null,
                K_TRUE => Node::True,
                K_FALSE => Node::False,
                K_FUNCTION => return self.func_expr(false, start),
                K_CLASS => {
                    let c = self.class(false, true)?;
                    return Ok(self.node(Node::Class(Box::new(c)), start));
                }
                K_SUPER => return self.super_expr(start),
                K_IMPORT => return self.import_expr(start),
                K_ASYNC => return self.async_expr(start),
                _ => return self.ident_expr(start),
            },
            T::Name => return self.ident_expr(start),
            _ => return self.unexpected(),
        };
        self.next()?;
        Ok(self.node(n, start))
    }

    fn ident_expr(&mut self, start: u32) -> PResult<N> {
        let c = self.cur();
        let mark = self.extra[c].refs.len();
        let at = self.arrow_at;
        let n = self.ident()?;
        self.reference(n);
        let id = self.node(Node::Ident(n), start);
        if self.tok.t == T::Arrow && !self.tok.nl && at == start {
            return self.arrow(vec![id], mark, false, start);
        }
        Ok(id)
    }

    fn func_expr(&mut self, is_async: bool, start: u32) -> PResult<N> {
        self.next()?;
        let is_gen = self.eat(T::Op(BinOp::Mul))?;
        let mut name = None;
        if self.tok.t == T::Name {
            let old = (self.fc.is_gen, self.fc.is_async, self.fc.no_await);
            (self.fc.is_gen, self.fc.is_async, self.fc.no_await) = (is_gen, is_async, false);
            let p = self.tok.start;
            let n = self.ident()?;
            self.check_binding(n, p)?;
            (self.fc.is_gen, self.fc.is_async, self.fc.no_await) = old;
            name = Some(n);
        }
        // El nombre propio vive en un ambito intermedio.
        let wrap = name.map(|n| {
            let s = self.open(ScopeKind::Block);
            self.ast.scopes[s as usize].add(n, DeclKind::FuncName);
            s
        });
        let f = self.function(name, FuncKind::Normal, is_async, is_gen, start, None)?;
        let mut n = self.node(Node::Func(f), start);
        if let Some(s) = wrap {
            self.close()?;
            if self.ast.scopes[s as usize].decls[0].captured {
                n = self.node(Node::Block(s, Box::new([n])), start);
            }
        }
        Ok(n)
    }

    fn async_expr(&mut self, start: u32) -> PResult<N> {
        let at = self.arrow_at;
        let p = self.peek()?;
        if p.nl {
            return self.ident_expr(start);
        }
        if p.t == T::Name && p.name == K_FUNCTION && !p.esc {
            self.next()?;
            return self.func_expr(true, start);
        }
        let c = self.cur();
        if p.t == T::Name && at == start && p.name >= RESERVED {
            // async x => ...
            let (pos, tok, e) = (self.lx.pos, self.tok, self.prev_end);
            self.next()?;
            let x = self.tok;
            self.next()?;
            if self.tok.t == T::Arrow && !self.tok.nl {
                if x.name == K_AWAIT {
                    return err(x.start, "Unexpected reserved word");
                }
                self.check_name(x.name, x.start)?;
                let mark = self.extra[c].refs.len();
                let id = self.node(Node::Ident(x.name), x.start);
                return self.arrow(vec![id], mark, true, start);
            }
            (self.lx.pos, self.tok, self.prev_end) = (pos, tok, e);
        }
        if p.t == T::LParen && at == start {
            self.next()?;
            let mark = self.extra[c].refs.len();
            let call_pos = self.tok.start;
            let args = self.args()?;
            let trailing = self.args_comma;
            if self.tok.t == T::Arrow && !self.tok.nl {
                let mut ps = args.to_vec();
                for (i, p) in args.iter().enumerate() {
                    if let &Node::Spread(t) = self.ast.get(*p) {
                        if i + 1 != args.len() || trailing || matches!(self.ast.get(t), Node::Assign(..)) {
                            return err(self.ast.pos(*p), "Rest parameter must be last formal parameter");
                        }
                        self.param_pattern(t)?;
                        self.ast.nodes[*p as usize] = Node::Rest(t);
                        ps[i] = *p;
                    } else {
                        self.param_pattern(*p)?;
                    }
                }
                return self.arrow(ps, mark, true, start);
            }
            self.reference(K_ASYNC);
            let f = self.node(Node::Ident(K_ASYNC), start);
            return Ok(self.node(Node::Call(f, args, false), call_pos));
        }
        self.ident_expr(start)
    }

    fn param_pattern(&mut self, n: N) -> PResult<()> {
        let pos = self.ast.pos(n);
        if self.cover_err.is_some_and(|p| p >= pos) {
            self.cover_err = None;
        }
        if self.ast.is_paren(n) {
            return err(pos, "Invalid destructuring assignment target");
        }
        self.to_pattern(n)
    }

    fn paren(&mut self, start: u32) -> PResult<N> {
        let can_arrow = self.arrow_at == start;
        let c = self.cur();
        let mark = self.extra[c].refs.len();
        self.next()?;
        self.called_at = self.tok.start;
        let old = std::mem::replace(&mut self.no_in, false);
        let mut items = Vec::new();
        let mut only_arrow = self.tok.t == T::RParen;
        while self.tok.t != T::RParen {
            let p = self.tok.start;
            if self.eat(T::Ellipsis)? {
                let t = self.binding_target()?;
                items.push(self.node(Node::Rest(t), p));
                only_arrow = true;
                break;
            }
            items.push(self.assign()?);
            if self.tok.t != T::Comma {
                break;
            }
            self.next()?;
            only_arrow = self.tok.t == T::RParen;
        }
        self.no_in = old;
        self.expect(T::RParen)?;
        if self.tok.t == T::Arrow && !self.tok.nl && can_arrow {
            for &i in &items {
                if !matches!(self.ast.get(i), Node::Rest(_)) {
                    self.param_pattern(i)?;
                }
            }
            return self.arrow(items, mark, false, start);
        }
        if only_arrow {
            return self.unexpected();
        }
        let n = if items.len() == 1 { items[0] } else { self.node(Node::Seq(items.into()), start) };
        self.ast.set_paren(n);
        Ok(n)
    }

    fn array(&mut self, start: u32) -> PResult<N> {
        self.next()?;
        let old = std::mem::replace(&mut self.no_in, false);
        let mut v = Vec::new();
        let mut spread_comma = false;
        while self.tok.t != T::RBracket {
            let p = self.tok.start;
            if self.eat(T::Comma)? {
                v.push(self.node(Node::Hole, p));
                continue;
            }
            let spread = self.eat(T::Ellipsis)?;
            let e = self.assign()?;
            v.push(if spread { self.node(Node::Spread(e), p) } else { e });
            if self.tok.t != T::RBracket {
                spread_comma |= spread;
                self.expect(T::Comma)?;
            }
        }
        self.no_in = old;
        self.next()?;
        let n = self.node(Node::Array(v.into()), start);
        if spread_comma {
            self.spread_comma.insert(n);
            self.spread_log.push(n);
        }
        Ok(n)
    }

    fn object(&mut self, start: u32) -> PResult<N> {
        self.next()?;
        let old = std::mem::replace(&mut self.no_in, false);
        let mut props = Vec::new();
        let mut has_proto = false;
        let mut spread_comma = false;
        while self.tok.t != T::RBrace {
            let t = self.tok;
            if self.eat(T::Ellipsis)? {
                let value = self.assign()?;
                spread_comma |= self.tok.t == T::Comma;
                props.push(Prop { kind: PropKind::Spread, key: Key::Num(0.0), value });
            } else {
                let p = self.property(t)?;
                if p.kind == PropKind::Init && matches!(p.key, Key::Name(K_PROTO)) {
                    if has_proto && self.cover_err.is_none() {
                        self.cover_err = Some(t.start);
                    }
                    has_proto = true;
                }
                props.push(p);
            }
            if self.tok.t != T::RBrace {
                self.expect(T::Comma)?;
            }
        }
        self.no_in = old;
        self.next()?;
        let n = self.node(Node::Object(props.into()), start);
        if spread_comma {
            self.spread_comma.insert(n);
            self.spread_log.push(n);
        }
        Ok(n)
    }

    fn property(&mut self, t: Token) -> PResult<Prop> {
        let (mut kind, mut is_async, mut is_gen) = (PropKind::Init, false, false);
        if t.t == T::Name && !t.esc && matches!(t.name, K_GET | K_SET | K_ASYNC) {
            let p = self.peek()?;
            if !matches!(p.t, T::LParen | T::Colon | T::Comma | T::RBrace | T::Assign) {
                match t.name {
                    K_GET => kind = PropKind::Get,
                    K_SET => kind = PropKind::Set,
                    _ if p.nl => return self.unexpected(),
                    _ => {
                        kind = PropKind::Method;
                        is_async = true;
                    }
                }
                self.next()?;
            }
        }
        if matches!(kind, PropKind::Init | PropKind::Method) && self.eat(T::Op(BinOp::Mul))? {
            is_gen = true;
            kind = PropKind::Method;
        }
        let kt = self.tok;
        let key = self.key()?;
        if kind == PropKind::Init && self.eat(T::Colon)? {
            return Ok(Prop { kind, key, value: self.assign()? });
        }
        if self.tok.t == T::LParen || kind != PropKind::Init {
            let name = if let Key::Name(n) = key { Some(n) } else { None };
            let acc = matches!(kind, PropKind::Get | PropKind::Set);
            let fk = if acc { FuncKind::Accessor } else { FuncKind::Method };
            let f = self.function(name, fk, is_async, is_gen, t.start, None)?;
            self.check_accessor(f, kind == PropKind::Get, kind == PropKind::Set)?;
            let value = self.node(Node::Func(f), t.start);
            return Ok(Prop { kind: if acc { kind } else { PropKind::Method }, key, value });
        }
        let Key::Name(name) = key else { return self.unexpected() };
        if kt.t != T::Name {
            return self.unexpected();
        }
        self.check_name(name, kt.start)?;
        self.reference(name);
        let value = if self.tok.t == T::Assign {
            if self.cover_err.is_none() {
                self.cover_err = Some(self.tok.start);
            }
            self.next()?;
            let d = self.assign()?;
            self.node(Node::CoverInit(name, d), kt.start)
        } else {
            self.node(Node::Ident(name), kt.start)
        };
        Ok(Prop { kind: PropKind::Shorthand, key, value })
    }

    fn super_expr(&mut self, start: u32) -> PResult<N> {
        self.next()?;
        const MSG: &str = "'super' keyword unexpected here";
        match self.tok.t {
            T::LParen if self.fc.super_call => {
                let a = self.args()?;
                self.reference(K_FUNC);
                self.reference(K_NEWTARGET);
                self.reference(K_THIS);
                Ok(self.node(Node::SuperCall(a), start))
            }
            T::Dot if self.fc.super_prop => {
                self.next()?;
                if self.tok.t != T::Name {
                    return self.unexpected();
                }
                let n = self.tok.name;
                self.next()?;
                self.reference(K_HOME);
                self.reference(K_THIS);
                Ok(self.node(Node::SuperMember(n), start))
            }
            T::LBracket if self.fc.super_prop => {
                let i = self.index()?;
                self.reference(K_HOME);
                self.reference(K_THIS);
                Ok(self.node(Node::SuperIndex(i), start))
            }
            _ => err(start, MSG),
        }
    }

    fn import_expr(&mut self, start: u32) -> PResult<N> {
        self.next()?;
        if self.eat(T::Dot)? {
            if !self.kw(K_META) || !self.lx.module {
                return err(start, "Cannot use 'import.meta' outside a module");
            }
            self.next()?;
            return Ok(self.node(Node::ImportMeta, start));
        }
        self.expect(T::LParen)?;
        let old = std::mem::replace(&mut self.no_in, false);
        let e = self.assign()?;
        let mut options = NIL;
        if self.eat(T::Comma)? && self.tok.t != T::RParen {
            options = self.assign()?;
            self.eat(T::Comma)?;
        }
        self.no_in = old;
        self.expect(T::RParen)?;
        Ok(self.node(Node::ImportCall(e, options), start))
    }
}
