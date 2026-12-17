//! Expresiones: precedencia, tipos, valores-l, llamadas, constructores y plegado de constantes.

use super::super::builtins;
use super::{P, R, Sym, T};
use crate::glsl::ir::*;
use std::rc::Rc;

fn mk(k: Ek, ty: Ty, c: Option<Vec<Cv>>, line: u32) -> Expr {
    Expr { k, ty, c: c.map(Rc::from), line }
}

/// Tipo de una operacion aritmetica (`+ - * /`) o entera (`% & | ^`).
fn arith_ty(op: Bin, l: Ty, r: Ty) -> Option<Ty> {
    if l.array > 0 || r.array > 0 {
        return None;
    }
    let (ls, rs) = (l.scalar()?, r.scalar()?);
    if ls != rs || ls == Scalar::Bool {
        return None;
    }
    let int_op = matches!(op, Bin::Mod | Bin::BitAnd | Bin::BitOr | Bin::BitXor);
    if int_op && ls == Scalar::Float {
        return None;
    }
    match (l.kind, r.kind) {
        (Kind::Vec(_, a), Kind::Vec(_, b)) => {
            if a == b {
                Some(l)
            } else if a == 1 {
                Some(r)
            } else if b == 1 {
                Some(l)
            } else {
                None
            }
        }
        _ if int_op => None,
        (Kind::Mat(..), Kind::Vec(_, 1)) => Some(l),
        (Kind::Vec(_, 1), Kind::Mat(..)) => Some(r),
        (Kind::Mat(c, rr), Kind::Vec(_, n)) if op == Bin::Mul && n == c => Some(Ty::vec(Scalar::Float, rr)),
        (Kind::Vec(_, n), Kind::Mat(c, rr)) if op == Bin::Mul && n == rr => Some(Ty::vec(Scalar::Float, c)),
        (Kind::Mat(c1, r1), Kind::Mat(c2, r2)) => {
            if op == Bin::Mul {
                (c1 == r2).then_some(Ty::mat(c2, r1))
            } else {
                (l == r).then_some(l)
            }
        }
        _ => None,
    }
}

fn at(v: &[Cv], i: usize) -> Cv {
    if v.len() == 1 { v[0] } else { v[i] }
}

/// Pliega una operacion binaria; `None` si no es plegable.
fn fold_bin(op: Bin, l: &Expr, r: &Expr, ty: Ty) -> Option<Vec<Cv>> {
    let (lc, rc) = (l.c.as_deref()?, r.c.as_deref()?);
    match op {
        Bin::Comma => None,
        Bin::And => Some(vec![Cv::B(lc[0].b() && rc[0].b())]),
        Bin::Or => Some(vec![Cv::B(lc[0].b() || rc[0].b())]),
        Bin::Xor => Some(vec![Cv::B(lc[0].b() != rc[0].b())]),
        Bin::Eq => Some(vec![Cv::B(lc == rc)]),
        Bin::Ne => Some(vec![Cv::B(lc != rc)]),
        Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge => {
            let o = match (lc[0], rc[0]) {
                (Cv::F(a), Cv::F(b)) => a.partial_cmp(&b),
                (Cv::I(a), Cv::I(b)) => Some(a.cmp(&b)),
                (Cv::U(a), Cv::U(b)) => Some(a.cmp(&b)),
                _ => None,
            };
            use std::cmp::Ordering::*;
            let v = match (op, o) {
                (_, None) => false,
                (Bin::Lt, Some(o)) => o == Less,
                (Bin::Gt, Some(o)) => o == Greater,
                (Bin::Le, Some(o)) => o != Greater,
                (_, Some(o)) => o != Less,
            };
            Some(vec![Cv::B(v)])
        }
        Bin::Mul if l.ty.is_matrix() || r.ty.is_matrix() => {
            if l.ty.is_scalar() || r.ty.is_scalar() {
                return Some((0..ty.comps() as usize).map(|i| Cv::F(at(lc, i).f() * at(rc, i).f())).collect());
            }
            match (l.ty.kind, r.ty.kind) {
                (Kind::Mat(c, rr), Kind::Vec(..)) => {
                    let (c, rr) = (c as usize, rr as usize);
                    Some((0..rr).map(|i| Cv::F((0..c).map(|k| lc[k * rr + i].f() * rc[k].f()).sum())).collect())
                }
                (Kind::Vec(..), Kind::Mat(c, rr)) => {
                    let (c, rr) = (c as usize, rr as usize);
                    Some((0..c).map(|j| Cv::F((0..rr).map(|k| lc[k].f() * rc[j * rr + k].f()).sum())).collect())
                }
                (Kind::Mat(c1, r1), Kind::Mat(c2, _)) => {
                    let (c1, r1, c2) = (c1 as usize, r1 as usize, c2 as usize);
                    // Resultado c2 columnas de r1 filas; (j, i) = sum_k l(k, i) * r(j, k).
                    Some(
                        (0..c2)
                            .flat_map(|j| (0..r1).map(move |i| (j, i)))
                            .map(|(j, i)| Cv::F((0..c1).map(|k| lc[k * r1 + i].f() * rc[j * c1 + k].f()).sum()))
                            .collect(),
                    )
                }
                _ => None,
            }
        }
        _ => {
            let n = ty.comps() as usize;
            let s = ty.scalar()?;
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let (a, b) = (at(lc, i), at(rc, i));
                let v = match s {
                    Scalar::Float => {
                        let (a, b) = (a.f(), b.f());
                        Cv::F(match op {
                            Bin::Add => a + b,
                            Bin::Sub => a - b,
                            Bin::Mul => a * b,
                            Bin::Div => a / b,
                            _ => return None,
                        })
                    }
                    Scalar::Int => {
                        let (a, b) = (a.i(), b.i());
                        Cv::I(match op {
                            Bin::Add => a.wrapping_add(b),
                            Bin::Sub => a.wrapping_sub(b),
                            Bin::Mul => a.wrapping_mul(b),
                            Bin::Div | Bin::Mod if b == 0 => return None,
                            Bin::Div => a.wrapping_div(b),
                            Bin::Mod => a.wrapping_rem(b),
                            Bin::BitAnd => a & b,
                            Bin::BitOr => a | b,
                            Bin::BitXor => a ^ b,
                            Bin::Shl => a.wrapping_shl(b as u32),
                            Bin::Shr => a.wrapping_shr(b as u32),
                            _ => return None,
                        })
                    }
                    Scalar::Uint => {
                        let (a, b) = (a.u(), b.u());
                        Cv::U(match op {
                            Bin::Add => a.wrapping_add(b),
                            Bin::Sub => a.wrapping_sub(b),
                            Bin::Mul => a.wrapping_mul(b),
                            Bin::Div | Bin::Mod if b == 0 => return None,
                            Bin::Div => a / b,
                            Bin::Mod => a % b,
                            Bin::BitAnd => a & b,
                            Bin::BitOr => a | b,
                            Bin::BitXor => a ^ b,
                            Bin::Shl => a.wrapping_shl(b),
                            Bin::Shr => a.wrapping_shr(b),
                            _ => return None,
                        })
                    }
                    Scalar::Bool => return None,
                };
                out.push(v);
            }
            Some(out)
        }
    }
}

/// Expresion de indice constante (Apendice A): constantes, indices de bucle y operaciones
/// (incluidas funciones predefinidas que no son de texturas) sobre ellos.
pub(super) fn cie(sh: &Shader, e: &Expr) -> bool {
    if e.c.is_some() {
        return true;
    }
    match &e.k {
        Ek::Const => true,
        Ek::Var(v) => sh.vars[*v as usize].loop_index,
        Ek::Unary(op, x) => !matches!(op, Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec) && cie(sh, x),
        Ek::Binary(_, a, b) => cie(sh, a) && cie(sh, b),
        Ek::Cond(a, b, c) => cie(sh, a) && cie(sh, b) && cie(sh, c),
        Ek::Index(a, b) => cie(sh, a) && cie(sh, b),
        Ek::Field(a, _) | Ek::Swizzle(a, _) => cie(sh, a),
        Ek::Builtin(n, args) => !builtins::is_texture(n) && args.iter().all(|a| cie(sh, a)),
        Ek::Ctor(args) => args.iter().all(|a| cie(sh, a)),
        Ek::Assign(..) | Ek::Call(..) => false,
    }
}

impl P<'_> {
    pub fn expression(&mut self) -> R<Expr> {
        let mut chain = 0;
        let r = self.expression_chain(&mut chain);
        for _ in 0..chain {
            self.leave();
        }
        r
    }

    /// Las cadenas por la izquierda (`a, b, c`, `a + b + c`, `a[0][1].x`) cuentan como
    /// anidamiento: el arbol que forman es igual de profundo.
    fn expression_chain(&mut self, chain: &mut usize) -> R<Expr> {
        let mut e = self.assignment()?;
        while self.is_p(",") {
            self.enter()?;
            *chain += 1;
            let line = self.line();
            self.bump();
            let r = self.assignment()?;
            if e.ty.is_sampler() || r.ty.is_sampler() {
                return self.err_at(line, ",", "samplers cannot be operands of the comma operator");
            }
            if self.es3() && (e.ty.kind == Kind::Void || r.ty.kind == Kind::Void) {
                return self.err_at(line, ",", "sequence operator is not allowed for void");
            }
            if self.sh.contains_array(e.ty) || self.sh.contains_array(r.ty) {
                return self.err_at(line, ",", "sequence operator is not allowed for arrays or structures containing arrays");
            }
            let ty = r.ty;
            // En GLSL ES 1.00 la secuencia de constantes es constante (en 3.00 no).
            let c = if self.es3() || e.c.is_none() { None } else { r.c.as_ref().map(|x| x.to_vec()) };
            e = mk(Ek::Binary(Bin::Comma, Box::new(e), Box::new(r)), ty, c, line);
        }
        Ok(e)
    }

    pub fn assignment(&mut self) -> R<Expr> {
        self.enter()?;
        let r = self.assignment_inner();
        self.leave();
        r
    }

    fn assignment_inner(&mut self) -> R<Expr> {
        let l = self.conditional()?;
        let line = self.line();
        let op = match self.peek() {
            T::P("=") => None,
            T::P("+=") => Some(Bin::Add),
            T::P("-=") => Some(Bin::Sub),
            T::P("*=") => Some(Bin::Mul),
            T::P("/=") => Some(Bin::Div),
            T::P("%=") => Some(Bin::Mod),
            T::P("<<=") => Some(Bin::Shl),
            T::P(">>=") => Some(Bin::Shr),
            T::P("&=") => Some(Bin::BitAnd),
            T::P("^=") => Some(Bin::BitXor),
            T::P("|=") => Some(Bin::BitOr),
            _ => return Ok(l),
        };
        let tok = self.tok_text();
        self.bump();
        if matches!(op, Some(Bin::Mod | Bin::Shl | Bin::Shr | Bin::BitAnd | Bin::BitXor | Bin::BitOr)) && !self.es3() {
            return self.err_at(line, &tok, "supported in GLSL ES 3.00 and above only");
        }
        let r = self.assignment()?;
        self.lvalue(&l, line, &tok)?;
        match op {
            None => {
                if l.ty != r.ty {
                    return self.err_at(line, "=", &format!("cannot convert from '{}' to '{}'", self.sh.type_name(r.ty), self.sh.type_name(l.ty)));
                }
                if l.ty.array > 0 && !self.es3() {
                    return self.err_at(line, "=", "l-value required (can't modify an array)");
                }
                if self.sh.contains_sampler(l.ty) {
                    return self.err_at(line, "=", "samplers cannot be assigned");
                }
            }
            Some(b) => {
                let res = self.binary_ty(b, l.ty, r.ty);
                if res != Some(l.ty) {
                    return self.err_at(line, &tok, &format!("wrong operand types - no operation '{tok}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}' (or there is no acceptable conversion)", self.sh.type_name(l.ty), self.sh.type_name(r.ty)));
                }
            }
        }
        let ty = l.ty;
        Ok(mk(Ek::Assign(op, Box::new(l), Box::new(r)), ty, None, line))
    }

    /// Valor-l: lo que se puede escribir.
    fn lvalue(&self, e: &Expr, line: u32, tok: &str) -> R<()> {
        match &e.k {
            Ek::Var(v) => {
                let var = &self.sh.vars[*v as usize];
                let ro = match var.storage {
                    Storage::Const => Some("can't modify a const"),
                    Storage::Uniform | Storage::Block(_) | Storage::BlockMember(..) => Some("can't modify a uniform"),
                    Storage::Attribute => Some("can't modify an attribute"),
                    Storage::Varying if self.stage == Stage::Fragment => Some("can't modify a varying"),
                    Storage::Builtin(b)
                        if !matches!(b, Builtin::Position | Builtin::PointSize | Builtin::FragColor | Builtin::FragData | Builtin::FragDepth) =>
                    {
                        Some("l-value required")
                    }
                    _ => None,
                };
                if let Some(m) = ro {
                    return self.err_at(line, tok, &format!("l-value required ({m} \"{}\")", var.name));
                }
                if var.loop_index && !self.es3() {
                    return self.err_at(line, tok, &format!("Loop index cannot be statically assigned to within the body of the loop \"{}\"", var.name));
                }
                if self.const_params.contains(v) {
                    return self.err_at(line, tok, &format!("l-value required (can't modify a const \"{}\")", var.name));
                }
                Ok(())
            }
            Ek::Index(b, _) | Ek::Field(b, _) => self.lvalue(b, line, tok),
            Ek::Swizzle(b, comps) => {
                for (i, c) in comps.iter().enumerate() {
                    if comps[..i].contains(c) {
                        return self.err_at(line, tok, "l-value of swizzle cannot have duplicate components");
                    }
                }
                self.lvalue(b, line, tok)
            }
            _ => self.err_at(line, tok, "l-value required"),
        }
    }

    pub fn conditional(&mut self) -> R<Expr> {
        let c = self.binary(0)?;
        if !self.is_p("?") {
            return Ok(c);
        }
        let line = self.line();
        self.bump();
        self.enter()?;
        let a = self.expression();
        self.leave();
        let a = a?;
        self.expect_p(":")?;
        let b = self.assignment()?;
        if c.ty != Ty::BOOL {
            return self.err_at(line, "?", "boolean expression expected");
        }
        if a.ty != b.ty {
            return self.err_at(
                line,
                ":",
                &format!(
                    "wrong operand types - no operation ':' exists that takes a left-hand operand of type '{}' and a right operand of type '{}'",
                    self.sh.type_name(a.ty),
                    self.sh.type_name(b.ty)
                ),
            );
        }
        if self.sh.contains_array(a.ty) {
            return self.err_at(line, "?:", "ternary operator is not allowed for arrays");
        }
        if self.sh.contains_sampler(a.ty) {
            return self.err_at(line, "?:", "ternary operator is not allowed for samplers");
        }
        if a.ty.kind == Kind::Void {
            return self.err_at(line, "?:", "ternary operator is not allowed for void");
        }
        let ty = a.ty;
        let cv = match (&c.c, &a.c, &b.c) {
            (Some(cc), Some(av), Some(bv)) => Some(if cc[0].b() { av.to_vec() } else { bv.to_vec() }),
            _ => None,
        };
        Ok(mk(Ek::Cond(Box::new(c), Box::new(a), Box::new(b)), ty, cv, line))
    }

    fn binary(&mut self, min: u8) -> R<Expr> {
        self.enter()?;
        let r = self.binary_inner(min);
        self.leave();
        r
    }

    fn binary_inner(&mut self, min: u8) -> R<Expr> {
        let mut chain = 0;
        let r = self.binary_chain(min, &mut chain);
        for _ in 0..chain {
            self.leave();
        }
        r
    }

    fn binary_chain(&mut self, min: u8, chain: &mut usize) -> R<Expr> {
        let mut l = self.unary()?;
        loop {
            let (prec, op) = match self.peek() {
                T::P("||") => (1, Bin::Or),
                T::P("^^") => (2, Bin::Xor),
                T::P("&&") => (3, Bin::And),
                T::P("|") => (4, Bin::BitOr),
                T::P("^") => (5, Bin::BitXor),
                T::P("&") => (6, Bin::BitAnd),
                T::P("==") => (7, Bin::Eq),
                T::P("!=") => (7, Bin::Ne),
                T::P("<") => (8, Bin::Lt),
                T::P(">") => (8, Bin::Gt),
                T::P("<=") => (8, Bin::Le),
                T::P(">=") => (8, Bin::Ge),
                T::P("<<") => (9, Bin::Shl),
                T::P(">>") => (9, Bin::Shr),
                T::P("+") => (10, Bin::Add),
                T::P("-") => (10, Bin::Sub),
                T::P("*") => (11, Bin::Mul),
                T::P("/") => (11, Bin::Div),
                T::P("%") => (11, Bin::Mod),
                _ => break,
            };
            if prec <= min {
                break;
            }
            self.enter()?;
            *chain += 1;
            let line = self.line();
            let tok = self.tok_text();
            self.bump();
            let r = self.binary(prec)?;
            l = self.make_binary(op, l, r, line, &tok)?;
        }
        Ok(l)
    }

    /// Tipo del resultado de una operacion binaria, o `None` si no existe.
    pub fn binary_ty(&self, op: Bin, l: Ty, r: Ty) -> Option<Ty> {
        let es3 = self.es3();
        match op {
            Bin::And | Bin::Or | Bin::Xor => (l == Ty::BOOL && r == Ty::BOOL).then_some(Ty::BOOL),
            Bin::Eq | Bin::Ne => {
                let ok = l == r && l.kind != Kind::Void && !self.sh.contains_sampler(l) && (es3 || !self.sh.contains_array(l));
                ok.then_some(Ty::BOOL)
            }
            Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge => (l == r && l.is_scalar() && l.scalar() != Some(Scalar::Bool)).then_some(Ty::BOOL),
            Bin::Add | Bin::Sub | Bin::Mul | Bin::Div => arith_ty(op, l, r),
            Bin::Mod | Bin::BitAnd | Bin::BitOr | Bin::BitXor => {
                if !es3 {
                    return None;
                }
                arith_ty(op, l, r)
            }
            Bin::Shl | Bin::Shr => {
                if !es3 || l.array > 0 || r.array > 0 {
                    return None;
                }
                let int = |t: Ty| matches!(t.kind, Kind::Vec(Scalar::Int | Scalar::Uint, _));
                if !int(l) || !int(r) {
                    return None;
                }
                (r.vec_size() == 1 || r.vec_size() == l.vec_size()).then_some(l)
            }
            Bin::Comma => Some(r),
        }
    }

    fn make_binary(&mut self, op: Bin, l: Expr, r: Expr, line: u32, tok: &str) -> R<Expr> {
        if matches!(op, Bin::Mod | Bin::Shl | Bin::Shr | Bin::BitAnd | Bin::BitOr | Bin::BitXor) && !self.es3() {
            return self.err_at(line, tok, "supported in GLSL ES 3.00 and above only");
        }
        let Some(ty) = self.binary_ty(op, l.ty, r.ty) else {
            return self.err_at(
                line,
                tok,
                &format!(
                    "wrong operand types - no operation '{tok}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}' (or there is no acceptable conversion)",
                    self.sh.type_name(l.ty),
                    self.sh.type_name(r.ty)
                ),
            );
        };
        let c = fold_bin(op, &l, &r, ty);
        Ok(mk(Ek::Binary(op, Box::new(l), Box::new(r)), ty, c, line))
    }

    fn unary(&mut self) -> R<Expr> {
        self.enter()?;
        let r = self.unary_inner();
        self.leave();
        r
    }

    fn unary_inner(&mut self) -> R<Expr> {
        let line = self.line();
        let op = match self.peek() {
            T::P("++") => Un::PreInc,
            T::P("--") => Un::PreDec,
            T::P("+") => Un::Plus,
            T::P("-") => Un::Neg,
            T::P("!") => Un::Not,
            T::P("~") => Un::BitNot,
            _ => return self.postfix(),
        };
        let tok = self.tok_text();
        self.bump();
        let e = self.unary()?;
        self.make_unary(op, e, line, &tok)
    }

    fn make_unary(&mut self, op: Un, e: Expr, line: u32, tok: &str) -> R<Expr> {
        let t = e.ty;
        let numeric = t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Float | Scalar::Int | Scalar::Uint, _) | Kind::Mat(..));
        let ok = match op {
            Un::Neg | Un::Plus => numeric,
            Un::Not => t == Ty::BOOL,
            Un::BitNot => {
                if !self.es3() {
                    return self.err_at(line, tok, "supported in GLSL ES 3.00 and above only");
                }
                t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Int | Scalar::Uint, _))
            }
            _ => numeric,
        };
        if !ok {
            return self.err_at(
                line,
                tok,
                &format!(
                    "wrong operand type - no operation '{tok}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                    self.sh.type_name(t)
                ),
            );
        }
        if matches!(op, Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec) {
            self.lvalue(&e, line, tok)?;
        }
        let c = match (op, &e.c) {
            (Un::Neg, Some(v)) => Some(
                v.iter()
                    .map(|x| match *x {
                        Cv::F(f) => Cv::F(-f),
                        Cv::I(i) => Cv::I(i.wrapping_neg()),
                        Cv::U(u) => Cv::U(u.wrapping_neg()),
                        b => b,
                    })
                    .collect(),
            ),
            (Un::Plus, Some(v)) => Some(v.to_vec()),
            (Un::Not, Some(v)) => Some(vec![Cv::B(!v[0].b())]),
            (Un::BitNot, Some(v)) => Some(
                v.iter()
                    .map(|x| match *x {
                        Cv::I(i) => Cv::I(!i),
                        Cv::U(u) => Cv::U(!u),
                        o => o,
                    })
                    .collect(),
            ),
            _ => None,
        };
        Ok(mk(Ek::Unary(op, Box::new(e)), t, c, line))
    }

    fn postfix(&mut self) -> R<Expr> {
        let mut chain = 0;
        let r = self.postfix_chain(&mut chain);
        for _ in 0..chain {
            self.leave();
        }
        r
    }

    fn postfix_chain(&mut self, chain: &mut usize) -> R<Expr> {
        let mut e = self.primary()?;
        loop {
            if matches!(self.peek(), T::P("[" | "." | "++" | "--")) {
                self.enter()?;
                *chain += 1;
            }
            let line = self.line();
            match self.peek() {
                T::P("[") => {
                    self.bump();
                    self.enter()?;
                    let ix = self.expression();
                    self.leave();
                    let ix = ix?;
                    self.expect_p("]")?;
                    e = self.make_index(e, ix, line)?;
                }
                T::P(".") => {
                    self.bump();
                    let name = self.ident()?;
                    e = self.make_field(e, &name, line)?;
                }
                T::P("++") => {
                    self.bump();
                    e = self.make_unary(Un::PostInc, e, line, "++")?;
                }
                T::P("--") => {
                    self.bump();
                    e = self.make_unary(Un::PostDec, e, line, "--")?;
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn make_index(&mut self, base: Expr, ix: Expr, line: u32) -> R<Expr> {
        let bt = base.ty;
        let Some(rt) = bt.index_result() else { return self.err_at(line, "[", "left of '[' is not of type array, matrix, or vector") };
        if !(ix.ty == Ty::INT || (self.es3() && ix.ty == Ty::UINT)) {
            return self.err_at(line, "[", "integer expression required");
        }
        let bound = bt.index_bound();
        let const_ix = ix.c.as_ref().map(|c| match c[0] {
            Cv::I(v) => v as i64,
            Cv::U(v) => v as i64,
            _ => 0,
        });
        if let Some(k) = const_ix {
            if k < 0 {
                return self.err_at(line, "[", "index expression is negative");
            }
            if k >= bound as i64 {
                return self.err_at(line, "[", &format!("array index out of range '{k}'"));
            }
        }
        // gl_FragData: indice constante 0 sin WEBGL_draw_buffers.
        if let Ek::Var(v) = base.k
            && self.sh.vars[v as usize].storage == Storage::Builtin(Builtin::FragData)
            && !self.exts.iter().any(|e| e == "GL_EXT_draw_buffers")
            && const_ix != Some(0)
        {
            return self.err_at(line, "[", "array index for gl_FragData must be constant zero");
        }
        if !self.es3() && !cie(&self.sh, &ix) {
            let root = root_var(&base).map(|v| self.sh.vars[v as usize].storage);
            let uniform_vs = self.stage == Stage::Vertex && root == Some(Storage::Uniform) && !self.sh.contains_sampler(rt);
            if !uniform_vs {
                return self.err_at(line, "[", "Index expression must be constant");
            }
        }
        if let Ek::Var(v) = base.k
            && matches!(self.sh.vars[v as usize].storage, Storage::Block(_))
            && ix.c.is_none()
        {
            return self.err_at(line, "[", "array index for interface blocks must be a constant integral expression");
        }
        if self.es3() && rt.is_sampler() && ix.c.is_none() && !cie(&self.sh, &ix) {
            return self.err_at(line, "[", "array index for samplers must be constant integral expressions");
        }
        let c = match (&base.c, const_ix) {
            (Some(bc), Some(k)) => {
                let size = self.sh.scalar_count(rt) as usize;
                let s = k as usize * size;
                bc.get(s..s + size).map(|x| x.to_vec())
            }
            _ => None,
        };
        Ok(mk(Ek::Index(Box::new(base), Box::new(ix)), rt, c, line))
    }

    fn make_field(&mut self, base: Expr, name: &str, line: u32) -> R<Expr> {
        let bt = base.ty;
        if bt.array > 0 {
            if name == "length" && self.es3() && self.is_p("(") {
                self.bump();
                self.expect_p(")")?;
                return Ok(mk(Ek::Const, Ty::INT, Some(vec![Cv::I(bt.array as i32)]), line));
            }
            return self.err_at(line, name, "field selection requires structure or vector on left hand side");
        }
        match bt.kind {
            Kind::Struct(sid) => {
                let sd = &self.sh.structs[sid as usize];
                let Some(fi) = sd.fields.iter().position(|f| &*f.0 == name) else { return self.err_at(line, name, " no such field in structure") };
                let fty = sd.fields[fi].1;
                let off: u64 = sd.fields[..fi].iter().map(|f| self.sh.scalar_count(f.1)).sum();
                let size = self.sh.scalar_count(fty);
                let c = base.c.as_ref().and_then(|bc| bc.get(off as usize..(off + size) as usize).map(|x| x.to_vec()));
                Ok(mk(Ek::Field(Box::new(base), fi as u32), fty, c, line))
            }
            Kind::Vec(s, n) if n > 1 || (self.es3() && n == 1 && false) => {
                if name.len() > 4 {
                    return self.err_at(line, name, "illegal vector field selection");
                }
                let mut comps = Vec::with_capacity(4);
                let mut set = None;
                for ch in name.chars() {
                    let (k, st) = match ch {
                        'x' => (0, 0),
                        'y' => (1, 0),
                        'z' => (2, 0),
                        'w' => (3, 0),
                        'r' => (0, 1),
                        'g' => (1, 1),
                        'b' => (2, 1),
                        'a' => (3, 1),
                        's' => (0, 2),
                        't' => (1, 2),
                        'p' => (2, 2),
                        'q' => (3, 2),
                        _ => return self.err_at(line, name, "illegal vector field selection"),
                    };
                    if set.is_some_and(|x| x != st) {
                        return self.err_at(line, name, "illegal vector field selection");
                    }
                    set = Some(st);
                    if k >= n {
                        return self.err_at(line, name, "vector field selection out of range");
                    }
                    comps.push(k);
                }
                let ty = Ty::vec(s, comps.len() as u8);
                let c = base.c.as_ref().map(|bc| comps.iter().map(|k| bc[*k as usize]).collect());
                Ok(mk(Ek::Swizzle(Box::new(base), comps), ty, c, line))
            }
            _ => self.err_at(line, name, "field selection requires structure or vector on left hand side"),
        }
    }

    fn primary(&mut self) -> R<Expr> {
        let line = self.line();
        match self.peek().clone() {
            T::Int(v, u) => {
                self.bump();
                Ok(if u { mk(Ek::Const, Ty::UINT, Some(vec![Cv::U(v)]), line) } else { mk(Ek::Const, Ty::INT, Some(vec![Cv::I(v as i32)]), line) })
            }
            T::Float(f) => {
                self.bump();
                Ok(mk(Ek::Const, Ty::FLOAT, Some(vec![Cv::F(f)]), line))
            }
            T::Bool(b) => {
                self.bump();
                Ok(mk(Ek::Const, Ty::BOOL, Some(vec![Cv::B(b)]), line))
            }
            T::P("(") => {
                self.bump();
                self.enter()?;
                let e = self.expression();
                self.leave();
                let e = e?;
                self.expect_p(")")?;
                Ok(e)
            }
            T::Kw(k) if super::type_keyword(k).is_some() => {
                let mut ty = super::type_keyword(k).expect("es tipo");
                self.bump();
                if self.is_p("[") {
                    ty = self.array_ctor_size(ty)?;
                }
                if !self.is_p("(") {
                    return self.err_at(line, k, "syntax error: unexpected type");
                }
                let args = self.call_args()?;
                self.ctor(ty, args, line)
            }
            T::Id(name) => {
                self.bump();
                match self.lookup(&name).cloned() {
                    Some(Sym::Struct(id)) => {
                        let mut ty = Ty { kind: Kind::Struct(id), array: 0 };
                        if self.is_p("[") {
                            ty = self.array_ctor_size(ty)?;
                        }
                        if !self.is_p("(") {
                            return self.err_at(line, &name, "syntax error: unexpected type");
                        }
                        let args = self.call_args()?;
                        self.ctor(ty, args, line)
                    }
                    Some(Sym::Var(v)) if !self.is_p("(") => Ok(self.var_ref(v, line)),
                    Some(Sym::Var(_)) => self.err_at(line, &name, "function name expected"),
                    _ if self.is_p("(") => {
                        let args = self.call_args()?;
                        self.call(&name, args, line)
                    }
                    _ => self.err_at(line, &name, "undeclared identifier"),
                }
            }
            _ => self.err("syntax error"),
        }
    }

    fn array_ctor_size(&mut self, ty: Ty) -> R<Ty> {
        if !self.es3() {
            return self.err("array constructors are not supported in GLSL ES 1.00");
        }
        self.bump();
        if self.eat_p("]") {
            return Ok(Ty { array: u32::MAX, ..ty });
        }
        let n = self.array_size()?;
        self.expect_p("]")?;
        Ok(Ty { array: n, ..ty })
    }

    pub fn var_ref(&mut self, v: VarId, line: u32) -> Expr {
        let var = &mut self.sh.vars[v as usize];
        var.used = true;
        match var.storage {
            Storage::Builtin(Builtin::FragColor) => self.uses_frag_color = true,
            Storage::Builtin(Builtin::FragData) => self.uses_frag_data = true,
            _ => {}
        }
        let var = &self.sh.vars[v as usize];
        let c = if var.storage == Storage::Const { var.value.as_ref().map(|x| x.to_vec()) } else { None };
        mk(Ek::Var(v), var.ty, c, line)
    }

    fn call_args(&mut self) -> R<Vec<Expr>> {
        self.expect_p("(")?;
        let mut args = Vec::new();
        if self.is_kw("void") && matches!(self.peek_at(1), T::P(")")) {
            self.bump();
        }
        if self.eat_p(")") {
            return Ok(args);
        }
        self.enter()?;
        let r = (|| {
            loop {
                args.push(self.assignment()?);
                if args.len() > 256 {
                    return self.err("too many arguments");
                }
                if !self.eat_p(",") {
                    break;
                }
            }
            self.expect_p(")")
        })();
        self.leave();
        r?;
        Ok(args)
    }

    fn call(&mut self, name: &Rc<str>, args: Vec<Expr>, line: u32) -> R<Expr> {
        for a in &args {
            if a.ty.kind == Kind::Void {
                return self.err_at(line, name, "illegal use of type 'void'");
            }
        }
        let tys: Vec<Ty> = args.iter().map(|a| a.ty).collect();
        if let Some(Sym::Funcs(list)) = self.lookup(name).cloned() {
            for f in list {
                let fd = &self.sh.funcs[f as usize];
                if fd.params.len() == tys.len() && fd.params.iter().zip(&tys).all(|(p, t)| self.sh.vars[*p as usize].ty == *t) {
                    let ret = fd.ret;
                    let params = fd.params.clone();
                    for (p, a) in params.iter().zip(&args) {
                        if matches!(self.sh.vars[*p as usize].storage, Storage::ParamOut | Storage::ParamInOut) {
                            self.lvalue(a, line, "assign")
                                .map_err(|_| crate::glsl::Error::at(line, name, "Constant value cannot be passed for 'out' or 'inout' parameters."))?;
                        }
                    }
                    if self.cur_fn.is_none() {
                        return self.err_at(line, name, "user-defined functions cannot be called in global initializers");
                    }
                    if !self.calls.contains(&f) {
                        self.calls.push(f);
                    }
                    self.called.push((f, line));
                    return Ok(mk(Ek::Call(f, args), ret, None, line));
                }
            }
        }
        let cx = builtins::Cx { stage: self.stage, version: self.ver, exts: &self.exts };
        match builtins::resolve(name, &tys, &cx) {
            Some(Ok((sname, ret))) => {
                if sname == "modf" {
                    self.lvalue(&args[1], line, "modf")?;
                }
                let c = if args.iter().all(|a| a.c.is_some()) {
                    let cs: Vec<&[Cv]> = args.iter().map(|a| a.c.as_deref().expect("constante")).collect();
                    builtins::fold(sname, &tys, &cs, ret)
                } else {
                    None
                };
                Ok(mk(Ek::Builtin(sname, args), ret, c, line))
            }
            Some(Err(())) => self.err_at(line, name, "no matching overloaded function found"),
            None if matches!(self.lookup(name), Some(Sym::Funcs(_))) => self.err_at(line, name, "no matching overloaded function found"),
            None => self.err_at(line, name, "no matching overloaded function found"),
        }
    }

    fn ctor(&mut self, mut ty: Ty, args: Vec<Expr>, line: u32) -> R<Expr> {
        let tname = self.sh.type_name(Ty { array: 0, ..ty });
        if args.is_empty() {
            return self.err_at(line, &tname, "constructor does not have any arguments");
        }
        if matches!(ty.kind, Kind::Void | Kind::Sampler(_)) {
            return self.err_at(line, &tname, "cannot construct this type");
        }
        for a in &args {
            if a.ty.kind == Kind::Void || self.sh.contains_sampler(a.ty) {
                return self.err_at(line, &tname, "cannot convert a void or sampler to a constructor argument");
            }
        }
        let all_const = args.iter().all(|a| a.c.is_some());
        // Matriz de elementos (3.00).
        if ty.array > 0 {
            if ty.array == u32::MAX {
                ty.array = args.len() as u32;
            }
            if args.len() != ty.array as usize || args.iter().any(|a| a.ty != ty.elem()) {
                return self.err_at(line, &tname, "array constructor arguments do not match the array type");
            }
            let c = all_const.then(|| args.iter().flat_map(|a| a.c.as_deref().expect("constante").to_vec()).collect());
            return Ok(mk(Ek::Ctor(args), ty, c, line));
        }
        if let Kind::Struct(sid) = ty.kind {
            let fields: Vec<Ty> = self.sh.structs[sid as usize].fields.iter().map(|f| f.1).collect();
            if fields.len() != args.len() {
                return self.err_at(line, &tname, "Number of constructor parameters does not match the number of structure fields");
            }
            for (f, a) in fields.iter().zip(&args) {
                if *f != a.ty {
                    return self.err_at(line, &tname, "Structure constructor arguments do not match structure fields");
                }
            }
            let c = all_const.then(|| args.iter().flat_map(|a| a.c.as_deref().expect("constante").to_vec()).collect());
            return Ok(mk(Ek::Ctor(args), ty, c, line));
        }
        for a in &args {
            if a.ty.array > 0 || a.ty.is_struct() {
                return self.err_at(line, &tname, "cannot convert an array or structure to a constructor argument");
            }
        }
        let target = ty.scalar().expect("tipo numerico");
        let need = ty.comps();
        let is_mat = ty.is_matrix();
        if args.len() == 1 && args[0].ty.is_scalar() {
            // Repeticion (vector) o diagonal (matriz).
            let c = args[0].c.as_ref().map(|v| {
                let x = v[0].to(target);
                if let Kind::Mat(cc, rr) = ty.kind {
                    (0..cc).flat_map(|i| (0..rr).map(move |j| if i == j { x } else { Cv::F(0.0) })).collect()
                } else {
                    vec![x; need as usize]
                }
            });
            return Ok(mk(Ek::Ctor(args), ty, c, line));
        }
        if is_mat && args.iter().any(|a| a.ty.is_matrix()) {
            if args.len() != 1 {
                return self.err_at(line, &tname, "constructing matrix from matrix can only take one argument");
            }
            let c = args[0].c.as_ref().map(|v| {
                let (Kind::Mat(sc, sr), Kind::Mat(dc, dr)) = (args[0].ty.kind, ty.kind) else { unreachable!() };
                (0..dc)
                    .flat_map(|i| (0..dr).map(move |j| (i, j)))
                    .map(|(i, j)| if i < sc && j < sr { v[(i * sr + j) as usize] } else { Cv::F((i == j) as u8 as f32) })
                    .collect()
            });
            return Ok(mk(Ek::Ctor(args), ty, c, line));
        }
        let mut have = 0u32;
        for a in &args {
            if have >= need {
                return self.err_at(line, &tname, "too many arguments");
            }
            have += a.ty.comps();
        }
        if have < need {
            return self.err_at(line, &tname, "not enough data provided for construction");
        }
        let c = all_const.then(|| args.iter().flat_map(|a| a.c.as_deref().expect("constante").to_vec()).take(need as usize).map(|x| x.to(target)).collect());
        Ok(mk(Ek::Ctor(args), ty, c, line))
    }
}

/// Variable raiz de una cadena de accesos (`a[i].b.c`).
pub(crate) fn root_var(e: &Expr) -> Option<VarId> {
    match &e.k {
        Ek::Var(v) => Some(*v),
        Ek::Index(b, _) | Ek::Field(b, _) | Ek::Swizzle(b, _) => root_var(b),
        _ => None,
    }
}
