//! Compilacion de expresiones, patrones de desestructuracion y clases.

use crate::ast::*;
use crate::bytecode::*;
use crate::compiler::*;
use crate::lexer::*;

/// Referencia de asignacion ya evaluada, en registros.
enum Prepared {
    None,
    /// Variable dentro de un `with`, ya localizada.
    Var(Name, Res),
    Field(R, R),
    Elem(R, R),
    Priv(R, R),
    Super(R, R),
}

fn bin_op(op: BinOp, d: R, a: R, b: R) -> Op {
    use BinOp::*;
    match op {
        Add => Op::Add(d, a, b),
        Sub => Op::Sub(d, a, b),
        Mul => Op::Mul(d, a, b),
        Div => Op::Div(d, a, b),
        Mod => Op::Mod(d, a, b),
        Exp => Op::Exp(d, a, b),
        Shl => Op::Shl(d, a, b),
        Shr => Op::Shr(d, a, b),
        UShr => Op::UShr(d, a, b),
        BitAnd => Op::BitAnd(d, a, b),
        BitOr => Op::BitOr(d, a, b),
        BitXor => Op::BitXor(d, a, b),
        Lt => Op::Lt(d, a, b),
        Gt => Op::Gt(d, a, b),
        Le => Op::Le(d, a, b),
        Ge => Op::Ge(d, a, b),
        Eq => Op::Eq(d, a, b),
        Ne => Op::Ne(d, a, b),
        SEq => Op::SEq(d, a, b),
        SNe => Op::SNe(d, a, b),
        In => Op::In(d, a, b),
        InstanceOf | And | Or | Nullish => Op::InstanceOf(d, a, b),
    }
}

/// Version con entero inmediato a la derecha, si existe.
fn bin_op_imm(op: BinOp, d: R, a: R, i: i16) -> Option<Op> {
    use BinOp::*;
    Some(match op {
        Add => Op::AddI(d, a, i),
        Sub => Op::SubI(d, a, i),
        Mul => Op::MulI(d, a, i),
        Mod => Op::ModI(d, a, i),
        BitAnd => Op::AndI(d, a, i),
        BitOr => Op::OrI(d, a, i),
        Shl => Op::ShlI(d, a, i),
        Shr => Op::ShrI(d, a, i),
        UShr => Op::UShrI(d, a, i),
        _ => return None,
    })
}

impl Compiler<'_> {
    fn small_int(&self, n: N) -> Option<i16> {
        match self.ast.get(n) {
            &Node::Num(v) if v.trunc() == v && v.abs() < 30000.0 && !(v == 0.0 && v.is_sign_negative()) => Some(v as i16),
            _ => None,
        }
    }

    /// Longitud de la espina izquierda de una cadena logica (acotada).
    fn logical_depth(&self, mut n: N) -> u32 {
        let mut d = 0;
        while let &Node::Logical(_, a, _) = self.ast.get(n) {
            d += 1;
            if d > 24 {
                break;
            }
            n = a;
        }
        d
    }

    /// Salta (destinos devueltos) si `n` es falso (`when` = false) o verdadero.
    #[doc(hidden)] // interno de rsm-js
    pub fn cond_jump(&mut self, n: N, when: bool) -> CResult<Vec<usize>> {
        let m = self.mark();
        let out = match *self.ast.get(n) {
            Node::Unary(UnOp::Not, x) => self.cond_jump(x, !when)?,
            Node::Logical(op @ (BinOp::And | BinOp::Or), a, b) if self.logical_depth(n) <= 24 => {
                if (op == BinOp::And) != when {
                    // and/falso u or/verdadero: cualquiera de los dos salta.
                    let mut v = self.cond_jump(a, when)?;
                    v.extend(self.cond_jump(b, when)?);
                    v
                } else {
                    let skip = self.cond_jump(a, !when)?;
                    let v = self.cond_jump(b, when)?;
                    self.patch_all(skip);
                    v
                }
            }
            Node::Binary(op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::SEq | BinOp::SNe | BinOp::Eq | BinOp::Ne), a, b) => {
                self.at(n);
                let x = self.operand_before(a, b)?;
                if let Some(i) = self.small_int(b)
                    && !matches!(op, BinOp::Eq | BinOp::Ne)
                {
                    let j = match (op, when) {
                        (BinOp::Lt, true) => Op::JLtI(x, i),
                        (BinOp::Lt, false) => Op::JNLtI(x, i),
                        (BinOp::Le, true) => Op::JLeI(x, i),
                        (BinOp::Le, false) => Op::JNLeI(x, i),
                        (BinOp::Gt, true) => Op::JGtI(x, i),
                        (BinOp::Gt, false) => Op::JNGtI(x, i),
                        (BinOp::Ge, true) => Op::JGeI(x, i),
                        (BinOp::Ge, false) => Op::JNGeI(x, i),
                        (BinOp::SEq, true) | (BinOp::SNe, false) => Op::JSEqI(x, i),
                        _ => Op::JSNeI(x, i),
                    };
                    self.release(m);
                    return Ok(vec![self.emit_t(j)]);
                }
                let (y, _) = self.operand(b)?;
                let j = match (op, when) {
                    (BinOp::Lt, true) => Op::JLt(x, y),
                    (BinOp::Lt, false) => Op::JNLt(x, y),
                    (BinOp::Le, true) => Op::JLe(x, y),
                    (BinOp::Le, false) => Op::JNLe(x, y),
                    (BinOp::Gt, true) => Op::JGt(x, y),
                    (BinOp::Gt, false) => Op::JNGt(x, y),
                    (BinOp::Ge, true) => Op::JGe(x, y),
                    (BinOp::Ge, false) => Op::JNGe(x, y),
                    (BinOp::SEq, true) | (BinOp::SNe, false) => Op::JSEq(x, y),
                    (BinOp::SEq, false) | (BinOp::SNe, true) => Op::JSNe(x, y),
                    (BinOp::Eq, true) | (BinOp::Ne, false) => Op::JEq(x, y),
                    _ => Op::JNe(x, y),
                };
                vec![self.emit_t(j)]
            }
            _ => {
                let (r, _) = self.operand(n)?;
                vec![self.emit(if when { Op::JTrue(r, 0) } else { Op::JFalse(r, 0) })]
            }
        };
        self.release(m);
        Ok(out)
    }

    /// Expresion con `&&` u `||` cuyo valor siempre es booleano.
    fn is_bool_logic(&self, n: N, depth: u32) -> bool {
        let leaf = |x: N| match self.ast.get(x) {
            Node::Binary(op, ..) => matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::SEq | BinOp::SNe | BinOp::Eq | BinOp::Ne),
            Node::Unary(op, _) => *op == UnOp::Not,
            _ => depth < 16 && self.is_bool_logic(x, depth + 1),
        };
        matches!(self.ast.get(n), &Node::Logical(BinOp::And | BinOp::Or, a, b) if leaf(b) && leaf(a))
    }

    /// Registro de la variable `name` si es local, no necesita comprobacion y admite escritura.
    fn writable_reg(&mut self, name: Name) -> CResult<Option<R>> {
        let res = self.resolve(name)?;
        Ok(match res.r {
            Ref::Reg(r) if !res.chk && !matches!(res.kind, DeclKind::Const | DeclKind::FuncName | DeclKind::Import) => Some(r),
            _ => None,
        })
    }
    /// Objeto y clave de un acceso indexado; sobreviven a la evaluacion de `value`.
    fn index_ref(&mut self, o: N, i: N, value: N) -> CResult<(R, R)> {
        let mut r = self.operand_before(o, i)?;
        if !self.plain(value, &mut 32, true) {
            let t = self.tmp()?;
            self.emit(Op::Move(t, r));
            r = t;
        }
        Ok((r, self.operand_before(i, value)?))
    }

    /// Evalua `n` solo por sus efectos.
    #[doc(hidden)] // interno de rsm-js
    pub fn expr_void(&mut self, n: N) -> CResult<()> {
        self.enter()?;
        let m = self.mark();
        self.at(n);
        let r = self.expr_void_inner(n);
        self.release(m);
        self.leave();
        r
    }
    fn expr_void_inner(&mut self, n: N) -> CResult<()> {
        match *self.ast.get(n) {
            Node::Update(_, inc, target) => {
                let step = |d: R, s: R| if inc { Op::Inc(d, s) } else { Op::Dec(d, s) };
                match *self.ast.get(target) {
                    Node::Ident(name) => {
                        if let Some(r) = self.writable_reg(name)? {
                            self.emit(step(r, r));
                            return Ok(());
                        }
                    }
                    Node::Member(o, name, _) => {
                        let (r, _) = self.operand(o)?;
                        let k = self.key(name)?;
                        let t = self.tmp()?;
                        self.emit(Op::GetField(t, r, k));
                        self.emit(step(t, t));
                        self.emit(Op::SetField(r, k, t));
                        return Ok(());
                    }
                    _ => {}
                }
            }
            Node::Assign(target, value) => match *self.ast.get(target) {
                Node::Ident(name) => {
                    if let Some(r) = self.writable_reg(name)? {
                        let infer = if self.ast.is_paren(target) { None } else { Some(name) };
                        return self.expr_to_var(value, r, infer);
                    }
                }
                Node::Member(o, name, _) => {
                    let r = self.operand_before(o, value)?;
                    let (v, _) = self.operand(value)?;
                    self.at(target);
                    let k = self.key(name)?;
                    self.emit(Op::SetField(r, k, v));
                    return Ok(());
                }
                Node::Index(o, i, _) => {
                    let (r, k) = self.index_ref(o, i, value)?;
                    let (v, _) = self.operand(value)?;
                    self.at(target);
                    self.emit(Op::SetElem(r, k, v));
                    return Ok(());
                }
                _ => {}
            },
            Node::OpAssign(op, target, value) if !matches!(op, BinOp::And | BinOp::Or | BinOp::Nullish) => {
                if let Node::Ident(name) = *self.ast.get(target)
                    && let Some(r) = self.writable_reg(name)?
                    && self.plain(value, &mut 32, true)
                {
                    if let Some(o) = self.small_int(value).and_then(|i| bin_op_imm(op, r, r, i)) {
                        self.emit(o);
                    } else {
                        let (v, _) = self.operand(value)?;
                        self.at(target);
                        self.emit(bin_op(op, r, r, v));
                    }
                    return Ok(());
                }
            }
            Node::Logical(op @ (BinOp::And | BinOp::Or), a, b) if self.logical_depth(n) <= 24 => {
                let skip = self.cond_jump(a, op == BinOp::Or)?;
                self.expr_void(b)?;
                self.patch_all(skip);
                return Ok(());
            }
            Node::Cond(c, a, b) => {
                let jf = self.cond_jump(c, false)?;
                self.expr_void(a)?;
                let end = self.jump();
                self.patch_all(jf);
                self.expr_void(b)?;
                self.patch(end);
                return Ok(());
            }
            Node::Unary(UnOp::Not | UnOp::Void, e) => return self.expr_void(e),
            Node::Seq(ref items) => {
                for &e in items.iter() {
                    self.expr_void(e)?;
                }
                return Ok(());
            }
            _ => {}
        }
        let t = self.tmp()?;
        self.expr(n, t)
    }

    /// Evalua `n` y deja el valor en la variable local de registro `r`.
    fn expr_to_var(&mut self, n: N, r: R, name: Option<Name>) -> CResult<()> {
        let anon_fn = matches!(self.ast.get(n), Node::Func(_) | Node::Class(_));
        if self.safe_direct(n) && !anon_fn {
            return self.expr(n, r);
        }
        let t = self.tmp()?;
        self.named(n, t, name)?;
        self.emit(Op::Move(r, t));
        self.release(t);
        Ok(())
    }

    /// Asigna a la variable `name` el valor de `value` y deja el resultado tambien en `dst`.
    fn assign_ident(&mut self, name: Name, value: N, dst: R, infer: bool) -> CResult<()> {
        let res = self.resolve(name)?;
        let infer = if infer { Some(name) } else { None };
        if let Ref::Reg(r) = res.r
            && !res.chk
            && !matches!(res.kind, DeclKind::Const | DeclKind::FuncName | DeclKind::Import)
        {
            self.expr_to_var(value, r, infer)?;
            if dst != r {
                self.emit(Op::Move(dst, r));
            }
            return Ok(());
        }
        let res = self.pin(res, name)?;
        self.named(value, dst, infer)?;
        self.set_ref(&res, name, dst)
    }

    fn load_key(&mut self, key: Key, dst: R) -> CResult<()> {
        match key {
            Key::Name(n) => self.load_str(dst, n),
            Key::Num(v) => self.load_num(dst, v),
            Key::Computed(e) => {
                self.expr(e, dst)?;
                self.emit(Op::ToKey(dst, dst));
            }
            Key::Private(n) => {
                let res = self.resolve(n)?;
                self.get_ref(&res, n, dst, false)?;
            }
        }
        Ok(())
    }

    /// Registros (objeto base, this) para accesos a `super`.
    fn super_pair(&mut self) -> CResult<R> {
        let p = self.tmps(2)?;
        let home = self.resolve(K_HOME)?;
        self.get_ref(&home, K_HOME, p, false)?;
        let this = self.resolve(K_THIS)?;
        self.get_ref(&this, K_THIS, p + 1, false)?;
        Ok(p)
    }
    /// Evalua la clave de `super.x` o `super[e]` y fija el objeto base. Con
    /// `convert`, la clave se convierte ya (accesos dobles de lectura y escritura).
    fn super_ref(&mut self, target: N, convert: bool) -> CResult<(R, R)> {
        let p = self.super_pair()?;
        let k = self.tmp()?;
        match *self.ast.get(target) {
            Node::SuperMember(name) => self.load_str(k, name),
            Node::SuperIndex(i) => self.expr(i, k)?,
            _ => {}
        }
        self.emit(Op::SuperBase(p));
        if convert {
            self.emit(Op::ToKey(k, k));
        }
        Ok((p, k))
    }

    /// Argumentos en registros contiguos desde `base`. Devuelve Some(n) o None si hay spread
    /// (entonces quedan en un array en `base`).
    fn args(&mut self, args: &[N], base_hint: Option<R>) -> CResult<Option<u16>> {
        let spread = args.iter().any(|&a| matches!(self.ast.get(a), Node::Spread(_)));
        if spread {
            let arr = match base_hint {
                Some(r) => r,
                None => self.tmp()?,
            };
            self.emit(Op::NewArr(arr, 0));
            let m = self.mark();
            for &a in args {
                let t = self.tmp()?;
                if let &Node::Spread(e) = self.ast.get(a) {
                    self.expr(e, t)?;
                    self.emit(Op::ArrSpread(arr, t));
                } else {
                    self.expr(a, t)?;
                    self.emit(Op::ArrPush(arr, t));
                }
                self.release(m);
            }
            return Ok(None);
        }
        if args.len() > 0x7FFF {
            return err(self.f().cur_pos, "Too many arguments");
        }
        for &a in args {
            let t = self.tmp()?;
            self.expr(a, t)?;
        }
        Ok(Some(args.len() as u16))
    }

    /// Deja la funcion en `base` y su `this` en `base + 1`, siempre que no sea undefined:
    /// entonces no lo escribe y devuelve `true`.
    fn callee(&mut self, n: N, base: R) -> CResult<bool> {
        match self.ast.get(n) {
            &Node::Member(o, name, opt) => {
                let m = self.mark();
                let r = if let Node::Ident(_) = self.ast.get(o) {
                    self.operand(o)?.0
                } else {
                    self.expr(o, base + 1)?;
                    base + 1
                };
                if opt {
                    self.opt_exit(r);
                }
                self.at(n);
                let k = self.key(name)?;
                self.emit(Op::GetMethod(base, r, k));
                self.release(m);
            }
            &Node::Index(o, i, opt) => {
                self.expr(o, base + 1)?;
                if opt {
                    self.opt_exit(base + 1);
                }
                let m = self.mark();
                let (k, _) = self.operand(i)?;
                self.at(n);
                self.emit(Op::GetElem(base, base + 1, k));
                self.release(m);
            }
            &Node::PrivMember(o, name, opt) => {
                self.expr(o, base + 1)?;
                if opt {
                    self.opt_exit(base + 1);
                }
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                self.at(n);
                self.emit(Op::GetPriv(base, base + 1, k));
                self.release(k);
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(n, false)?;
                self.emit(Op::GetSuper(base, k, p));
                self.emit(Op::Move(base + 1, p + 1));
                self.release(p);
            }
            &Node::OptChain(inner) => {
                self.f().opt_exits.push(Vec::new());
                if self.callee(inner, base)? {
                    self.emit(Op::LoadUndef(base + 1));
                }
                let exits = self.f().opt_exits.pop().unwrap_or_default();
                if !exits.is_empty() {
                    let end = self.jump();
                    self.patch_all(exits);
                    self.emit(Op::LoadUndef(base));
                    self.emit(Op::LoadUndef(base + 1));
                    self.patch(end);
                }
            }
            &Node::Ident(name) if name >= RESERVED => {
                let res = self.resolve(name)?;
                return self.callee_ref(&res, name, base);
            }
            _ => {
                self.expr(n, base)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn callee_ref(&mut self, res: &Res, name: Name, base: R) -> CResult<bool> {
        if let Ref::With(o, inner) = &res.r {
            // Dentro de `with`, el objeto es el `this` de la llamada.
            let obj = Res { r: (**o).clone(), kind: DeclKind::Var, chk: false };
            self.get_ref(&obj, K_WITHOBJ, base + 1, false)?;
            let t = self.tmp()?;
            let k = self.key(name)?;
            self.emit(Op::WithHas(t, base + 1, k));
            let j = self.emit(Op::JFalse(t, 0));
            self.emit(Op::WithGet(base, base + 1, k));
            let end = self.jump();
            self.patch(j);
            if self.callee_ref(inner, name, base)? {
                self.emit(Op::LoadUndef(base + 1));
            }
            self.patch(end);
            self.release(t);
            return Ok(false);
        }
        self.get_ref(res, name, base, false)?;
        Ok(true)
    }
    /// Si `r` es nulo o indefinido, abandona la cadena opcional en curso.
    fn opt_exit(&mut self, r: R) {
        let j = self.emit(Op::JNullish(r, 0));
        if let Some(v) = self.f().opt_exits.last_mut() {
            v.push(j);
        }
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn expr(&mut self, n: N, dst: R) -> CResult<()> {
        self.enter()?;
        let r = self.expr_inner(n, dst);
        self.leave();
        r
    }

    fn bin_emit(&mut self, op: BinOp, dst: R, x: R, b: N, node: N) -> CResult<()> {
        let m = self.mark();
        if let Some(o) = self.small_int(b).and_then(|i| bin_op_imm(op, dst, x, i)) {
            self.at(node);
            self.emit(o);
        } else {
            let (y, _) = self.operand(b)?;
            self.at(node);
            self.emit(bin_op(op, dst, x, y));
        }
        self.release(m);
        Ok(())
    }

    fn expr_inner(&mut self, n: N, dst: R) -> CResult<()> {
        let m = self.mark();
        self.at(n);
        match self.ast.get(n) {
            &Node::Num(v) => self.load_num(dst, v),
            &Node::Str(s) => self.load_str(dst, s),
            &Node::BigInt(s) => {
                self.unit.consts.push(Const::BigInt(self.names.list[s as usize].clone()));
                let c = self.unit.consts.len() as u32 - 1;
                self.emit(Op::LoadConst(dst, c));
            }
            Node::Null => {
                self.emit(Op::LoadNull(dst));
            }
            Node::True => {
                self.emit(Op::LoadBool(dst, true));
            }
            Node::False => {
                self.emit(Op::LoadBool(dst, false));
            }
            &Node::Regex(p, f) => {
                self.unit.consts.push(Const::Str(self.names.list[p as usize].clone()));
                self.unit.consts.push(Const::Str(self.names.list[f as usize].clone()));
                let c = self.unit.consts.len() as u32 - 2;
                self.emit(Op::RegExp(dst, c));
            }
            Node::Template(strs, exprs) => {
                let n = strs.len() + exprs.len();
                if n > 0x7FFF {
                    return err(self.f().cur_pos, "Template literal is too large");
                }
                let base = self.tmps(n)?;
                let mut k = 0;
                for (i, &s) in strs.iter().enumerate() {
                    if s != K_EMPTY || n == 1 {
                        self.load_str(base + k, s);
                        k += 1;
                    }
                    if let Some(&e) = exprs.get(i) {
                        let top = self.mark();
                        self.expr(e, base + k)?;
                        self.release(top);
                        self.emit(Op::ToStr(base + k, base + k));
                        k += 1;
                    }
                }
                self.emit(Op::Concat(dst, base, k));
            }
            Node::Tagged(tag, strs, exprs) => {
                let base = self.tmps(3)?;
                if self.callee(*tag, base)? {
                    self.emit(Op::LoadUndef(base + 1));
                }
                let tpl: Vec<(Option<u32>, u32)> = strs.iter().map(|&(c, r)| (if c == NO_COOKED { None } else { Some(self.cstr(c)) }, self.cstr(r))).collect();
                let f = self.f();
                f.out.templates.push(tpl);
                let idx = f.out.templates.len() as u32 - 1;
                self.emit(Op::Template(base + 2, idx));
                for &e in exprs.iter() {
                    let t = self.tmp()?;
                    self.expr(e, t)?;
                }
                self.at(n);
                self.emit(Op::Call(base, exprs.len() as u16 + 1, dst));
            }
            &Node::Ident(name) => {
                let res = self.resolve(name)?;
                self.get_ref(&res, name, dst, false)?;
            }
            Node::This => {
                let res = self.resolve(K_THIS)?;
                self.get_ref(&res, K_THIS, dst, false)?;
            }
            Node::NewTarget => {
                let res = self.resolve(K_NEWTARGET)?;
                self.get_ref(&res, K_NEWTARGET, dst, false)?;
            }
            Node::ImportMeta => {
                self.emit(Op::ImportMeta(dst));
            }
            &Node::ImportCall(e, options) => {
                let m = self.mark();
                let t = self.tmps(2)?;
                self.expr(e, t)?;
                if options == NIL {
                    self.emit(Op::LoadUndef(t + 1));
                } else {
                    self.expr(options, t + 1)?;
                }
                self.at(n);
                self.emit(Op::DynImport(dst, t, t + 1));
                self.release(m);
            }
            Node::Array(items) => {
                let arr = self.work_reg(dst)?;
                self.emit(Op::NewArr(arr, items.len().min(1 << 16) as u32));
                let top = self.mark();
                for &i in items.iter() {
                    match self.ast.get(i) {
                        Node::Hole => {
                            self.emit(Op::ArrHole(arr));
                        }
                        &Node::Spread(e) => {
                            let t = self.tmp()?;
                            self.expr(e, t)?;
                            self.emit(Op::ArrSpread(arr, t));
                        }
                        _ => {
                            let (t, _) = self.operand(i)?;
                            self.emit(Op::ArrPush(arr, t));
                        }
                    }
                    self.release(top);
                }
                self.move_to(dst, arr);
            }
            Node::Object(props) => self.object(props, dst)?,
            &Node::Func(f) => self.closure(f, dst, None)?,
            Node::Block(scope, body) => {
                // Expresion de funcion cuyo nombre propio esta capturado.
                self.enter_scope(*scope)?;
                if let Some(&Node::Func(f)) = body.first().map(|&b| self.ast.get(b)) {
                    let t = self.tmp()?;
                    self.closure(f, t, None)?;
                    if let Some(name) = self.ast.funcs[f as usize].name {
                        self.init_var(name, t)?;
                    }
                    self.emit(Op::Move(dst, t));
                }
                self.exit_scope();
            }
            Node::Class(c) => self.class(c, dst, None)?,
            &Node::Unary(op, e) => self.unary(op, e, dst)?,
            &Node::Update(prefix, inc, target) => self.update(prefix, inc, target, dst)?,
            Node::Binary(..) => {
                // La espina izquierda (a + b + c + ...) se recorre en bucle.
                let mut spine = Vec::new();
                let mut cur = n;
                while let &Node::Binary(op, a, b) = self.ast.get(cur) {
                    spine.push((op, b, cur));
                    cur = a;
                }
                let Some((op, b, node)) = spine.pop() else { return Ok(()) };
                let x = self.operand_before(cur, b)?;
                if spine.is_empty() {
                    self.bin_emit(op, dst, x, b, node)?;
                } else {
                    let acc = self.tmp()?;
                    self.bin_emit(op, acc, x, b, node)?;
                    while let Some((op, b, node)) = spine.pop() {
                        let target = if spine.is_empty() { dst } else { acc };
                        self.bin_emit(op, target, acc, b, node)?;
                    }
                }
            }
            Node::Logical(..) if self.logical_depth(n) <= 24 && self.is_bool_logic(n, 0) => {
                let no = self.cond_jump(n, false)?;
                self.emit(Op::LoadBool(dst, true));
                let end = self.jump();
                self.patch_all(no);
                self.emit(Op::LoadBool(dst, false));
                self.patch(end);
            }
            Node::Logical(..) => {
                let mut spine = Vec::new();
                let mut cur = n;
                while let &Node::Logical(op, a, b) = self.ast.get(cur) {
                    spine.push((op, b));
                    cur = a;
                }
                let t = self.work_reg(dst)?;
                self.expr(cur, t)?;
                while let Some((op, b)) = spine.pop() {
                    let j = self.emit(match op {
                        BinOp::And => Op::JFalse(t, 0),
                        BinOp::Or => Op::JTrue(t, 0),
                        _ => Op::JNotNullish(t, 0),
                    });
                    self.expr(b, t)?;
                    self.patch(j);
                }
                self.move_to(dst, t);
            }
            &Node::Assign(target, value) => self.assign(target, value, dst)?,
            &Node::OpAssign(op, target, value) => self.op_assign(op, target, value, dst)?,
            Node::Cond(..) => {
                // Los ternarios encadenados por la rama else se compilan en bucle.
                let t = self.work_reg(dst)?;
                let mut ends = Vec::new();
                let mut cur = n;
                while let &Node::Cond(c, a, b) = self.ast.get(cur) {
                    let jf = self.cond_jump(c, false)?;
                    self.expr(a, t)?;
                    ends.push(self.jump());
                    self.patch_all(jf);
                    cur = b;
                }
                self.expr(cur, t)?;
                self.patch_all(ends);
                self.move_to(dst, t);
            }
            Node::Call(callee, args, opt) => {
                // La llamada se situa donde V8: en el nombre llamado (`f()`, `a.f()`), o en el
                // parentesis si es otra expresion.
                let at = if matches!(self.ast.get(*callee), Node::Ident(_) | Node::Member(..) | Node::PrivMember(..)) { *callee } else { n };
                let base = self.tmps(2)?;
                if at != n {
                    self.at(at);
                }
                let no_this = self.callee(*callee, base)?;
                if *opt {
                    self.opt_exit(base);
                }
                let is_eval = matches!(self.ast.get(*callee), Node::Ident(K_EVAL)) && !self.ast.is_paren(*callee) && !*opt;
                if no_this && (is_eval || args.iter().any(|&a| matches!(self.ast.get(a), Node::Spread(_)))) {
                    self.emit(Op::LoadUndef(base + 1));
                }
                match self.args(args, None)? {
                    Some(argc) if no_this && !is_eval => {
                        self.at(at);
                        self.emit(Op::CallU(base, argc, dst));
                    }
                    Some(argc) => {
                        self.at(at);
                        if is_eval {
                            let site = self.eval_site()?;
                            self.emit(Op::CallEval(base, argc, dst));
                            self.emit(Op::Target(site));
                        } else {
                            self.emit(Op::Call(base, argc, dst));
                        }
                    }
                    None if is_eval => {
                        self.at(at);
                        let site = self.eval_site()?;
                        self.emit(Op::CallEval(base, EVAL_SPREAD, dst));
                        self.emit(Op::Target(site));
                    }
                    None => {
                        self.at(at);
                        self.emit(Op::CallArr(base, dst));
                    }
                }
            }
            Node::New(callee, args) => {
                let base = self.tmp()?;
                self.expr(*callee, base)?;
                match self.args(args, None)? {
                    Some(argc) => {
                        self.at(n);
                        self.emit(Op::New(base, argc, dst));
                    }
                    None => {
                        self.at(n);
                        self.emit(Op::NewArgs(base, dst));
                    }
                }
            }
            &Node::Member(o, name, opt) => {
                let (r, _) = self.operand(o)?;
                if opt {
                    self.opt_exit(r);
                }
                self.at(n);
                self.get_field(dst, r, name)?;
            }
            &Node::Index(o, i, opt) => {
                let r = self.operand_before(o, i)?;
                if opt {
                    self.opt_exit(r);
                }
                let (k, _) = self.operand(i)?;
                self.at(n);
                self.emit(Op::GetElem(dst, r, k));
            }
            &Node::PrivMember(o, name, opt) => {
                let (r, _) = self.operand(o)?;
                if opt {
                    self.opt_exit(r);
                }
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                self.at(n);
                self.emit(Op::GetPriv(dst, r, k));
            }
            &Node::OptChain(inner) => {
                self.f().opt_exits.push(Vec::new());
                let t = self.work_reg(dst)?;
                self.expr(inner, t)?;
                let exits = self.f().opt_exits.pop().unwrap_or_default();
                let end = self.jump();
                self.patch_all(exits);
                self.emit(Op::LoadUndef(t));
                self.patch(end);
                self.move_to(dst, t);
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(n, false)?;
                self.emit(Op::GetSuper(dst, k, p));
            }
            Node::SuperCall(args) => {
                let base = self.tmps(2)?;
                let active = self.resolve(K_FUNC)?;
                self.get_ref(&active, K_FUNC, base + 1, false)?;
                self.emit(Op::SuperCtor(base, base + 1));
                let nt = self.resolve(K_NEWTARGET)?;
                self.get_ref(&nt, K_NEWTARGET, base + 1, false)?;
                let r = self.tmp()?;
                match self.args(args, Some(r))? {
                    Some(argc) => {
                        // Los argumentos empiezan en `r`, que se reservo de mas: se compacta.
                        self.at(n);
                        for i in 0..argc {
                            self.emit(Op::Move(r + i, r + i + 1));
                        }
                        self.emit(Op::SuperCall(base, argc, r));
                    }
                    None => {
                        self.at(n);
                        self.emit(Op::SuperArr(base, r));
                    }
                }
                // `this` debe estar sin inicializar.
                let this = self.resolve(K_THIS)?;
                let t = self.tmp()?;
                let plain = Res { chk: false, ..this.clone() };
                self.get_ref(&plain, K_THIS, t, false)?;
                let j = self.emit(Op::JEmpty(t, 0));
                self.emit(Op::ThrowErr(0));
                self.patch(j);
                let init = Res { chk: false, kind: DeclKind::Var, ..this };
                self.set_ref(&init, K_THIS, r)?;
                let func = self.resolve(K_FUNC)?;
                self.get_ref(&func, K_FUNC, t, false)?;
                self.emit(Op::InitFields(t, r));
                self.emit(Op::Move(dst, r));
            }
            Node::Seq(items) => {
                for (i, &e) in items.iter().enumerate() {
                    if i + 1 == items.len() {
                        self.expr(e, dst)?;
                    } else {
                        self.expr_void(e)?;
                    }
                }
            }
            &Node::Yield(e) => {
                let t = self.tmp()?;
                if e == NIL {
                    self.emit(Op::LoadUndef(t));
                } else {
                    self.expr(e, t)?;
                }
                let is_async = self.f().is_async;
                if is_async {
                    self.emit(Op::Await(t, t));
                }
                let next = self.emit_t(Op::Yield(t, t));
                // Reanudado con return(): se sale como un `return`.
                if is_async {
                    self.emit(Op::Await(t, t));
                }
                self.unwind(Exit::Return(t))?;
                self.patch(next);
                self.emit(Op::Move(dst, t));
            }
            &Node::YieldStar(e) => self.yield_star(e, dst)?,
            &Node::Await(e) => {
                let (t, _) = self.operand(e)?;
                self.at(n);
                self.emit(Op::Await(dst, t));
            }
            &Node::PrivIn(name, o) => {
                let (r, _) = self.operand(o)?;
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                self.emit(Op::HasPriv(dst, r, k));
            }
            Node::CoverInit(..) => return err(self.ast.pos(n), "Invalid shorthand property initializer"),
            _ => return err(self.ast.pos(n), "Unexpected token"),
        }
        self.release(m);
        Ok(())
    }

    fn yield_star(&mut self, e: N, dst: R) -> CResult<()> {
        let is_async = self.f().is_async;
        let r = self.tmps(5)?;
        let t = self.tmp()?;
        self.expr(e, t)?;
        self.emit(if is_async { Op::GetAsyncIter(r, t) } else { Op::GetIter(r, t) });
        self.emit(Op::LoadUndef(r + 2));
        self.emit(Op::LoadInt(r + 3, 0));
        let top = self.here();
        let no_return = self.emit_t(Op::DelegateCall(r));
        if is_async {
            self.emit(Op::Await(r + 4, r + 4));
        }
        let done = self.emit_t(Op::DelegateCheck(r));
        self.emit(Op::DelegateYield(r));
        self.emit(Op::Loop(top));
        // Sin metodo return: se devuelve el valor recibido.
        self.patch(no_return);
        if is_async {
            self.emit(Op::Await(r + 2, r + 2));
        }
        self.unwind(Exit::Return(r + 2))?;
        self.patch(done);
        let not_ret = self.emit_t(Op::JKindNe(r + 3, 2));
        self.unwind(Exit::Return(r + 4))?;
        self.patch(not_ret);
        self.emit(Op::Move(dst, r + 4));
        Ok(())
    }

    fn unary(&mut self, op: UnOp, e: N, dst: R) -> CResult<()> {
        match op {
            UnOp::Delete => return self.delete(e, dst),
            UnOp::TypeOf => {
                if let &Node::Ident(name) = self.ast.get(e) {
                    let res = self.resolve(name)?;
                    self.get_ref(&res, name, dst, true)?;
                    self.emit(Op::TypeOf(dst, dst));
                    return Ok(());
                }
            }
            UnOp::Void => {
                let t = self.tmp()?;
                self.expr(e, t)?;
                self.emit(Op::LoadUndef(dst));
                return Ok(());
            }
            UnOp::Neg => {
                if let &Node::Num(v) = self.ast.get(e) {
                    self.load_num(dst, -v);
                    return Ok(());
                }
            }
            _ => {}
        }
        let (r, _) = self.operand(e)?;
        self.emit(match op {
            UnOp::Neg => Op::Neg(dst, r),
            UnOp::Plus => Op::Plus(dst, r),
            UnOp::Not => Op::Not(dst, r),
            UnOp::BitNot => Op::BitNot(dst, r),
            _ => Op::TypeOf(dst, r),
        });
        Ok(())
    }

    fn delete(&mut self, e: N, dst: R) -> CResult<()> {
        match self.ast.get(e) {
            &Node::Member(o, name, opt) => {
                let (r, _) = self.operand(o)?;
                if opt {
                    self.opt_exit(r);
                }
                let k = self.tmp()?;
                self.load_str(k, name);
                self.emit(Op::Delete(dst, r, k));
            }
            &Node::Index(o, i, opt) => {
                let r = self.operand_before(o, i)?;
                if opt {
                    self.opt_exit(r);
                }
                let (k, _) = self.operand(i)?;
                self.emit(Op::Delete(dst, r, k));
            }
            &Node::OptChain(inner) => {
                self.f().opt_exits.push(Vec::new());
                self.delete(inner, dst)?;
                let exits = self.f().opt_exits.pop().unwrap_or_default();
                let end = self.jump();
                self.patch_all(exits);
                self.emit(Op::LoadBool(dst, true));
                self.patch(end);
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                self.emit(Op::ThrowErr(1));
            }
            &Node::Ident(name) => {
                let res = self.resolve(name)?;
                self.delete_ref(&res, name, dst)?;
            }
            _ => {
                let t = self.tmp()?;
                self.expr(e, t)?;
                self.emit(Op::LoadBool(dst, true));
            }
        }
        Ok(())
    }
    fn delete_ref(&mut self, res: &Res, name: Name, dst: R) -> CResult<()> {
        match &res.r {
            Ref::Global => {
                let c = self.cstr(name);
                self.emit(Op::DelGlobal(dst, c));
            }
            Ref::With(o, inner) => {
                let t = self.tmps(3)?;
                let obj = Res { r: (**o).clone(), kind: DeclKind::Var, chk: false };
                self.get_ref(&obj, K_WITHOBJ, t, false)?;
                self.load_str(t + 1, name);
                let k = self.key(name)?;
                self.emit(Op::WithHas(t + 2, t, k));
                let j = self.emit(Op::JFalse(t + 2, 0));
                self.emit(Op::Delete(dst, t, t + 1));
                let end = self.jump();
                self.patch(j);
                self.delete_ref(inner, name, dst)?;
                self.patch(end);
            }
            _ => {
                self.emit(Op::LoadBool(dst, false));
            }
        }
        Ok(())
    }

    fn update(&mut self, prefix: bool, inc: bool, target: N, dst: R) -> CResult<()> {
        let step = |d: R, s: R| if inc { Op::Inc(d, s) } else { Op::Dec(d, s) };
        // old: valor numerico previo; new: valor nuevo.
        let old = self.tmp()?;
        let new = self.tmp()?;
        match self.ast.get(target) {
            &Node::Ident(name) => {
                let res = self.resolve(name)?;
                if let Ref::Reg(r) = res.r
                    && !res.chk
                    && !matches!(res.kind, DeclKind::Const | DeclKind::FuncName | DeclKind::Import)
                {
                    if prefix {
                        self.emit(step(r, r));
                        self.emit(Op::Move(dst, r));
                    } else if dst != r && self.work_reg(dst)? == dst {
                        self.emit(Op::ToNumeric(dst, r));
                        self.emit(step(r, dst));
                    } else {
                        self.emit(Op::ToNumeric(old, r));
                        self.emit(step(r, old));
                        self.emit(Op::Move(dst, old));
                    }
                    return Ok(());
                }
                let res = self.pin(res, name)?;
                self.get_ref(&res, name, old, false)?;
                self.emit(Op::ToNumeric(old, old));
                self.emit(step(new, old));
                self.set_ref(&res, name, new)?;
            }
            &Node::Member(o, name, _) => {
                let (r, _) = self.operand(o)?;
                let k = self.key(name)?;
                self.emit(Op::GetField(old, r, k));
                self.emit(Op::ToNumeric(old, old));
                self.emit(step(new, old));
                self.emit(Op::SetField(r, k, new));
            }
            &Node::Index(o, i, _) => {
                let r = self.operand_before(o, i)?;
                let k = self.tmp()?;
                self.expr(i, k)?;
                self.emit(Op::ToKeyOf(k, k, r));
                self.emit(Op::GetElem(old, r, k));
                self.emit(Op::ToNumeric(old, old));
                self.emit(step(new, old));
                self.emit(Op::SetElem(r, k, new));
            }
            &Node::PrivMember(o, name, _) => {
                let (r, _) = self.operand(o)?;
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                self.emit(Op::GetPriv(old, r, k));
                self.emit(Op::ToNumeric(old, old));
                self.emit(step(new, old));
                self.emit(Op::SetPriv(r, k, new));
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(target, true)?;
                self.emit(Op::GetSuper(old, k, p));
                self.emit(Op::ToNumeric(old, old));
                self.emit(step(new, old));
                self.emit(Op::SetSuper(k, new, p));
            }
            Node::Call(..) => self.call_target(target)?,
            _ => return err(self.ast.pos(target), "Invalid left-hand side expression in postfix operation"),
        }
        self.emit(Op::Move(dst, if prefix { new } else { old }));
        Ok(())
    }

    fn assign(&mut self, target: N, value: N, dst: R) -> CResult<()> {
        match self.ast.get(target) {
            &Node::Ident(name) => {
                // `(a) = function () {}` no nombra la funcion.
                let infer = !self.ast.is_paren(target);
                self.assign_ident(name, value, dst, infer)?;
            }
            &Node::Member(o, name, _) => {
                let r = self.operand_before(o, value)?;
                let (v, _) = self.operand(value)?;
                self.at(target);
                let k = self.key(name)?;
                self.emit(Op::SetField(r, k, v));
                self.emit(Op::Move(dst, v));
            }
            &Node::Index(o, i, _) => {
                let (r, k) = self.index_ref(o, i, value)?;
                let (v, _) = self.operand(value)?;
                self.at(target);
                self.emit(Op::SetElem(r, k, v));
                self.emit(Op::Move(dst, v));
            }
            &Node::PrivMember(o, name, _) => {
                let r = self.operand_before(o, value)?;
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                let v = self.tmp()?;
                self.expr(value, v)?;
                self.at(target);
                self.emit(Op::SetPriv(r, k, v));
                self.emit(Op::Move(dst, v));
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(target, false)?;
                let v = self.tmp()?;
                self.expr(value, v)?;
                self.emit(Op::SetSuper(k, v, p));
                self.emit(Op::Move(dst, v));
            }
            Node::ArrPat(_) | Node::ObjPat(..) => {
                let v = self.tmp()?;
                self.expr(value, v)?;
                self.bind(target, v, None)?;
                self.emit(Op::Move(dst, v));
            }
            Node::Call(..) => self.call_target(target)?,
            _ => return err(self.ast.pos(target), "Invalid left-hand side in assignment"),
        }
        Ok(())
    }

    /// Anexo B: una llamada como destino se evalua y despues lanza ReferenceError.
    fn call_target(&mut self, target: N) -> CResult<()> {
        let t = self.tmp()?;
        self.expr(target, t)?;
        self.emit(Op::ThrowErr(3));
        Ok(())
    }

    fn op_assign(&mut self, op: BinOp, target: N, value: N, dst: R) -> CResult<()> {
        let logical = matches!(op, BinOp::And | BinOp::Or | BinOp::Nullish);
        let cur = self.tmp()?;
        // Calcula el nuevo valor en `cur` a partir del actual; devuelve el salto de cortocircuito.
        let compute = |c: &mut Self, name: Option<Name>| -> CResult<Option<usize>> {
            if logical {
                let j = c.emit(match op {
                    BinOp::And => Op::JFalse(cur, 0),
                    BinOp::Or => Op::JTrue(cur, 0),
                    _ => Op::JNotNullish(cur, 0),
                });
                c.named(value, cur, name)?;
                return Ok(Some(j));
            }
            if let Some(o) = c.small_int(value).and_then(|i| bin_op_imm(op, cur, cur, i)) {
                c.emit(o);
                return Ok(None);
            }
            let (v, _) = c.operand(value)?;
            c.at(target);
            c.emit(bin_op(op, cur, cur, v));
            Ok(None)
        };
        let j = match self.ast.get(target) {
            &Node::Ident(name) => {
                let res = self.resolve(name)?;
                let res = self.pin(res, name)?;
                self.get_ref(&res, name, cur, false)?;
                let infer = if self.ast.is_paren(target) { None } else { Some(name) };
                let j = compute(self, infer)?;
                self.set_ref(&res, name, cur)?;
                j
            }
            &Node::Member(o, name, _) => {
                let r = self.operand_before(o, value)?;
                let k = self.key(name)?;
                self.emit(Op::GetField(cur, r, k));
                let j = compute(self, None)?;
                self.emit(Op::SetField(r, k, cur));
                j
            }
            &Node::Index(o, i, _) => {
                let (r, i) = self.index_ref(o, i, value)?;
                let k = self.tmp()?;
                self.emit(Op::ToKeyOf(k, i, r));
                self.emit(Op::GetElem(cur, r, k));
                let j = compute(self, None)?;
                self.emit(Op::SetElem(r, k, cur));
                j
            }
            &Node::PrivMember(o, name, _) => {
                let r = self.operand_before(o, value)?;
                let k = self.tmp()?;
                self.load_key(Key::Private(name), k)?;
                self.emit(Op::GetPriv(cur, r, k));
                let j = compute(self, None)?;
                self.emit(Op::SetPriv(r, k, cur));
                j
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(target, true)?;
                self.emit(Op::GetSuper(cur, k, p));
                let j = compute(self, None)?;
                self.emit(Op::SetSuper(k, cur, p));
                j
            }
            Node::Call(..) => {
                self.call_target(target)?;
                None
            }
            _ => return err(self.ast.pos(target), "Invalid left-hand side in assignment"),
        };
        if let Some(j) = j {
            self.patch(j);
        }
        self.emit(Op::Move(dst, cur));
        Ok(())
    }

    fn object(&mut self, props: &[Prop], dst: R) -> CResult<()> {
        let obj = self.work_reg(dst)?;
        self.emit(Op::NewObj(obj, props.iter().filter(|p| p.kind != PropKind::Spread).count().min(64) as u16));
        let top = self.mark();
        for p in props {
            let mut v = self.tmp()?;
            let is_fn = matches!(p.kind, PropKind::Method | PropKind::Get | PropKind::Set);
            match (p.kind, p.key) {
                (PropKind::Spread, _) => {
                    self.expr(p.value, v)?;
                    self.emit(Op::CopyProps(obj, v));
                }
                (PropKind::Init, Key::Name(K_PROTO)) => {
                    self.expr(p.value, v)?;
                    self.emit(Op::SetProto(obj, v));
                }
                (PropKind::Init | PropKind::Shorthand | PropKind::Method, Key::Name(_) | Key::Num(_)) => {
                    let k = match p.key {
                        Key::Name(n) => {
                            if let Node::Ident(_) = self.ast.get(p.value) {
                                v = self.operand(p.value)?.0;
                            } else {
                                self.named(p.value, v, Some(n))?;
                            }
                            self.key(n)?
                        }
                        Key::Num(x) => {
                            self.expr(p.value, v)?;
                            self.key_num(x)?
                        }
                        _ => 0,
                    };
                    if is_fn {
                        self.emit(Op::SetHome(v, obj));
                    }
                    self.emit(Op::DefField(obj, k, v));
                }
                _ => {
                    let k = self.tmp()?;
                    self.load_key(p.key, k)?;
                    self.expr(p.value, v)?;
                    if is_fn {
                        self.emit(Op::SetHome(v, obj));
                    }
                    let anon = matches!(self.ast.get(p.value), Node::Func(_) | Node::Class(_));
                    let fl = DP_ENUM
                        | match p.kind {
                            PropKind::Get => DP_GET | DP_NAME,
                            PropKind::Set => DP_SET | DP_NAME,
                            _ if anon => DP_NAME,
                            _ => 0,
                        };
                    self.emit(Op::DefProp(obj, k, v));
                    self.emit(Op::Target(fl));
                }
            }
            self.release(top);
        }
        self.move_to(dst, obj);
        Ok(())
    }

    /// Evalua la referencia de un destino de asignacion antes de obtener su valor.
    fn prepare(&mut self, target: N) -> CResult<Prepared> {
        let t = match self.ast.get(target) {
            &Node::Default(t, _) => t,
            _ => target,
        };
        Ok(match self.ast.get(t) {
            &Node::Member(o, name, _) => {
                let r = self.tmp()?;
                self.expr(o, r)?;
                Prepared::Field(r, self.key(name)?)
            }
            &Node::Index(o, i, _) => {
                let r = self.tmps(2)?;
                self.expr(o, r)?;
                self.expr(i, r + 1)?;
                Prepared::Elem(r, r + 1)
            }
            &Node::PrivMember(o, name, _) => {
                let r = self.tmps(2)?;
                self.expr(o, r)?;
                self.load_key(Key::Private(name), r + 1)?;
                Prepared::Priv(r, r + 1)
            }
            Node::SuperMember(_) | Node::SuperIndex(_) => {
                let (p, k) = self.super_ref(t, false)?;
                Prepared::Super(k, p)
            }
            &Node::Ident(name) => {
                let res = self.resolve(name)?;
                if !matches!(res.r, Ref::With(..)) {
                    return Ok(Prepared::None);
                }
                Prepared::Var(name, self.pin(res, name)?)
            }
            _ => Prepared::None,
        })
    }
    fn store(&mut self, p: Prepared, value: R) -> CResult<()> {
        self.emit(match p {
            Prepared::Var(name, res) => return self.set_ref(&res, name, value),
            Prepared::Field(o, k) => Op::SetField(o, k, value),
            Prepared::Elem(o, k) => Op::SetElem(o, k, value),
            Prepared::Priv(o, k) => Op::SetPriv(o, k, value),
            Prepared::Super(k, p) => Op::SetSuper(k, value, p),
            Prepared::None => return Ok(()),
        });
        Ok(())
    }
    /// Liga `v` (modificable) a un destino ya preparado, aplicando su valor por defecto.
    fn bind_prepared(&mut self, p: Prepared, target: N, v: R, decl: Option<VarKind>) -> CResult<()> {
        if matches!(p, Prepared::None) {
            return self.bind(target, v, decl);
        }
        if let &Node::Default(_, d) = self.ast.get(target) {
            let j = self.emit(Op::JNotUndef(v, 0));
            let name = if let Prepared::Var(n, _) = &p { Some(*n) } else { None };
            self.named(d, v, name)?;
            self.patch(j);
        }
        self.at(target);
        self.store(p, v)
    }

    /// Liga `value` al destino `target` (identificador, miembro o patron).
    /// `decl`: tipo de declaracion, o None si es una asignacion.
    #[doc(hidden)] // interno de rsm-js
    pub fn bind(&mut self, target: N, value: R, decl: Option<VarKind>) -> CResult<()> {
        let m = self.mark();
        self.at(target);
        match self.ast.get(target) {
            &Node::Default(t, d) => {
                let v = self.tmp()?;
                self.emit(Op::Move(v, value));
                let j = self.emit(Op::JNotUndef(v, 0));
                let name = if let &Node::Ident(n) = self.ast.get(t) { Some(n) } else { None };
                self.named(d, v, name)?;
                self.patch(j);
                self.bind(t, v, decl)?;
            }
            &Node::Ident(name) => match decl {
                Some(VarKind::Let | VarKind::Const | VarKind::Using | VarKind::AwaitUsing) => self.init_var(name, value)?,
                _ => {
                    let res = self.resolve(name)?;
                    self.set_ref(&res, name, value)?;
                }
            },
            Node::Call(..) => self.call_target(target)?,
            Node::Member(..) | Node::Index(..) | Node::PrivMember(..) | Node::SuperMember(_) | Node::SuperIndex(_) => {
                let p = self.prepare(target)?;
                self.store(p, value)?;
            }
            Node::ObjPat(props, rest) => {
                self.emit(Op::CheckCoercible(value));
                let keys = if *rest != NIL { Some(self.tmps(props.len().max(1))?) } else { None };
                for (i, &(key, t)) in props.iter().enumerate() {
                    let top = self.mark();
                    let v = self.tmp()?;
                    self.at(t);
                    // La clave calculada se evalua antes que la referencia del destino.
                    let pre = if matches!(key, Key::Computed(_)) { None } else { Some(self.prepare(t)?) };
                    match (key, keys) {
                        (Key::Name(n), None) => {
                            self.get_field(v, value, n)?;
                        }
                        (Key::Num(x), None) => {
                            let k = self.key_num(x)?;
                            self.emit(Op::GetField(v, value, k));
                        }
                        (key, keys) => {
                            let k = match keys {
                                Some(base) => base + i as R,
                                None => self.tmp()?,
                            };
                            self.load_key(key, k)?;
                            if !matches!(key, Key::Computed(_)) {
                                self.emit(Op::ToKey(k, k));
                            }
                            if pre.is_none() {
                                let p = self.prepare(t)?;
                                self.emit(Op::GetElem(v, value, k));
                                self.bind_prepared(p, t, v, decl)?;
                                self.release(top);
                                continue;
                            }
                            self.emit(Op::GetElem(v, value, k));
                        }
                    }
                    self.bind_prepared(pre.unwrap_or(Prepared::None), t, v, decl)?;
                    self.release(top);
                }
                if let Some(base) = keys {
                    let v = self.tmp()?;
                    let p = self.prepare(*rest)?;
                    self.emit(Op::ObjRest(v, value, base));
                    self.emit(Op::Target(props.len() as u32));
                    self.bind_prepared(p, *rest, v, decl)?;
                }
            }
            Node::ArrPat(items) => {
                let it = self.tmps(2)?;
                let exc = self.tmp()?;
                self.emit(Op::GetIter(it, value));
                // Un `return` de generador en mitad del patron debe cerrar el iterador.
                self.f().ctxs.push(Ctx::Loop { labels: Vec::new(), breaks: Vec::new(), conts: Vec::new(), kind: 0, iter: Some((it, false)) });
                let start = self.here();
                for &i in items.iter() {
                    let top = self.mark();
                    let v = self.tmp()?;
                    match self.ast.get(i) {
                        Node::Hole => {
                            self.emit(Op::IterStep(v, it));
                        }
                        &Node::Rest(t) => {
                            let p = self.prepare(t)?;
                            self.emit(Op::IterRest(v, it));
                            self.bind_prepared(p, t, v, decl)?;
                        }
                        _ => {
                            let p = self.prepare(i)?;
                            self.emit(Op::IterStep(v, it));
                            self.bind_prepared(p, i, v, decl)?;
                        }
                    }
                    self.release(top);
                }
                let end = self.here();
                self.f().ctxs.pop();
                self.emit(Op::IterClose(it));
                let over = self.jump();
                let target = self.here();
                self.emit(Op::IterCloseThrow(it));
                self.emit(Op::Throw(exc));
                self.patch(over);
                self.f().out.handlers.push(Handler { start, end, target, reg: exc });
            }
            _ => return err(self.ast.pos(target), "Invalid destructuring assignment target"),
        }
        self.release(m);
        Ok(())
    }

    #[doc(hidden)] // interno de rsm-js
    pub fn class(&mut self, c: &Class, dst: R, name: Option<Name>) -> CResult<()> {
        let m = self.mark();
        self.enter_scope(c.scope)?;
        let pair = self.tmps(2)?;
        let h = self.tmp()?;
        if c.heritage != NIL {
            self.expr(c.heritage, h)?;
        } else {
            self.emit(Op::LoadEmpty(h));
        }
        let cname = c.name.or(name).unwrap_or(K_EMPTY);
        let ctor = if c.ctor != NO_FUNC {
            let f = self.function(c.ctor, Some(cname))?;
            self.unit.funcs[f as usize].src = (c.start + self.base, c.end + self.base);
            f
        } else {
            self.default_ctor(c.heritage != NIL, cname, (c.start, c.end))
        };
        let f = self.f();
        f.out.children.push(ctor);
        let child = f.out.children.len() as u32 - 1;
        let k = self.key(cname)?;
        self.f().cur_pos = c.start;
        self.emit(Op::NewClass(pair, h, k));
        self.emit(Op::Target(child));
        let (ctor_r, proto_r) = (pair, pair + 1);
        for mem in c.members.iter() {
            let top = self.mark();
            let target = if mem.is_static { ctor_r } else { proto_r };
            if mem.kind == MemberKind::Field {
                if mem.key_var != 0
                    && let Key::Computed(e) = mem.key
                {
                    let t = self.tmp()?;
                    self.expr(e, t)?;
                    self.emit(Op::ToKey(t, t));
                    self.init_var(mem.key_var, t)?;
                }
                self.release(top);
                continue;
            }
            let k = self.tmp()?;
            self.load_key(mem.key, k)?;
            let v = self.tmp()?;
            let fname = match mem.key {
                Key::Name(n) | Key::Private(n) => Some(n),
                _ => None,
            };
            self.closure(mem.func, v, fname)?;
            self.emit(Op::SetHome(v, target));
            let mut fl = match mem.kind {
                MemberKind::Get => DP_GET,
                MemberKind::Set => DP_SET,
                _ => 0,
            };
            if matches!(mem.key, Key::Computed(_) | Key::Num(_)) || fl != 0 {
                fl |= DP_NAME;
            }
            if matches!(mem.key, Key::Private(_)) {
                if mem.is_static {
                    self.emit(Op::DefProp(target, k, v));
                    self.emit(Op::Target(fl | DP_RO | DP_PRIV));
                } else {
                    self.emit(Op::PrivMethod(ctor_r, k, v));
                    self.emit(Op::Target(fl));
                }
            } else {
                self.emit(Op::DefProp(target, k, v));
                self.emit(Op::Target(fl));
            }
            self.release(top);
        }
        if let Some(n) = c.name {
            self.init_var(n, ctor_r)?;
        }
        if c.inst_init != NO_FUNC {
            let t = self.tmp()?;
            self.closure(c.inst_init, t, None)?;
            self.emit(Op::SetHome(t, proto_r));
            self.emit(Op::SetFields(ctor_r, t));
            self.release(t);
        }
        if c.static_init != NO_FUNC {
            let base = self.tmps(2)?;
            self.closure(c.static_init, base, None)?;
            self.emit(Op::SetHome(base, ctor_r));
            self.emit(Op::Move(base + 1, ctor_r));
            self.emit(Op::Call(base, 0, base));
            self.release(base);
        }
        self.emit(Op::Move(dst, ctor_r));
        self.exit_scope();
        self.release(m);
        Ok(())
    }
}
