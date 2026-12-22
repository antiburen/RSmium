//! Compilacion de sentencias.

use crate::ast::*;
use crate::bytecode::*;
use crate::compiler::*;
use crate::lexer::*;

impl Compiler<'_> {
    fn push_loop(&mut self, kind: u8, iter: Option<(R, bool)>) -> usize {
        let labels = std::mem::take(&mut self.f().loop_labels);
        self.f().ctxs.push(Ctx::Loop { labels, breaks: Vec::new(), conts: Vec::new(), kind, iter });
        self.f().ctxs.len() - 1
    }
    /// Cierra el contexto: devuelve (saltos de break, saltos de continue).
    fn pop_loop(&mut self) -> (Vec<usize>, Vec<usize>) {
        match self.f().ctxs.pop() {
            Some(Ctx::Loop { breaks, conts, .. }) => (breaks, conts),
            _ => (Vec::new(), Vec::new()),
        }
    }
    fn patch_conts(&mut self) {
        let conts = match self.f().ctxs.last_mut() {
            Some(Ctx::Loop { conts, .. }) => std::mem::take(conts),
            _ => Vec::new(),
        };
        self.patch_all(conts);
    }
    /// Cierra un bucle con la condicion al principio. Si esta es sencilla se repite al final,
    /// con lo que cada vuelta ahorra un salto; `inner` es el principio del cuerpo.
    fn loop_back(&mut self, test: N, top: u32, inner: u32) -> CResult<()> {
        if test == NIL || !self.plain(test, &mut 12, false) {
            self.emit(Op::Loop(top));
            return Ok(());
        }
        for j in self.cond_jump(test, true)? {
            self.patch_to(j, inner);
        }
        Ok(())
    }
    fn reset_completion(&mut self) {
        if let Some(c) = self.f().completion {
            self.emit(Op::LoadUndef(c));
        }
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn stmt(&mut self, n: N) -> CResult<()> {
        self.enter()?;
        let r = self.stmt_outer(n);
        self.leave();
        r
    }
    fn stmt_outer(&mut self, n: N) -> CResult<()> {
        let m = self.mark();
        self.at(n);
        let labels = std::mem::take(&mut self.f().labels);
        let is_loop = matches!(self.ast.get(n), Node::For(..) | Node::ForIn(..) | Node::ForOf(..) | Node::While(..) | Node::DoWhile(..));
        if matches!(self.ast.get(n), Node::Labeled(..)) {
            self.f().labels = labels;
        } else if is_loop {
            self.f().loop_labels = labels;
        } else if !labels.is_empty() {
            // Etiquetas sobre una sentencia que no es bucle: solo admiten `break`.
            self.f().loop_labels = labels;
            self.push_loop(0, None);
            self.stmt_inner(n)?;
            let (breaks, _) = self.pop_loop();
            self.patch_all(breaks);
            self.release(m);
            return Ok(());
        }
        self.stmt_inner(n)?;
        self.release(m);
        Ok(())
    }

    fn stmt_inner(&mut self, n: N) -> CResult<()> {
        match self.ast.get(n) {
            &Node::ExportDefault(e) => {
                let t = self.tmp()?;
                self.named(e, t, Some(K_DEFAULT))?;
                self.init_var(K_STARDEFAULT, t)?;
            }
            &Node::Expr(e) => {
                if let Node::Class(c) = self.ast.get(e)
                    && !self.ast.is_paren(e)
                    && let Some(name) = c.name
                {
                    let t = self.tmp()?;
                    self.class(c, t, None)?;
                    self.init_var(name, t)?;
                    return Ok(());
                }
                match self.f().completion {
                    Some(c) => self.expr(e, c)?,
                    None => self.expr_void(e)?,
                }
            }
            Node::Var(kind, decls) => {
                for &(target, init) in decls.iter() {
                    self.at(target);
                    if let &Node::Ident(name) = self.ast.get(target) {
                        if init == NIL {
                            if *kind != VarKind::Var {
                                let t = self.tmp()?;
                                self.emit(Op::LoadUndef(t));
                                self.init_var(name, t)?;
                                self.release(t);
                            }
                            continue;
                        }
                        let t = self.tmp()?;
                        if *kind == VarKind::Var {
                            let res = self.resolve(name)?;
                            let res = self.pin(res, name)?;
                            if let Ref::Reg(r) = res.r
                                && self.safe_direct(init)
                                && !matches!(self.ast.get(init), Node::Func(_))
                            {
                                self.expr(init, r)?;
                            } else {
                                self.named(init, t, Some(name))?;
                                self.set_ref(&res, name, t)?;
                            }
                        } else {
                            let res = self.resolve(name)?;
                            let direct = self.safe_direct(init) && !matches!(self.ast.get(init), Node::Func(_));
                            let to = if let Ref::Reg(r) = res.r
                                && direct
                            {
                                r
                            } else {
                                t
                            };
                            self.named(init, to, Some(name))?;
                            if kind.disposes() {
                                self.add_resource(*kind, to)?;
                            }
                            self.init_var(name, to)?;
                        }
                        self.release(t);
                    } else {
                        let t = self.tmp()?;
                        self.expr(init, t)?;
                        self.bind(target, t, Some(*kind))?;
                        self.release(t);
                    }
                }
            }
            &Node::FuncDecl(f) => {
                // Anexo B: la funcion de bloque se copia a la variable de la funcion contenedora.
                if self.annexb.contains(&n)
                    && let Some(name) = self.ast.funcs[f as usize].name
                {
                    let t = self.tmp()?;
                    let inner = self.resolve(name)?;
                    self.get_ref(&inner, name, t, false)?;
                    let mut upto = self.scopes.len();
                    while upto > 0
                        && self.scopes[upto - 1]
                            .vars
                            .get(&name)
                            .is_none_or(|v| v.kind != DeclKind::Var && !(v.kind == DeclKind::Implicit && name == K_ARGUMENTS))
                    {
                        upto -= 1;
                    }
                    // Con upto = 0 la variable es global o del entorno heredado por `eval`.
                    let outer = self.resolve_from(name, upto)?;
                    self.set_ref(&outer, name, t)?;
                }
            }
            &Node::Return(e) => {
                let mut t = self.tmp()?;
                if e == NIL {
                    self.emit(Op::LoadUndef(t));
                } else if self.f().is_async && self.f().is_gen {
                    self.expr(e, t)?;
                    self.emit(Op::Await(t, t));
                } else {
                    self.release(t);
                    (t, _) = self.operand(e)?;
                }
                self.unwind(Exit::Return(t))?;
            }
            Node::If(..) => {
                self.reset_completion();
                // Las cadenas else-if se compilan en bucle para no recurrir.
                let mut ends = Vec::new();
                let mut cur = n;
                while let &Node::If(c, a, b) = self.ast.get(cur) {
                    self.at(cur);
                    let jf = self.cond_jump(c, false)?;
                    self.stmt(a)?;
                    if b == NIL {
                        self.patch_all(jf);
                        break;
                    }
                    ends.push(self.jump());
                    self.patch_all(jf);
                    if matches!(self.ast.get(b), Node::If(..)) {
                        cur = b;
                    } else {
                        self.stmt(b)?;
                        break;
                    }
                }
                self.patch_all(ends);
            }
            Node::For(scope, parts) => {
                let [init, test, update, body] = **parts;
                self.reset_completion();
                self.enter_scope(*scope)?;
                let disposal = match self.ast.get(init) {
                    &Node::Var(k, _) if k.disposes() => Some(self.open_disposal(k == VarKind::AwaitUsing)?),
                    _ => None,
                };
                if init != NIL {
                    if matches!(self.ast.get(init), Node::Var(..)) {
                        self.stmt(init)?;
                    } else {
                        self.expr_void(init)?;
                    }
                }
                // Variables `let` capturadas: copia nueva en cada iteracion.
                let si = self.scopes.len() - 1;
                let copies: Vec<R> = self.scopes[si]
                    .vars
                    .values()
                    .filter_map(|v| match v.loc {
                        Loc::Cell(r) if v.kind == DeclKind::Let => Some(r),
                        _ => None,
                    })
                    .collect();
                for &r in &copies {
                    self.emit(Op::CopyCell(r));
                }
                self.push_loop(1, None);
                let top = self.here();
                let exit = if test != NIL { self.cond_jump(test, false)? } else { Vec::new() };
                let inner = self.here();
                self.stmt(body)?;
                self.patch_conts();
                for r in copies {
                    self.emit(Op::CopyCell(r));
                }
                if update != NIL {
                    self.expr_void(update)?;
                }
                self.loop_back(test, top, inner)?;
                self.patch_all(exit);
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
                if let Some(d) = disposal {
                    self.close_disposal(d)?;
                }
                self.exit_scope();
            }
            &Node::ForIn(scope, lhs, rhs, body) => {
                self.reset_completion();
                self.enter_scope(scope)?;
                // Anexo B: `for (var x = init in obj)`.
                if let Node::Var(VarKind::Var, d) = self.ast.get(lhs)
                    && d[0].1 != NIL
                    && let &Node::Ident(name) = self.ast.get(d[0].0)
                {
                    let t = self.tmp()?;
                    self.named(d[0].1, t, Some(name))?;
                    let res = self.resolve(name)?;
                    self.set_ref(&res, name, t)?;
                    self.release(t);
                }
                let st = self.tmp()?;
                let v = self.tmp()?;
                self.expr(rhs, v)?;
                self.emit(Op::ForInPrep(st, v));
                self.push_loop(1, None);
                let top = self.here();
                self.init_scope_vars()?;
                self.emit(Op::ForInNext(v, st));
                let exit = self.emit(Op::JEmpty(v, 0));
                self.for_binding(lhs, v)?;
                self.stmt(body)?;
                self.patch_conts();
                self.emit(Op::Loop(top));
                self.patch(exit);
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
                self.exit_scope();
            }
            &Node::ForOf(scope, lhs, rhs, body, is_await) => {
                self.reset_completion();
                self.enter_scope(scope)?;
                let it = self.tmps(2)?;
                let v = self.tmp()?;
                let exc = self.tmp()?;
                self.expr(rhs, v)?;
                self.at(rhs);
                self.emit(if is_await { Op::GetAsyncIter(it, v) } else { Op::GetIter(it, v) });
                self.push_loop(1, Some((it, is_await)));
                let top = self.here();
                self.init_scope_vars()?;
                let exit = if is_await {
                    self.emit(Op::IterCall(v, it));
                    self.emit(Op::Await(v, v));
                    self.emit_t(Op::IterUnwrap(v, v))
                } else {
                    self.emit_t(Op::IterNext(v, it))
                };
                let start = self.here();
                let disposal = match self.ast.get(lhs) {
                    &Node::Var(k, _) if k.disposes() => {
                        let d = self.open_disposal(k == VarKind::AwaitUsing)?;
                        self.add_resource(k, v)?;
                        Some(d)
                    }
                    _ => None,
                };
                self.for_binding(lhs, v)?;
                self.stmt(body)?;
                if let Some(d) = disposal {
                    self.close_disposal(d)?;
                }
                let end = self.here();
                self.patch_conts();
                self.emit(Op::Loop(top));
                // Excepcion en el cuerpo: se cierra el iterador y se relanza.
                let target = self.here();
                self.emit(Op::IterCloseThrow(it));
                self.emit(Op::Throw(exc));
                self.f().out.handlers.push(Handler { start, end, target, reg: exc });
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
                self.iter_close(it, is_await)?;
                self.patch(exit);
                self.exit_scope();
            }
            &Node::While(c, body) => {
                self.reset_completion();
                self.push_loop(1, None);
                let top = self.here();
                let exit = self.cond_jump(c, false)?;
                let inner = self.here();
                self.stmt(body)?;
                self.patch_conts();
                self.loop_back(c, top, inner)?;
                self.patch_all(exit);
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
            }
            &Node::DoWhile(c, body) => {
                self.reset_completion();
                self.push_loop(1, None);
                let top = self.here();
                self.stmt(body)?;
                self.patch_conts();
                for j in self.cond_jump(c, true)? {
                    self.patch_to(j, top);
                }
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
            }
            &Node::Break(label) | &Node::Continue(label) => {
                let is_break = matches!(self.ast.get(n), Node::Break(_));
                let found = self.f().ctxs.iter().rposition(|c| match c {
                    Ctx::Loop { labels, kind, .. } => match label {
                        Some(l) => labels.contains(&l),
                        None => *kind == 1 || (is_break && *kind == 2),
                    },
                    Ctx::Finally { .. } => false,
                });
                let Some(i) = found else { return err(self.ast.pos(n), "Illegal break or continue statement") };
                self.unwind(if is_break { Exit::Break(i) } else { Exit::Continue(i) })?;
            }
            &Node::Throw(e) => {
                let t = self.tmp()?;
                self.expr(e, t)?;
                self.at(n);
                self.emit(Op::Throw(t));
            }
            Node::Try(parts) => {
                let (block, param, handler, finalizer, scope) = **parts;
                self.try_stmt(block, param, handler, finalizer, scope)?;
            }
            Node::Switch(disc, cases, scope) => {
                self.reset_completion();
                let d = self.tmp()?;
                self.expr(*disc, d)?;
                self.enter_scope(*scope)?;
                // Un `switch` admite `break` sin etiqueta pero no `continue`.
                self.push_loop(2, None);
                let mut jumps = Vec::new();
                let mut default = None;
                for (i, c) in cases.iter().enumerate() {
                    if c.test == NIL {
                        default = Some(i);
                        jumps.push(Vec::new());
                        continue;
                    }
                    let top = self.mark();
                    let (t, _) = self.operand(c.test)?;
                    jumps.push(vec![self.emit_t(Op::JSEq(d, t))]);
                    self.release(top);
                }
                let miss = self.jump();
                let mut default_at = None;
                for (i, c) in cases.iter().enumerate() {
                    let here = self.here();
                    if default == Some(i) {
                        default_at = Some(here);
                    }
                    for j in std::mem::take(&mut jumps[i]) {
                        self.patch_to(j, here);
                    }
                    for &s in c.body.iter() {
                        self.stmt(s)?;
                    }
                }
                match default_at {
                    Some(at) => self.patch_to(miss, at),
                    None => self.patch(miss),
                }
                let (breaks, _) = self.pop_loop();
                self.patch_all(breaks);
                self.exit_scope();
            }
            &Node::Labeled(name, body) => {
                self.f().labels.push(name);
                self.stmt(body)?;
            }
            Node::Block(scope, body) => {
                self.enter_scope(*scope)?;
                self.stmt_list(body)?;
                self.exit_scope();
            }
            Node::Empty => {}
            &Node::With(scope, obj, body) => {
                self.reset_completion();
                let t = self.tmp()?;
                self.expr(obj, t)?;
                self.emit(Op::ToObject(t, t));
                self.enter_scope(scope)?;
                self.init_var(K_WITHOBJ, t)?;
                self.stmt(body)?;
                self.exit_scope();
            }
            &Node::Field(key, value) => {
                let this = self.tmp()?;
                let res = self.resolve(K_THIS)?;
                self.get_ref(&res, K_THIS, this, false)?;
                let v = self.tmp()?;
                let name = match key {
                    Key::Name(n) | Key::Private(n) => Some(n),
                    _ => None,
                };
                if value == NIL {
                    self.emit(Op::LoadUndef(v));
                } else {
                    self.named(value, v, name)?;
                }
                let anon = value != NIL && matches!(self.ast.get(value), Node::Func(_) | Node::Class(_));
                match key {
                    Key::Name(n) => {
                        let k = self.key(n)?;
                        self.emit(Op::DefField(this, k, v));
                    }
                    Key::Num(x) => {
                        let k = self.tmp()?;
                        self.load_num(k, x);
                        self.emit(Op::DefProp(this, k, v));
                        self.emit(Op::Target(DP_ENUM));
                    }
                    Key::Computed(e) => {
                        let k = self.tmp()?;
                        self.expr(e, k)?;
                        self.emit(Op::DefProp(this, k, v));
                        self.emit(Op::Target(DP_ENUM | if anon { DP_NAME } else { 0 }));
                    }
                    Key::Private(p) => {
                        let k = self.tmp()?;
                        let r = self.resolve(p)?;
                        self.get_ref(&r, p, k, false)?;
                        self.emit(Op::DefProp(this, k, v));
                        self.emit(Op::Target(DP_PRIV));
                    }
                }
            }
            &Node::StaticBlock(f) => {
                let base = self.tmps(2)?;
                self.closure(f, base, None)?;
                let home = self.resolve(K_HOME)?;
                let t = self.tmp()?;
                self.get_ref(&home, K_HOME, t, false)?;
                self.emit(Op::SetHome(base, t));
                let this = self.resolve(K_THIS)?;
                self.get_ref(&this, K_THIS, base + 1, false)?;
                self.release(t);
                self.emit(Op::Call(base, 0, base));
            }
            _ => return err(self.ast.pos(n), "Unsupported statement"),
        }
        Ok(())
    }

    /// Liga el valor de cada iteracion de for-in/for-of.
    fn for_binding(&mut self, lhs: N, v: R) -> CResult<()> {
        match self.ast.get(lhs) {
            Node::Var(kind, d) => self.bind(d[0].0, v, Some(*kind)),
            _ => self.bind(lhs, v, None),
        }
    }

    fn try_stmt(&mut self, block: N, param: N, handler: N, finalizer: N, scope: ScopeId) -> CResult<()> {
        self.reset_completion();
        let exc = self.tmp()?;
        let fin = if finalizer != NIL {
            let (kind, val) = (self.tmp()?, self.tmp()?);
            self.f().ctxs.push(Ctx::Finally { kind, val, entries: Vec::new(), exits: Vec::new() });
            Some((kind, val))
        } else {
            None
        };
        let outer_start = self.here();
        let start = self.here();
        self.stmt(block)?;
        let end = self.here();
        let mut after = Vec::new();
        if handler != NIL {
            after.push(self.jump());
            let target = self.here();
            self.f().out.handlers.push(Handler { start, end, target, reg: exc });
            self.enter_scope(scope)?;
            if param != NIL {
                self.bind(param, exc, Some(VarKind::Let))?;
            }
            self.stmt(handler)?;
            self.exit_scope();
        }
        let Some((kind, val)) = fin else {
            self.patch_all(after);
            return Ok(());
        };
        let outer_end = self.here();
        let (entries, exits) = match self.f().ctxs.pop() {
            Some(Ctx::Finally { entries, exits, .. }) => (entries, exits),
            _ => (Vec::new(), Vec::new()),
        };
        // Fin normal.
        self.patch_all(after);
        self.emit(Op::LoadInt(kind, 0));
        let normal = self.jump();
        // Excepcion en el bloque o en el catch.
        let target = self.here();
        self.f().out.handlers.push(Handler { start: outer_start, end: outer_end, target, reg: val });
        self.emit(Op::LoadInt(kind, 1));
        self.patch(normal);
        self.patch_all(entries);
        // El bloque finally no altera el valor de terminacion.
        let saved = match self.f().completion {
            Some(c) => {
                let s = self.tmp()?;
                self.emit(Op::Move(s, c));
                Some((s, c))
            }
            None => None,
        };
        self.stmt(finalizer)?;
        if let Some((s, c)) = saved {
            self.emit(Op::Move(c, s));
        }
        let not_throw = self.emit_t(Op::JKindNe(kind, 1));
        self.emit(Op::Throw(val));
        self.patch(not_throw);
        for (i, e) in exits.into_iter().enumerate() {
            let next = self.emit_t(Op::JKindNe(kind, i as R + 2));
            self.unwind(e)?;
            self.patch(next);
        }
        Ok(())
    }
}
