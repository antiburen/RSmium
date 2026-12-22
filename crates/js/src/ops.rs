//! Operadores: aritmetica (Number y BigInt), comparaciones e `instanceof`.

use crate::bigint::Big;
use crate::heap::*;
use crate::lexer::BinOp;
use crate::runtime::*;
use crate::value::*;
use std::cmp::Ordering;

/// `base ** exp` de Number con los casos especiales de ECMAScript.
pub(crate) fn num_pow(a: f64, b: f64) -> f64 {
    if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) {
        return f64::NAN;
    }
    a.powf(b)
}
pub(crate) fn num_mod(a: f64, b: f64) -> f64 {
    if b.is_infinite() && a.is_finite() {
        return a;
    }
    // Enteros exactos (lo habitual): resto entero, mucho mas barato que fmod. El signo es el
    // del dividendo, como en fmod, y un cero con dividendo negativo es -0.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if a.abs() <= EXACT && b.abs() <= EXACT {
        let (i, j) = (a as i64, b as i64);
        if i as f64 == a && j as f64 == b && j != 0 {
            let r = i % j;
            return if r == 0 && a.is_sign_negative() { -0.0 } else { r as f64 };
        }
    }
    // `%` de Rust es fmod: conserva el signo del dividendo.
    a % b
}

impl Runtime {
    #[cold]
    pub(crate) fn add_slow(&mut self, a: Value, b: Value) -> Res<Value> {
        let a = self.to_primitive(a, 0)?;
        let b = self.to_primitive(b, 0)?;
        if a.is_string() || b.is_string() {
            let x = self.to_str_id(a)?;
            let y = self.to_str_id(b)?;
            return self.concat(x, y);
        }
        self.arith(BinOp::Add, a, b)
    }

    /// Operacion aritmetica o de bits sobre operandos cualesquiera.
    pub(crate) fn arith(&mut self, op: BinOp, a: Value, b: Value) -> Res<Value> {
        let a = self.to_numeric(a)?;
        let b = self.to_numeric(b)?;
        match (a.v(), b.v()) {
            (V::Num(x), V::Num(y)) => Ok(Value::number(match op {
                BinOp::Add => x + y,
                BinOp::Sub => x - y,
                BinOp::Mul => x * y,
                BinOp::Div => x / y,
                BinOp::Mod => num_mod(x, y),
                BinOp::Exp => num_pow(x, y),
                BinOp::BitAnd => (crate::numconv::to_int32(x) & crate::numconv::to_int32(y)) as f64,
                BinOp::BitOr => (crate::numconv::to_int32(x) | crate::numconv::to_int32(y)) as f64,
                BinOp::BitXor => (crate::numconv::to_int32(x) ^ crate::numconv::to_int32(y)) as f64,
                BinOp::Shl => crate::numconv::to_int32(x).wrapping_shl(crate::numconv::to_int32(y) as u32 & 31) as f64,
                BinOp::Shr => (crate::numconv::to_int32(x) >> (crate::numconv::to_int32(y) as u32 & 31)) as f64,
                BinOp::UShr => ((crate::numconv::to_int32(x) as u32) >> (crate::numconv::to_int32(y) as u32 & 31)) as f64,
                _ => f64::NAN,
            })),
            (V::Big(x), V::Big(y)) => {
                let (x, y) = (self.big(x).clone(), self.big(y).clone());
                // Coste cuadratico: se descuenta del presupuesto de trabajo.
                self.work(x.mag.len() * y.mag.len().max(1))?;
                let r = match op {
                    BinOp::Add => x.add(&y),
                    BinOp::Sub => x.sub(&y),
                    BinOp::Mul => {
                        if x.mag.len() + y.mag.len() > crate::bigint::MAX_LIMBS {
                            return Err(self.range_err("Maximum BigInt size exceeded"));
                        }
                        x.mul(&y)
                    }
                    BinOp::Div | BinOp::Mod => {
                        if y.is_zero() {
                            return Err(self.range_err("Division by zero"));
                        }
                        let (q, r) = x.div_rem(&y);
                        if op == BinOp::Div { q } else { r }
                    }
                    BinOp::Exp => {
                        if y.neg {
                            return Err(self.range_err("Exponent must be non-negative"));
                        }
                        let e = if y.mag.len() > 1 { u64::MAX } else { y.mag.first().copied().unwrap_or(0) as u64 };
                        match x.pow(e) {
                            Some(r) => r,
                            None => return Err(self.range_err("Maximum BigInt size exceeded")),
                        }
                    }
                    BinOp::BitAnd => x.bitop(&y, |a, b| a & b),
                    BinOp::BitOr => x.bitop(&y, |a, b| a | b),
                    BinOp::BitXor => x.bitop(&y, |a, b| a ^ b),
                    BinOp::Shl | BinOp::Shr => {
                        let left = (op == BinOp::Shl) != y.neg;
                        let n = if y.mag.len() > 1 { usize::MAX } else { y.mag.first().copied().unwrap_or(0) as usize };
                        if left {
                            if !x.is_zero() && n > crate::bigint::MAX_LIMBS * 32 {
                                return Err(self.range_err("Maximum BigInt size exceeded"));
                            }
                            if x.is_zero() { x } else { x.shl(n) }
                        } else {
                            x.shr(n.min(u32::MAX as usize))
                        }
                    }
                    _ => return Err(self.type_err("BigInts have no unsigned right shift, use >> instead")),
                };
                self.new_big(r)
            }
            _ => Err(self.type_err("Cannot mix BigInt and other types, use explicit conversions")),
        }
    }

    pub(crate) fn negate(&mut self, v: Value) -> Res<Value> {
        let v = self.to_numeric(v)?;
        match v.v() {
            V::Big(b) => {
                let r = self.big(b).neg();
                self.new_big(r)
            }
            V::Num(n) => Ok(Value::number(-n)),
            _ => Ok(v),
        }
    }
    pub(crate) fn bit_not(&mut self, v: Value) -> Res<Value> {
        let v = self.to_numeric(v)?;
        match v.v() {
            V::Big(b) => {
                // ~x = -x - 1
                let r = self.big(b).neg().sub(&Big::from_u64(1));
                self.new_big(r)
            }
            V::Num(n) => Ok(Value::int(!crate::numconv::to_int32(n))),
            _ => Ok(v),
        }
    }
    /// Incremento o decremento de un valor ya numerico.
    pub(crate) fn inc(&mut self, v: Value, d: i64) -> Res<Value> {
        let v = self.to_numeric(v)?;
        match v.v() {
            V::Big(b) => {
                let r = self.big(b).add(&Big::from_i64(d));
                self.new_big(r)
            }
            V::Num(n) => Ok(Value::number(n + d as f64)),
            _ => Ok(v),
        }
    }

    /// Comparacion abstracta `a < b`: None si alguno es NaN.
    pub(crate) fn compare(&mut self, a: Value, b: Value, left_first: bool) -> Res<Option<Ordering>> {
        let (a, b) = if left_first {
            let a = self.to_primitive(a, 1)?;
            (a, self.to_primitive(b, 1)?)
        } else {
            let b = self.to_primitive(b, 1)?;
            (self.to_primitive(a, 1)?, b)
        };
        if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
            let (x, y) = (self.s(x), self.s(y));
            return Ok(Some(x.view().cmp(y.view())));
        }
        match (a.v(), b.v()) {
            (V::Big(x), V::Str(s)) => {
                let Some(y) = self.str_to_big(s) else { return Ok(None) };
                return Ok(Some(self.big(x).cmp(&y)));
            }
            (V::Str(s), V::Big(y)) => {
                let Some(x) = self.str_to_big(s) else { return Ok(None) };
                return Ok(Some(x.cmp(self.big(y))));
            }
            _ => {}
        }
        let a = self.to_numeric(a)?;
        let b = self.to_numeric(b)?;
        Ok(match (a.v(), b.v()) {
            (V::Num(x), V::Num(y)) => x.partial_cmp(&y),
            (V::Big(x), V::Big(y)) => Some(self.big(x).cmp(self.big(y))),
            (V::Big(x), V::Num(y)) => (!y.is_nan()).then(|| self.big(x).cmp_f64(y)),
            (V::Num(x), V::Big(y)) => (!x.is_nan()).then(|| self.big(y).cmp_f64(x).reverse()),
            _ => None,
        })
    }
    /// Evalua `<`, `>`, `<=` o `>=`.
    pub(crate) fn relational(&mut self, op: BinOp, a: Value, b: Value) -> Res<bool> {
        let o = self.compare(a, b, true)?;
        Ok(match op {
            BinOp::Lt => o == Some(Ordering::Less),
            BinOp::Gt => o == Some(Ordering::Greater),
            BinOp::Le => matches!(o, Some(Ordering::Less | Ordering::Equal)),
            _ => matches!(o, Some(Ordering::Greater | Ordering::Equal)),
        })
    }

    pub(crate) fn instance_of(&mut self, v: Value, target: Value) -> Res<bool> {
        let Some(t) = target.as_obj() else {
            return Err(self.type_err("Right-hand side of 'instanceof' is not callable"));
        };
        let m = self.get_method(target, sym::HAS_INSTANCE)?;
        if !m.is_undefined() {
            let r = self.call(m, target, &[v])?;
            return Ok(self.truthy(r));
        }
        if !self.is_callable(target) {
            return Err(self.type_err("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_has_instance(t, v)
    }
    pub(crate) fn ordinary_has_instance(&mut self, c: ObjId, v: Value) -> Res<bool> {
        if self.heap.obj(c).flags & oflags::CALLABLE == 0 {
            return Ok(false);
        }
        if let Kind::Bound(b) = &self.heap.obj(c).kind {
            let t = b.0;
            // Una cadena de funciones ligadas no debe agotar la pila nativa.
            if self.native_depth >= self.limits.native_depth {
                return Err(self.range_err("Maximum call stack size exceeded"));
            }
            self.native_depth += 1;
            let r = self.instance_of(v, t);
            self.native_depth -= 1;
            return r;
        }
        let Some(mut o) = v.as_obj() else { return Ok(false) };
        let p = self.get_o(c, atom::PROTOTYPE)?;
        if !p.is_object() {
            return Err(self.type_err("Function has non-object prototype in instanceof check"));
        }
        let mut steps = 0u32;
        loop {
            let proto = self.get_proto(o)?;
            match proto.as_obj() {
                None => return Ok(false),
                Some(_) if proto == p => return Ok(true),
                Some(x) => o = x,
            }
            steps += 1;
            if steps & 1023 == 0 {
                self.work(65536)?;
            }
        }
    }
}
