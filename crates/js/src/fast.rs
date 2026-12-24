//! Bucle principal de la maquina virtual: las instrucciones frecuentes con sus
//! caminos rapidos, los caches por clave y las llamadas entre funciones JS.
//!
//! Lo que no encaja sale con `Exit::Slow` sin haber avanzado, y la instruccion
//! se ejecuta en `Runtime::run`, que tiene la version general.
//!
//! # Caches
//!
//! Cada funcion caliente tiene dos entradas ([`Ic`]) por cada clave de su tabla
//! `keys`, compartidas por todos los accesos de la funcion a esa clave. Las
//! propiedades propias solo dependen de la forma del objeto. Todo lo que depende
//! de otros objetos (prototipos, ausencias, transiciones, globales) exige ademas
//! que no haya cambiado la version de su grupo de claves (`Heap::epochs`), que avanza
//! al anadir, quitar o redefinir esa clave en un objeto marcado con `oflags::WATCHED`.
//! Todas avanzan al cambiar el prototipo de un objeto vigilado y en cada recoleccion.

use crate::bytecode::{Op, flags};
use crate::heap::*;
use crate::lexer::BinOp;
use crate::numconv::to_int32;
use crate::ops::{num_mod, num_pow};
use crate::runtime::*;
use crate::value::*;

pub(crate) enum Exit {
    /// La instruccion actual necesita la version general.
    Slow,
    Done(Value),
    Throw(Value),
}

/// Valor numerico de un primitivo que no es cadena, simbolo ni BigInt (ToNumber sin efectos).
#[inline(always)]
fn plain_num(v: Value) -> Option<f64> {
    if let Some(n) = v.as_number() {
        Some(n)
    } else if let Some(b) = v.as_bool() {
        Some(b as u8 as f64)
    } else if v.is_null() {
        Some(0.0)
    } else if v.is_undefined() {
        Some(f64::NAN)
    } else {
        None
    }
}

/// Forma reservada de las entradas de cache de los metodos de un primitivo (cadena o numero).
#[inline(always)]
fn prim_shape(v: Value) -> Option<ShapeId> {
    if v.is_string() {
        Some(STRING_SHAPE)
    } else if v.is_number() {
        Some(NUMBER_SHAPE)
    } else {
        None
    }
}

/// Las funciones de biblioteca no garantizan la forma de sus NaN.
fn canon(n: f64) -> f64 {
    if n.is_nan() { f64::NAN } else { n }
}

/// Prototipos que se vigilan como mucho para crear una entrada de cache.
const MAX_CHAIN: usize = 32;
/// Fallos de cache tras los que una funcion merece sus propias entradas.
const WARM: u32 = 12;

/// Lectura de una propiedad fuera del camino rapido.
enum Field {
    Value(Value),
    /// Accesor escrito en JS: se apila su marco.
    Call(ObjId),
}

/// Resultado de buscar una propiedad de datos por la cadena de prototipos.
enum Found {
    Value(Value),
    /// Requiere el camino general: accesor, objeto exotico, clave de indice...
    Other,
}

impl Runtime {
    /// Entradas de cache de una funcion, creadas al calentarse.
    fn warm_ics<'a>(&mut self, code: &'a Code) -> Option<&'a [IcPair]> {
        if let Some(v) = code.ics.get() {
            return Some(v);
        }
        let n = code.heat.get();
        if n < WARM {
            code.heat.set(n + 1);
            return None;
        }
        self.heap.charge(code.keys.len() * size_of::<IcPair>());
        Some(code.ics.get_or_init(|| vec![IcPair::default(); code.keys.len()].into()))
    }

    /// La busqueda de `key` en `o` puede no depender solo de su forma y su prototipo.
    fn exotic_for(&self, o: ObjId, key: PropKey) -> bool {
        match &self.heap.obj(o).kind {
            Kind::Proxy(..) | Kind::Namespace(_) => true,
            &Kind::Host(class, _, _) => self.intercepts(class, key),
            Kind::Array(_) | Kind::Prim(_) => key == atom::LENGTH,
            // Las cadenas numericas canonicas ("1.5", "-0", "Infinity", "NaN") son indices.
            Kind::Typed(_) => match key {
                PropKey::Str(s) => !matches!(self.heap.str_flat(s).and_then(|s| s.at(0)), Some(c) if c != 45 && c != 73 && c != 78 && !(48..58).contains(&c)),
                _ => false,
            },
            _ => false,
        }
    }

    /// Busca `keys[k]` en `o` sin ejecutar codigo y anota el resultado en el cache.
    #[inline(never)]
    fn find(&mut self, o: ObjId, k: usize, code: &Code) -> Found {
        let key = code.keys[k];
        if matches!(key, PropKey::Index(_)) {
            return Found::Other;
        }
        let mut chain = [o; MAX_CHAIN];
        let mut n = 0;
        let mut cur = o;
        // Se paso por un objeto del anfitrion cuyos interceptores solo miran lo que no esta en
        // su cadena: lo encontrado vale para cualquiera de su forma, lo que falta no.
        let mut hooked = false;
        let hit = loop {
            if n == MAX_CHAIN {
                return Found::Other;
            }
            if self.exotic_for(cur, key) {
                match self.heap.obj(cur).kind {
                    Kind::Host(class, ..) if matches!(key, PropKey::Str(_)) && !self.named_first(class) && !self.added_name(class, key) => hooked = true,
                    _ => return Found::Other,
                }
            }
            chain[n] = cur;
            n += 1;
            let ob = self.heap.obj(cur);
            let (shape, proto) = (ob.shape, ob.proto);
            if let Some(h) = self.heap.lookup(shape, key) {
                break Some(h);
            }
            match proto.as_obj() {
                Some(p) => cur = p,
                None => break None,
            }
        };
        let ob = self.heap.obj(o);
        let (shape, proto) = (ob.shape, ob.proto);
        if hooked && hit.is_none() {
            return Found::Other;
        }
        // Los arrays comparten forma con los objetos, pero su longitud es propia; no asi la de
        // los objetos con interceptores.
        let cacheable = key != atom::LENGTH || n == 1 && hit.is_some() || matches!(self.heap.obj(o).kind, Kind::Host(class, ..) if self.host_hooks(class));
        // Un diccionario tiene forma propia, que cambia con su estructura si algun cache la nombra.
        if cacheable {
            self.heap.observe(shape);
        }
        if cacheable {
            let (kind, slot) = match hit {
                Some((s, a)) if n == 1 => (if a & (A_W | A_ACC) == A_W { IcKind::OwnRw } else { IcKind::Own }, s),
                Some((s, _)) => (IcKind::Proto, s),
                None => (IcKind::Absent, 0),
            };
            if n > 1 || hit.is_none() {
                for &c in &chain[1..n] {
                    self.heap.obj_mut(c).flags |= oflags::WATCHED;
                }
            }
            let epoch = self.heap.epoch_of(key);
            self.heap.mega_put(Mega { shape, key, proto, holder: cur, slot, epoch, kind });
            if let Some(ics) = self.warm_ics(code) {
                ics[k].put(Ic { shape, slot, proto, holder: cur, epoch, kind, bucket: key_bucket(key) });
            }
        }
        match hit {
            None => Found::Value(Value::UNDEFINED),
            Some((slot, _)) => {
                let v = self.heap.obj(cur).slots[slot as usize];
                // Un accesor se guarda como celda; EMPTY es un `prototype` sin crear.
                if v.as_cell().is_some() || v.is_empty() { Found::Other } else { Found::Value(v) }
            }
        }
    }

    /// Lectura por el cache comun tras fallar las entradas de la funcion, que se rellenan con
    /// lo encontrado. Puede devolver la celda de un accesor; EMPTY si no hay entrada.
    #[inline(never)]
    fn probe(&mut self, o: ObjId, k: usize, code: &Code) -> Value {
        let key = code.keys[k];
        let (r, e) = self.heap.mega_get(o, key);
        if r.is_empty() {
            return r;
        }
        if let Some(ics) = self.warm_ics(code) {
            ics[k].put(Ic { shape: e.shape, slot: e.slot, proto: e.proto, holder: e.holder, epoch: e.epoch, kind: e.kind, bucket: key_bucket(key) });
        }
        r
    }

    /// Lectura de una propiedad cuando las entradas de la funcion no dan el valor: `r` es lo
    /// que dieron (EMPTY o la celda de un accesor).
    #[inline(never)]
    fn field_slow(&mut self, v: Value, k: usize, mut r: Value, top: usize, tmp_base: usize, code: &Code) -> Res<Field> {
        if r.is_empty()
            && let Some(o) = v.as_obj()
        {
            r = self.probe(o, k, code);
            if !r.is_internal() {
                return Ok(Field::Value(r));
            }
        }
        if let Some(c) = r.as_cell()
            && let Some(g) = self.heap.cell(c).as_obj()
        {
            let x = self.heap.obj(g);
            let here = x.realm == self.heap.realm;
            match x.kind {
                Kind::Func(_) => return Ok(Field::Call(g)),
                // Los de la biblioteca y los del anfitrion (el DOM) se llaman sin buscar otra vez
                // la propiedad.
                Kind::Native(nf, _) | Kind::NativeData(nf, _) if here => {
                    let a = Args { this: v, base: top as u32, argc: 0, new_target: Value::EMPTY, callee: g };
                    let r = nf(self, a)?;
                    self.tmp.truncate(tmp_base);
                    return Ok(Field::Value(r));
                }
                Kind::HostFn(i) if here => return self.call_host(i, g, v, top, 0, Value::EMPTY).map(Field::Value),
                _ => {}
            }
        }
        self.get_key(v, k, code).map(Field::Value)
    }

    /// Lectura general de una propiedad tras fallar el cache.
    #[inline(never)]
    fn get_key(&mut self, v: Value, k: usize, code: &Code) -> Res<Value> {
        if let Some(o) = v.as_obj()
            && let Found::Value(r) = self.find(o, k, code)
        {
            return Ok(r);
        }
        if let (Some(shape), PropKey::Str(_)) = (prim_shape(v), code.keys[k])
            && code.keys[k] != atom::LENGTH
        {
            // Metodos de cadenas y numeros: entrada con una forma reservada.
            let p = self.proto(if shape == STRING_SHAPE { P::String } else { P::Number });
            if let Found::Value(r) = self.find(p, k, code) {
                if let Some(ics) = code.ics.get()
                    && let Some((slot, _)) = self.heap.lookup(self.heap.obj(p).shape, code.keys[k])
                {
                    self.heap.obj_mut(p).flags |= oflags::WATCHED;
                    let key = code.keys[k];
                    ics[k].put(Ic {
                        shape,
                        slot,
                        proto: ProtoRef::NONE,
                        holder: p,
                        epoch: self.heap.epoch_of(key),
                        kind: IcKind::Proto,
                        bucket: key_bucket(key),
                    });
                }
                return Ok(r);
            }
        }
        self.get_v(v, code.keys[k])
    }

    /// Escritura general de una propiedad tras fallar el cache.
    #[inline(never)]
    fn set_key(&mut self, b: Value, k: usize, v: Value, code: &Code) -> Res<()> {
        let key = code.keys[k];
        // Cache comun de escrituras: sitios con mas formas de las que caben en los suyos.
        if let Some(o) = b.as_obj()
            && let Some(e) = self.heap.mega_w_get(o, key)
        {
            let epoch = self.heap.epoch_of(key);
            self.heap.dirty(o);
            let x = &mut self.heap.objs.items[o.0 as usize];
            let done = match e.kind {
                IcKind::OwnRw => {
                    x.slots[e.slot as usize] = v;
                    true
                }
                IcKind::Add if e.epoch == epoch && x.flags & (oflags::EXTENSIBLE | oflags::WATCHED) == oflags::EXTENSIBLE => {
                    x.shape = ShapeId(e.slot);
                    let grown = push_slot(&mut self.heap.pool, &mut x.slots, v);
                    if grown != 0 {
                        self.heap.charge(grown);
                    }
                    true
                }
                _ => false,
            };
            if done {
                if let Some(ics) = self.warm_ics(code) {
                    ics[k].put(Ic { shape: e.shape, slot: e.slot, proto: e.proto, holder: o, epoch: e.epoch, kind: e.kind, bucket: key_bucket(key) });
                }
                return Ok(());
            }
        }
        if let Some(o) = b.as_obj()
            && !matches!(key, PropKey::Index(_))
            && !self.exotic_for(o, key)
        {
            let ob = self.heap.obj(o);
            let (shape, proto, fl) = (ob.shape, ob.proto, ob.flags);
            match self.heap.lookup(shape, key) {
                Some((slot, a)) if a & (A_ACC | A_W) == A_W => {
                    self.heap.obj_mut(o).slots[slot as usize] = v;
                    self.heap.observe(shape);
                    self.heap.mega_w_put(Mega { shape, key, proto, holder: o, slot, epoch: 0, kind: IcKind::OwnRw });
                    if let Some(ics) = self.warm_ics(code) {
                        ics[k].put(Ic { shape, slot, proto: ProtoRef::NONE, holder: o, epoch: 0, kind: IcKind::OwnRw, bucket: 0 });
                    }
                    return Ok(());
                }
                None if fl & oflags::EXTENSIBLE != 0 => {
                    // Propiedad nueva: nadie en la cadena puede interceptar la escritura. Una
                    // propiedad heredada de datos y escribible tampoco: la propia la tapa.
                    let mut chain = [o; MAX_CHAIN];
                    let (mut n, mut cur) = (0, proto);
                    let free = loop {
                        let Some(p) = cur.as_obj() else { break true };
                        if n == MAX_CHAIN || self.exotic_for(p, key) {
                            break false;
                        }
                        chain[n] = p;
                        n += 1;
                        if let Some((_, a)) = self.heap.lookup(self.heap.obj(p).shape, key) {
                            break a & (A_ACC | A_W) == A_W;
                        }
                        cur = self.heap.obj(p).proto;
                    };
                    if free {
                        self.heap.add_prop(o, key, A_WEC, v);
                        if self.heap.bytes > self.heap.limit {
                            return Err(self.oom());
                        }
                        let next = self.heap.obj(o).shape;
                        if !self.heap.is_dict(next) {
                            for &c in &chain[..n] {
                                self.heap.obj_mut(c).flags |= oflags::WATCHED;
                            }
                            let epoch = self.heap.epoch_of(key);
                            self.heap.mega_w_put(Mega { shape, key, proto, holder: o, slot: next.0, epoch, kind: IcKind::Add });
                            if let Some(ics) = self.warm_ics(code) {
                                ics[k].put(Ic { shape, slot: next.0, proto, holder: o, epoch, kind: IcKind::Add, bucket: key_bucket(key) });
                            }
                        }
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        self.set_v(b, key, v, code.flags & flags::STRICT != 0)
    }

    /// Definicion de una propiedad de un literal o campo de clase tras fallar el cache.
    #[inline(never)]
    fn def_key(&mut self, o: ObjId, k: usize, v: Value, code: &Code) -> Res<()> {
        let key = code.keys[k];
        let shape = self.heap.obj(o).shape;
        self.create_data(o, key, v)?;
        let next = self.heap.obj(o).shape;
        if next != shape
            && !matches!(key, PropKey::Index(_))
            && key != atom::LENGTH
            && !self.exotic_for(o, key)
            && !self.heap.is_dict(next)
            && let Some(ics) = self.warm_ics(code)
        {
            ics[k].put(Ic { shape, slot: next.0, proto: ProtoRef::NONE, holder: o, epoch: 0, kind: IcKind::Def, bucket: 0 });
        }
        Ok(())
    }

    #[inline(never)]
    fn global_key(&mut self, k: usize, code: &Code, type_of: bool) -> Res<Value> {
        if let Some(getter) = self.cached_global_getter(k, code) {
            return self.call(getter, Value::obj(self.global), &[]);
        }
        let PropKey::Str(id) = code.keys[k] else { return Ok(Value::UNDEFINED) };
        let v = self.get_global(id, type_of)?;
        let g = self.global;
        if let Some(&slot) = self.lex.get(&id) {
            if let Some(ics) = self.warm_ics(code) {
                ics[k].put(Ic { shape: LEX_SHAPE, slot, proto: ProtoRef::NONE, holder: g, epoch: 0, kind: IcKind::Own, bucket: 0 });
            }
        } else if !matches!(self.heap.obj(g).kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_))
            && let Some((slot, _)) = self.heap.lookup(self.heap.obj(g).shape, PropKey::Str(id))
            && let Some(ics) = self.warm_ics(code)
        {
            self.heap.obj_mut(g).flags |= oflags::WATCHED;
            let key = PropKey::Str(id);
            ics[k].put(Ic {
                shape: GLOBAL_SHAPE,
                slot,
                proto: ProtoRef::NONE,
                holder: g,
                epoch: self.heap.epoch_of(key),
                kind: IcKind::Proto,
                bucket: key_bucket(key),
            });
        }
        Ok(v)
    }

    /// El getter del accesor del global (`document`, por ejemplo) que la cache de `k` ya tiene
    /// localizado, para llamarlo sin volver a resolver el nombre. Se relee del hueco cada vez, asi
    /// que redefinirlo vale enseguida; el receptor lo comprueba el como en cualquier llamada.
    fn cached_global_getter(&self, k: usize, code: &Code) -> Option<Value> {
        let pair = &code.ics.get()?[k];
        let mut ic = pair.0.get();
        if ic.shape.0 < LEX_SHAPE.0 {
            ic = pair.1.get();
        }
        if ic.holder != self.global || ic.shape != GLOBAL_SHAPE || !self.heap.ic_valid(&ic) {
            return None;
        }
        let cell = self.heap.obj(ic.holder).slots[ic.slot as usize].as_cell()?;
        let CellData(getter, setter) = self.heap.cells.items[cell.0 as usize];
        // Sin getter la propiedad aun no tiene valor (`Own::Pending`); sin setter es un accesor del
        // anfitrion sin materializar. Los dos van por el camino completo.
        (!getter.is_empty() && !setter.is_empty() && !getter.is_undefined()).then_some(getter)
    }

    #[inline(never)]
    fn set_global_key(&mut self, k: usize, v: Value, code: &Code) -> Res<()> {
        let key = code.keys[k];
        self.set_global(key, v, code.flags & flags::STRICT != 0)?;
        if let Some(&slot) = self.lex.get(&sk(key))
            && let Some(ics) = self.warm_ics(code)
        {
            let g = self.global;
            ics[k].put(Ic { shape: LEX_SHAPE, slot, proto: ProtoRef::NONE, holder: g, epoch: 0, kind: IcKind::Own, bucket: 0 });
        }
        Ok(())
    }

    /// Lectura indexada general.
    #[inline(never)]
    pub(crate) fn get_index_v(&mut self, b: Value, kv: Value) -> Res<Value> {
        if b.is_nullish() {
            let (bs, ks) = (self.show(b), self.show_key(kv));
            return Err(self.type_err(&format!("Cannot read properties of {bs} (reading {ks})")));
        }
        let key = self.to_key(kv)?;
        if let Some(o) = b.as_obj()
            && !matches!(key, PropKey::Index(_))
            && let Some(v) = self.get_fast(o, key)
        {
            return Ok(v);
        }
        self.get_v(b, key)
    }
    /// Escritura indexada general.
    #[inline(never)]
    pub(crate) fn set_index_v(&mut self, b: Value, kv: Value, v: Value, strict: bool) -> Res<()> {
        if b.is_nullish() {
            let (bs, ks) = (self.show(b), self.show_key(kv));
            return Err(self.type_err(&format!("Cannot set properties of {bs} (setting {ks})")));
        }
        let key = self.to_key(kv)?;
        if let Some(o) = b.as_obj()
            && self.set_fast(o, key, v)
        {
            return Ok(());
        }
        self.set_v(b, key, v, strict)
    }

    /// Objeto `this` para `new` sobre una funcion que no es constructor derivado.
    #[inline(never)]
    fn construct_this(&mut self, nt: Value) -> Res<Value> {
        let p = self.proto_from_ctor(nt, P::Object)?;
        Ok(Value::obj(self.new_obj_proto(p, Kind::Plain)))
    }

    /// Apila el marco de una funcion sin argumentos especiales; el resto usa `push_frame`.
    /// Con `NEW`, llamada con `new` y `new_target` (las clases se admiten entonces).
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_simple<const NEW: bool>(
        &mut self,
        func: ObjId,
        code: &Code,
        this: Value,
        args: usize,
        argc: usize,
        dst: u32,
        new_target: Value,
    ) -> bool {
        let end = args + code.nregs as usize;
        let class = if NEW { 0 } else { flags::CLASS };
        if code.flags & (class | flags::HAS_REST | flags::HAS_ARGS | flags::LAZY) != 0
            || self.frames.len() >= self.limits.call_depth
            || end > self.limits.stack_values
            || self.heap.obj(func).realm != self.heap.realm
        {
            return false;
        }
        self.stack.truncate(args + argc.min(code.nparams as usize));
        self.stack.resize(end, Value::UNDEFINED);
        let flags = if NEW { F_CONSTRUCT } else { 0 };
        self.frames.push(Frame { pc: 0, base: args as u32, func, this, new_target, dst, flags, co: None, realm: 0 });
        true
    }

    /// [`Self::push_simple`] de una llamada con `new`, fuera de linea: asi no engorda el bucle
    /// principal (lo notaban las llamadas corrientes).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn push_simple_new(&mut self, func: ObjId, code: &Code, this: Value, args: usize, argc: usize, dst: u32, new_target: Value) -> bool {
        self.push_simple::<true>(func, code, this, args, argc, dst, new_target)
    }

    /// Ejecuta el marco superior hasta que termine, lance o necesite `run`.
    // La ventana de registros se recupera tras cada llamada al runtime, se use o no despues.
    #[allow(unused_assignments)]
    #[inline(never)]
    pub(crate) fn run_fast(&mut self, stop: usize, tmp_base: usize) -> Exit {
        let mut fi = self.frames.len() - 1;
        let Some(mut data) = self.heap.func(self.frames[fi].func).cloned() else { return Exit::Slow };
        // Datos de los marcos llamantes entrados aqui (en `self.callers`, por encima de este
        // tope): al volver se recuperan sin buscarlos ni tocar su cuenta de referencias.
        let callers = self.callers.len();
        let mut code: &Code = &data.code;
        let mut base = self.frames[fi].base as usize;
        let mut pc = self.frames[fi].pc as usize;
        let mut ops = &code.ops[..];
        let mut regs = &mut self.stack[base..base + code.nregs as usize];

        macro_rules! reg {
            ($r:expr) => {
                regs[$r as usize]
            };
        }
        macro_rules! sync {
            () => {
                self.frames[fi].pc = pc as u32
            };
        }
        // Recupera la ventana de registros tras usar el runtime completo.
        macro_rules! reload {
            () => {
                regs = &mut self.stack[base..base + code.nregs as usize]
            };
        }

        let exit = 'run: loop {
            macro_rules! slow {
                () => {{
                    pc -= 1;
                    break 'run Exit::Slow;
                }};
            }
            macro_rules! tri {
                ($e:expr) => {
                    match $e {
                        Ok(v) => v,
                        Err(e) => break 'run Exit::Throw(e),
                    }
                };
            }
            // Llamada al runtime que puede fallar: deja el resultado y recupera los registros.
            macro_rules! call_rt {
                ($e:expr) => {{
                    sync!();
                    let r = tri!($e);
                    reload!();
                    r
                }};
            }
            macro_rules! arith {
                ($d:expr, $a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let (a, b) = (reg!($a), reg!($b));
                    reg!($d) = match (a.as_number(), b.as_number()) {
                        (Some($x), Some($y)) => Value::num($fast),
                        _ => call_rt!(self.arith($op, a, b)),
                    };
                }};
            }
            macro_rules! arith_i {
                ($d:expr, $a:expr, $i:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let a = reg!($a);
                    reg!($d) = match a.as_number() {
                        Some($x) => {
                            let $y = $i as f64;
                            Value::num($fast)
                        }
                        None => call_rt!(self.arith($op, a, Value::int($i as i32))),
                    };
                }};
            }
            macro_rules! int_op {
                ($d:expr, $a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let (a, b) = (reg!($a), reg!($b));
                    reg!($d) = match (a.as_number(), b.as_number()) {
                        (Some(p), Some(q)) => {
                            let ($x, $y) = (to_int32(p), to_int32(q));
                            Value::from($fast)
                        }
                        _ => call_rt!(self.arith($op, a, b)),
                    };
                }};
            }
            macro_rules! int_op_i {
                ($d:expr, $a:expr, $i:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let a = reg!($a);
                    reg!($d) = match a.as_number() {
                        Some(p) => {
                            let ($x, $y) = (to_int32(p), $i as i32);
                            Value::from($fast)
                        }
                        None => call_rt!(self.arith($op, a, Value::int($i as i32))),
                    };
                }};
            }
            macro_rules! rel {
                ($a:expr, $b:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let (a, b) = (reg!($a), reg!($b));
                    match (a.as_number(), b.as_number()) {
                        (Some($x), Some($y)) => $fast,
                        _ => call_rt!(self.relational($op, a, b)),
                    }
                }};
            }
            macro_rules! rel_i {
                ($a:expr, $i:expr, $op:expr, |$x:ident, $y:ident| $fast:expr) => {{
                    let a = reg!($a);
                    match a.as_number() {
                        Some($x) => {
                            let $y = $i as f64;
                            $fast
                        }
                        None => call_rt!(self.relational($op, a, Value::int($i as i32))),
                    }
                }};
            }
            macro_rules! seq {
                ($a:expr, $b:expr) => {{
                    let (a, b) = (reg!($a), reg!($b));
                    match (a.as_number(), b.as_number()) {
                        (Some(x), Some(y)) => x == y,
                        _ if a == b => true,
                        _ => match (a.as_str(), b.as_str()) {
                            (Some(x), Some(y)) => self.heap.str_eq(x, y),
                            _ if a.is_bigint() && b.is_bigint() => {
                                let r = self.strict_eq(a, b);
                                reload!();
                                r
                            }
                            _ => false,
                        },
                    }
                }};
            }
            // Punto seguro: aqui no hay valores vivos fuera de los registros.
            macro_rules! safepoint {
                () => {{
                    self.tmp.truncate(tmp_base);
                    if self.heap.gc_pending {
                        sync!();
                        self.gc();
                        if self.heap.bytes > self.heap.limit {
                            break 'run Exit::Throw(self.oom());
                        }
                        reload!();
                    }
                }};
            }
            macro_rules! tick {
                () => {{
                    self.ticks -= 1;
                    if self.ticks == 0 {
                        sync!();
                        tri!(self.check_interrupt());
                        reload!();
                    }
                }};
            }
            // Salto tomado; hacia atras cierra un bucle.
            macro_rules! goto {
                ($t:expr) => {{
                    let from = pc;
                    pc = $t as usize;
                    if pc < from {
                        tick!();
                        safepoint!();
                    }
                }};
            }
            macro_rules! jump_if {
                ($c:expr) => {{
                    let c = $c;
                    let Op::Target(t) = ops[pc] else { slow!() };
                    if c { goto!(t) } else { pc += 1 }
                }};
            }
            // Entra en el marco recien apilado.
            macro_rules! enter {
                () => {{
                    fi += 1;
                    let f = &self.frames[fi];
                    base = f.base as usize;
                    pc = 0;
                    match self.heap.func(f.func) {
                        Some(d) => self.callers.push(std::mem::replace(&mut data, d.clone())),
                        None => break 'run Exit::Slow,
                    }
                    code = &data.code;
                    ops = &code.ops[..];
                    reload!();
                }};
            }
            // Lectura por cache de `keys[k]`: EMPTY si no hay entrada valida.
            macro_rules! cached {
                ($ob:expr, $k:expr) => {{
                    let x = self.heap.obj($ob);
                    match code.ics.get() {
                        Some(ics) => {
                            let p = &ics[$k as usize];
                            let mut ic = p.0.get();
                            if ic.shape != x.shape || !ic.kind.reads() {
                                ic = p.1.get();
                            }
                            if ic.shape != x.shape {
                                Value::EMPTY
                            } else {
                                match ic.kind {
                                    IcKind::Own | IcKind::OwnRw => x.slots[ic.slot as usize],
                                    IcKind::Proto if self.heap.ic_valid(&ic) && x.proto == ic.proto => self.heap.obj(ic.holder).slots[ic.slot as usize],
                                    IcKind::Absent if self.heap.ic_valid(&ic) && x.proto == ic.proto => Value::UNDEFINED,
                                    _ => Value::EMPTY,
                                }
                            }
                        }
                        None => Value::EMPTY,
                    }
                }};
            }
            macro_rules! get_field {
                ($d:expr, $v:expr, $k:expr) => {{
                    let v: Value = $v;
                    let mut r = Value::EMPTY;
                    if let Some(ob) = v.as_obj() {
                        r = cached!(ob, $k);
                    } else if let Some(prim) = prim_shape(v)
                        && let Some(ics) = code.ics.get()
                    {
                        let ic = ics[$k as usize].0.get();
                        if ic.shape == prim && self.heap.ic_valid(&ic) {
                            r = self.heap.obj(ic.holder).slots[ic.slot as usize];
                        }
                    }
                    if r.is_internal() {
                        let top = base + code.nregs as usize;
                        match call_rt!(self.field_slow(v, $k as usize, r, top, tmp_base, code)) {
                            Field::Value(x) => r = x,
                            // Un accesor escrito en JS no necesita reentrar en la maquina.
                            Field::Call(g) => {
                                tri!(self.push_frame(g, v, top, 0, Value::EMPTY, (base + $d as usize) as u32, 0));
                                enter!();
                                continue;
                            }
                        }
                    }
                    reg!($d) = r;
                }};
            }

            let op = ops[pc];
            pc += 1;
            match op {
                Op::LoadUndef(d) => reg!(d) = Value::UNDEFINED,
                Op::LoadNull(d) => reg!(d) = Value::NULL,
                Op::LoadBool(d, b) => reg!(d) = Value::boolean(b),
                Op::LoadEmpty(d) => reg!(d) = Value::EMPTY,
                Op::LoadInt(d, i) => reg!(d) = Value::int(i),
                Op::LoadConst(d, c) => reg!(d) = code.consts.consts[c as usize],
                Op::Move(d, s) => reg!(d) = reg!(s),
                Op::NewCell(r) => reg!(r) = Value::cell(self.heap.alloc_cell(reg!(r), Value::UNDEFINED)),
                Op::CopyCell(r) => {
                    if let Some(c) = reg!(r).as_cell() {
                        let v = self.heap.cell(c);
                        reg!(r) = Value::cell(self.heap.alloc_cell(v, Value::UNDEFINED));
                    }
                }
                Op::GetCell(d, r) => {
                    if let Some(c) = reg!(r).as_cell() {
                        reg!(d) = self.heap.cell(c);
                    }
                }
                Op::SetCell(r, s) => {
                    if let Some(c) = reg!(r).as_cell() {
                        self.heap.set_cell(c, reg!(s));
                    }
                }
                Op::GetUp(d, i) => {
                    if let Some(c) = data.upvals[i as usize].as_cell() {
                        reg!(d) = self.heap.cell(c);
                    }
                }
                Op::SetUp(i, s) => {
                    if let Some(c) = data.upvals[i as usize].as_cell() {
                        self.heap.set_cell(c, reg!(s));
                    }
                }
                Op::GetCellChk(d, r, _) => {
                    let v = reg!(r).as_cell().map_or(Value::EMPTY, |c| self.heap.cell(c));
                    if v.is_empty() {
                        slow!();
                    }
                    reg!(d) = v;
                }
                Op::GetUpChk(d, i, _) => {
                    let v = data.upvals[i as usize].as_cell().map_or(Value::EMPTY, |c| self.heap.cell(c));
                    if v.is_empty() {
                        slow!();
                    }
                    reg!(d) = v;
                }
                Op::CheckInit(r, _) => {
                    if reg!(r).is_empty() {
                        slow!();
                    }
                }
                Op::GetGlobal(d, k) => {
                    let mut r = Value::EMPTY;
                    if let Some(ics) = code.ics.get() {
                        let p = &ics[k as usize];
                        let mut ic = p.0.get();
                        if ic.shape.0 < LEX_SHAPE.0 {
                            ic = p.1.get();
                        }
                        // La cache es de un objeto global concreto: el de otro realm no vale.
                        if ic.holder != self.global {
                        } else if ic.shape == LEX_SHAPE {
                            r = self.lex_vals[ic.slot as usize].0;
                        } else if ic.shape == GLOBAL_SHAPE && self.heap.ic_valid(&ic) {
                            r = self.heap.obj(ic.holder).slots[ic.slot as usize];
                        }
                    }
                    if r.is_internal() {
                        r = call_rt!(self.global_key(k as usize, code, false));
                    }
                    reg!(d) = r;
                }
                Op::SetGlobal(s, k) => {
                    let v = reg!(s);
                    if let Some(ics) = code.ics.get()
                        && let ic = ics[k as usize].0.get()
                        && ic.shape == LEX_SHAPE
                        && ic.holder == self.global
                        && let e = &mut self.lex_vals[ic.slot as usize]
                        && !e.1
                        && !e.0.is_empty()
                    {
                        e.0 = v;
                        continue;
                    }
                    call_rt!(self.set_global_key(k as usize, v, code));
                }
                Op::Callee(d) => reg!(d) = Value::obj(self.frames[fi].func),
                Op::CoerceThis(d) => {
                    let t = self.frames[fi].this;
                    if !t.is_object() && code.flags & flags::STRICT == 0 {
                        slow!();
                    }
                    reg!(d) = t;
                }

                Op::Add(d, a, b) => {
                    let (x, y) = (reg!(a), reg!(b));
                    reg!(d) = match (x.as_number(), y.as_number()) {
                        (Some(p), Some(q)) => Value::num(p + q),
                        _ => {
                            let str_num = match (x.as_str(), y.as_str(), x.as_number(), y.as_number()) {
                                (Some(s), _, _, Some(n)) => Some((s, n, true)),
                                (_, Some(s), Some(n), _) => Some((s, n, false)),
                                _ => None,
                            };
                            if let (Some(p), Some(q)) = (x.as_str(), y.as_str()) {
                                match self.heap.concat(p, q) {
                                    Some(s) if self.heap.bytes <= self.heap.limit => Value::str(s),
                                    _ => slow!(),
                                }
                            } else if let Some((s, n, left)) = str_num {
                                // Cadena y numero (`'n' + i`): el numero pasa a texto sin ToPrimitive.
                                let t = self.num_to_str(n);
                                reload!();
                                let Some(t) = t.as_str() else { slow!() };
                                let (p, q) = if left { (s, t) } else { (t, s) };
                                match self.heap.concat(p, q) {
                                    Some(r) if self.heap.bytes <= self.heap.limit => Value::str(r),
                                    _ => slow!(),
                                }
                            } else if let (Some(p), Some(q)) = (plain_num(x), plain_num(y)) {
                                // Numeros con booleanos, null o undefined (`s += a > b`).
                                Value::num(p + q)
                            } else {
                                call_rt!(self.add_slow(x, y))
                            }
                        }
                    };
                }
                Op::Sub(d, a, b) => arith!(d, a, b, BinOp::Sub, |x, y| x - y),
                Op::Mul(d, a, b) => arith!(d, a, b, BinOp::Mul, |x, y| x * y),
                Op::Div(d, a, b) => arith!(d, a, b, BinOp::Div, |x, y| x / y),
                Op::Mod(d, a, b) => arith!(d, a, b, BinOp::Mod, |x, y| canon(num_mod(x, y))),
                Op::Exp(d, a, b) => arith!(d, a, b, BinOp::Exp, |x, y| canon(num_pow(x, y))),
                Op::Shl(d, a, b) => int_op!(d, a, b, BinOp::Shl, |x, y| x.wrapping_shl(y as u32 & 31)),
                Op::Shr(d, a, b) => int_op!(d, a, b, BinOp::Shr, |x, y| x >> (y as u32 & 31)),
                Op::UShr(d, a, b) => int_op!(d, a, b, BinOp::UShr, |x, y| (x as u32) >> (y as u32 & 31)),
                Op::BitAnd(d, a, b) => int_op!(d, a, b, BinOp::BitAnd, |x, y| x & y),
                Op::BitOr(d, a, b) => int_op!(d, a, b, BinOp::BitOr, |x, y| x | y),
                Op::BitXor(d, a, b) => int_op!(d, a, b, BinOp::BitXor, |x, y| x ^ y),
                Op::Lt(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Lt, |x, y| x < y)),
                Op::Gt(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Gt, |x, y| x > y)),
                Op::Le(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Le, |x, y| x <= y)),
                Op::Ge(d, a, b) => reg!(d) = Value::boolean(rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                Op::Eq(d, a, b) | Op::Ne(d, a, b) => {
                    let (x, y) = (reg!(a), reg!(b));
                    let r = match (x.as_number(), y.as_number()) {
                        (Some(p), Some(q)) => p == q,
                        _ => call_rt!(self.loose_eq(x, y)),
                    };
                    reg!(d) = Value::boolean(r == matches!(op, Op::Eq(..)));
                }
                Op::SEq(d, a, b) => {
                    let r = seq!(a, b);
                    reg!(d) = Value::boolean(r);
                }
                Op::SNe(d, a, b) => {
                    let r = seq!(a, b);
                    reg!(d) = Value::boolean(!r);
                }
                Op::AddI(d, a, i) => {
                    let x = reg!(a);
                    reg!(d) = match x.as_number() {
                        Some(p) => Value::num(p + i as f64),
                        None => call_rt!(self.add_slow(x, Value::int(i as i32))),
                    };
                }
                Op::SubI(d, a, i) => arith_i!(d, a, i, BinOp::Sub, |x, y| x - y),
                Op::MulI(d, a, i) => arith_i!(d, a, i, BinOp::Mul, |x, y| x * y),
                Op::ModI(d, a, i) => {
                    // Lo habitual (`i % 3`): dividendo entero no negativo (con +0, no -0), un resto de
                    // enteros sin pasar por la conversion general. El signo es el del dividendo.
                    let v = reg!(a);
                    match v.as_number() {
                        Some(x) if i != 0 && x.is_sign_positive() && (x as i32) as f64 == x => {
                            reg!(d) = Value::int(x as i32 % i as i32);
                        }
                        _ => arith_i!(d, a, i, BinOp::Mod, |x, y| canon(num_mod(x, y))),
                    }
                }
                Op::AndI(d, a, i) => int_op_i!(d, a, i, BinOp::BitAnd, |x, y| x & y),
                Op::OrI(d, a, i) => int_op_i!(d, a, i, BinOp::BitOr, |x, y| x | y),
                Op::ShlI(d, a, i) => int_op_i!(d, a, i, BinOp::Shl, |x, y| x.wrapping_shl(y as u32 & 31)),
                Op::ShrI(d, a, i) => int_op_i!(d, a, i, BinOp::Shr, |x, y| x >> (y as u32 & 31)),
                Op::UShrI(d, a, i) => int_op_i!(d, a, i, BinOp::UShr, |x, y| (x as u32) >> (y as u32 & 31)),
                Op::Neg(d, a) => match reg!(a).as_number() {
                    Some(p) => reg!(d) = Value::num(-p),
                    None => slow!(),
                },
                Op::Plus(d, a) | Op::ToNumeric(d, a) => {
                    let x = reg!(a);
                    if !x.is_number() {
                        slow!();
                    }
                    reg!(d) = x;
                }
                Op::Not(d, a) => reg!(d) = Value::boolean(!self.heap.truthy(reg!(a))),
                Op::BitNot(d, a) => match reg!(a).as_number() {
                    Some(p) => reg!(d) = Value::int(!to_int32(p)),
                    None => slow!(),
                },
                Op::TypeOf(d, a) => reg!(d) = Value::str(sk(self.heap.typeof_key(reg!(a)))),
                Op::Inc(d, a) => match reg!(a).as_number() {
                    Some(p) => reg!(d) = Value::num(p + 1.0),
                    None => slow!(),
                },
                Op::Dec(d, a) => match reg!(a).as_number() {
                    Some(p) => reg!(d) = Value::num(p - 1.0),
                    None => slow!(),
                },
                Op::ToStr(d, a) => {
                    let x = reg!(a);
                    reg!(d) = if x.is_string() { x } else { call_rt!(self.to_string(x)) };
                }
                Op::ToKeyOf(d, a, o) => {
                    let x = reg!(a);
                    if reg!(o).is_nullish() || !(x.is_number() || x.is_string()) {
                        slow!();
                    }
                    reg!(d) = x;
                }
                Op::Concat(d, first, n) => {
                    safepoint!();
                    let mut acc = reg!(first);
                    for i in 1..n {
                        let (Some(x), Some(y)) = (acc.as_str(), reg!(first + i).as_str()) else { continue };
                        acc = match self.heap.concat(x, y) {
                            Some(s) if self.heap.bytes <= self.heap.limit => Value::str(s),
                            _ => slow!(),
                        };
                    }
                    reg!(d) = acc;
                }

                Op::Jump(t) => pc = t as usize,
                Op::Loop(t) => goto!(t),
                Op::JTrue(r, t) => {
                    if self.heap.truthy(reg!(r)) {
                        goto!(t);
                    }
                }
                Op::JFalse(r, t) => {
                    if !self.heap.truthy(reg!(r)) {
                        goto!(t);
                    }
                }
                Op::JNullish(r, t) => {
                    let v = reg!(r);
                    if v.is_nullish() || v.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::HTMLDDA != 0) {
                        pc = t as usize;
                    }
                }
                Op::JNotNullish(r, t) => {
                    if !reg!(r).is_nullish() {
                        pc = t as usize;
                    }
                }
                Op::JNotUndef(r, t) => {
                    if !reg!(r).is_undefined() {
                        pc = t as usize;
                    }
                }
                Op::JEmpty(r, t) => {
                    if reg!(r).is_empty() {
                        pc = t as usize;
                    }
                }
                Op::JLt(a, b) => jump_if!(rel!(a, b, BinOp::Lt, |x, y| x < y)),
                Op::JLe(a, b) => jump_if!(rel!(a, b, BinOp::Le, |x, y| x <= y)),
                Op::JGt(a, b) => jump_if!(rel!(a, b, BinOp::Gt, |x, y| x > y)),
                Op::JGe(a, b) => jump_if!(rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                Op::JNLt(a, b) => jump_if!(!rel!(a, b, BinOp::Lt, |x, y| x < y)),
                Op::JNLe(a, b) => jump_if!(!rel!(a, b, BinOp::Le, |x, y| x <= y)),
                Op::JNGt(a, b) => jump_if!(!rel!(a, b, BinOp::Gt, |x, y| x > y)),
                Op::JNGe(a, b) => jump_if!(!rel!(a, b, BinOp::Ge, |x, y| x >= y)),
                Op::JSEq(a, b) => jump_if!(seq!(a, b)),
                Op::JSNe(a, b) => jump_if!(!seq!(a, b)),
                Op::JEq(a, b) | Op::JNe(a, b) => {
                    let (x, y) = (reg!(a), reg!(b));
                    let r = match (x.as_number(), y.as_number()) {
                        (Some(p), Some(q)) => p == q,
                        _ => call_rt!(self.loose_eq(x, y)),
                    };
                    jump_if!(r == matches!(op, Op::JEq(..)));
                }
                Op::JLtI(a, i) => jump_if!(rel_i!(a, i, BinOp::Lt, |x, y| x < y)),
                Op::JLeI(a, i) => jump_if!(rel_i!(a, i, BinOp::Le, |x, y| x <= y)),
                Op::JGtI(a, i) => jump_if!(rel_i!(a, i, BinOp::Gt, |x, y| x > y)),
                Op::JGeI(a, i) => jump_if!(rel_i!(a, i, BinOp::Ge, |x, y| x >= y)),
                Op::JNLtI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Lt, |x, y| x < y)),
                Op::JNLeI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Le, |x, y| x <= y)),
                Op::JNGtI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Gt, |x, y| x > y)),
                Op::JNGeI(a, i) => jump_if!(!rel_i!(a, i, BinOp::Ge, |x, y| x >= y)),
                Op::JSEqI(a, i) => jump_if!(reg!(a).as_number() == Some(i as f64)),
                Op::JSNeI(a, i) => jump_if!(reg!(a).as_number() != Some(i as f64)),

                Op::GetField(d, o, k) => get_field!(d, reg!(o), k),
                Op::GetMethod(d, o, k) => {
                    let v = reg!(o);
                    reg!(d + 1) = v;
                    get_field!(d, v, k)
                }
                Op::GetLength(d, o, k) => {
                    let v = reg!(o);
                    if let Some(s) = v.as_str() {
                        reg!(d) = Value::number(self.heap.str_len(s) as f64);
                        continue;
                    }
                    if let Some(ob) = v.as_obj()
                        && let x = self.heap.obj(ob)
                        && matches!(x.kind, Kind::Array(_))
                    {
                        reg!(d) = Value::number(x.len as f64);
                        continue;
                    }
                    get_field!(d, v, k)
                }
                Op::SetField(o, k, s) => {
                    let (b, v) = (reg!(o), reg!(s));
                    if let Some(ob) = b.as_obj()
                        && let Some(ics) = code.ics.get()
                    {
                        if v.is_heap() {
                            self.heap.dirty(ob);
                        }
                        let epochs = &self.heap.epochs;
                        let x = &mut self.heap.objs.items[ob.0 as usize];
                        let p = &ics[k as usize];
                        let mut ic = p.0.get();
                        if ic.shape != x.shape || !ic.kind.writes() {
                            ic = p.1.get();
                        }
                        if ic.shape == x.shape {
                            match ic.kind {
                                IcKind::OwnRw => {
                                    x.slots[ic.slot as usize] = v;
                                    continue;
                                }
                                IcKind::Add
                                    if ic.epoch == epochs[ic.bucket as usize]
                                        && x.proto == ic.proto
                                        && x.flags & (oflags::EXTENSIBLE | oflags::WATCHED) == oflags::EXTENSIBLE =>
                                {
                                    x.shape = ShapeId(ic.slot);
                                    let grown = push_slot(&mut self.heap.pool, &mut x.slots, v);
                                    if grown != 0 {
                                        self.heap.charge(grown);
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                        }
                    }
                    call_rt!(self.set_key(b, k as usize, v, code));
                }
                Op::DefField(o, k, s) => {
                    let (Some(ob), v) = (reg!(o).as_obj(), reg!(s)) else { slow!() };
                    if let Some(ics) = code.ics.get() {
                        self.heap.dirty(ob);
                        let x = &mut self.heap.objs.items[ob.0 as usize];
                        let p = &ics[k as usize];
                        let mut ic = p.0.get();
                        if ic.shape != x.shape || ic.kind != IcKind::Def {
                            ic = p.1.get();
                        }
                        if ic.shape == x.shape && ic.kind == IcKind::Def && x.flags & (oflags::EXTENSIBLE | oflags::WATCHED) == oflags::EXTENSIBLE {
                            x.shape = ShapeId(ic.slot);
                            let grown = push_slot(&mut self.heap.pool, &mut x.slots, v);
                            if grown != 0 {
                                self.heap.charge(grown);
                            }
                            continue;
                        }
                    }
                    call_rt!(self.def_key(ob, k as usize, v, code));
                }
                Op::GetElem(d, o, k) => {
                    let (b, kv) = (reg!(o), reg!(k));
                    if let Some(i) = kv.as_index() {
                        let r = match b.v() {
                            V::Obj(ob) => self.heap.elem(ob, i as usize),
                            V::Str(s) => self.heap.char_at(s, i as usize),
                            _ => Value::EMPTY,
                        };
                        if !r.is_empty() {
                            reg!(d) = r;
                            continue;
                        }
                    }
                    reg!(d) = call_rt!(self.get_index_v(b, kv));
                }
                Op::SetElem(o, k, s) => {
                    let (b, kv, v) = (reg!(o), reg!(k), reg!(s));
                    if let (Some(ob), Some(i)) = (b.as_obj(), kv.as_index())
                        && self.heap.put_elem(ob, i as usize, v, self.grow_proto)
                    {
                        continue;
                    }
                    call_rt!(self.set_index_v(b, kv, v, code.flags & flags::STRICT != 0));
                }
                Op::GetPriv(d, o, k) => {
                    let (Some(ob), V::Sym(s)) = (reg!(o).as_obj(), reg!(k).v()) else { slow!() };
                    let shape = self.heap.obj(ob).shape;
                    let Some((slot, _)) = self.heap.lookup(shape, PropKey::Sym(s)) else { slow!() };
                    let v = self.heap.obj(ob).slots[slot as usize];
                    if v.is_internal() {
                        slow!();
                    }
                    reg!(d) = v;
                }
                Op::SetPriv(o, k, s) => {
                    let (Some(ob), V::Sym(key)) = (reg!(o).as_obj(), reg!(k).v()) else { slow!() };
                    let shape = self.heap.obj(ob).shape;
                    match self.heap.lookup(shape, PropKey::Sym(key)) {
                        Some((slot, a)) if a & (A_ACC | A_W) == A_W => self.heap.obj_mut(ob).slots[slot as usize] = reg!(s),
                        _ => slow!(),
                    }
                }
                Op::NewObj(d, n) => {
                    safepoint!();
                    let proto = Value::obj(self.protos[P::Object as usize]);
                    let slots = self.heap.values(n as usize);
                    reg!(d) = Value::obj(self.heap.alloc_obj(Object { proto: proto.into(), slots, flags: oflags::EXTENSIBLE, ..Object::default() }));
                }
                Op::NewArr(d, n) => {
                    safepoint!();
                    let a = self.new_array_for(n as usize);
                    reload!();
                    reg!(d) = Value::obj(a);
                }
                Op::ArrPush(a, s) => {
                    let (Some(arr), v) = (reg!(a).as_obj(), reg!(s)) else { slow!() };
                    if !self.heap.push_elem(arr, v) {
                        call_rt!(self.array_push(arr, v));
                    }
                }
                Op::Closure(d, i) => {
                    safepoint!();
                    let id = code.children()[i as usize];
                    let Some(child) = self.heap.codes.items.get(id.0 as usize).cloned().flatten() else { slow!() };
                    let captured: Upvals = child.upvals.iter().map(|u| if u.from_reg { reg!(u.idx) } else { data.upvals[u.idx as usize] }).collect();
                    let f = self.make_closure(id, child, captured);
                    reload!();
                    reg!(d) = Value::obj(f);
                }

                Op::Call(b, argc, d) | Op::CallU(b, argc, d) => {
                    if matches!(op, Op::CallU(..)) {
                        reg!(b + 1) = Value::UNDEFINED;
                    }
                    safepoint!();
                    tick!();
                    let (f, this) = (reg!(b), reg!(b + 1));
                    let args = base + b as usize + 2;
                    let Some(fo) = f.as_obj() else { slow!() };
                    match self.heap.obj(fo).kind {
                        Kind::Func(ref f) => {
                            sync!();
                            let dst = (base + d as usize) as u32;
                            let next = f.clone();
                            if self.push_simple::<false>(fo, &next.code, this, args, argc as usize, dst, Value::EMPTY) {
                                fi += 1;
                                self.callers.push(std::mem::replace(&mut data, next));
                                code = &data.code;
                                (base, pc) = (args, 0);
                                ops = &code.ops[..];
                                reload!();
                            } else {
                                drop(next);
                                tri!(self.push_frame(fo, this, args, argc as usize, Value::EMPTY, dst, 0));
                                enter!();
                            }
                        }
                        Kind::Native(nf, _) | Kind::NativeData(nf, _) if self.heap.obj(fo).realm == self.heap.realm => {
                            let a = Args { this, base: args as u32, argc: argc as u32, new_target: Value::EMPTY, callee: fo };
                            let r = call_rt!(self.run_native(nf, a));
                            reg!(d) = r;
                            self.tmp.truncate(tmp_base);
                        }
                        Kind::HostFn(i) if self.heap.obj(fo).realm == self.heap.realm => {
                            let r = call_rt!(self.call_host(i, fo, this, args, argc as usize, Value::EMPTY));
                            reg!(d) = r;
                        }
                        _ => slow!(),
                    }
                }
                Op::New(b, argc, d) => {
                    safepoint!();
                    let f = reg!(b);
                    let Some(fo) = f.as_obj() else { slow!() };
                    let x = self.heap.obj(fo);
                    let args = base + b as usize + 1;
                    match &x.kind {
                        Kind::Func(fd) if x.flags & oflags::CTOR != 0 => {
                            sync!();
                            let next = fd.clone();
                            // `this`: con el `prototype` en la ranura guardada para esta forma de
                            // constructor (lo habitual), sin salir del bucle.
                            let cached = if x.shape == self.ctor_proto.0 { x.slots.get(self.ctor_proto.1 as usize).copied() } else { None };
                            let this = if next.code.flags & flags::DERIVED != 0 {
                                Value::EMPTY
                            } else if let Some(p) = cached.filter(|p| p.is_object()) {
                                Value::obj(self.new_obj_proto(p, Kind::Plain))
                            } else {
                                tri!(self.construct_this(f))
                            };
                            let dst = (base + d as usize) as u32;
                            if self.push_simple_new(fo, &next.code, this, args, argc as usize, dst, f) {
                                fi += 1;
                                self.callers.push(std::mem::replace(&mut data, next));
                                code = &data.code;
                                (base, pc) = (args, 0);
                                ops = &code.ops[..];
                                reload!();
                            } else {
                                drop(next);
                                tri!(self.push_frame(fo, this, args, argc as usize, f, dst, F_CONSTRUCT));
                                enter!();
                            }
                        }
                        &(Kind::Native(nf, _) | Kind::NativeData(nf, _)) if x.flags & oflags::CTOR != 0 && x.realm == self.heap.realm => {
                            let a = Args { this: Value::UNDEFINED, base: args as u32, argc: argc as u32, new_target: f, callee: fo };
                            let r = call_rt!(self.run_native(nf, a));
                            reg!(d) = r;
                            self.tmp.truncate(tmp_base);
                        }
                        _ => slow!(),
                    }
                }
                Op::Ret(_) | Op::RetUndef => {
                    let mut v = if let Op::Ret(r) = op { reg!(r) } else { Value::UNDEFINED };
                    let f = &self.frames[fi];
                    // Las corrutinas y la vuelta a otro realm van por el camino general.
                    if f.co.is_some() || f.flags & F_REALM != 0 {
                        slow!();
                    }
                    if f.flags & F_CONSTRUCT != 0 && !v.is_object() {
                        v = f.this;
                    }
                    let dst = f.dst;
                    self.frames.pop();
                    if fi == stop {
                        // Aqui ya se han recuperado todos los datos guardados por este bucle.
                        self.stack.truncate(base);
                        return Exit::Done(v);
                    }
                    fi -= 1;
                    let f = &self.frames[fi];
                    base = f.base as usize;
                    pc = f.pc as usize;
                    match if self.callers.len() > callers { self.callers.pop() } else { None } {
                        Some(d) => data = d,
                        None => match self.heap.func(f.func) {
                            Some(d) => data = d.clone(),
                            None => break 'run Exit::Slow,
                        },
                    }
                    code = &data.code;
                    ops = &code.ops[..];
                    // La ventana del marco terminado pudo acabar antes que la del llamante.
                    self.stack.resize(base + code.nregs as usize, Value::UNDEFINED);
                    reload!();
                    if dst != NO_DST {
                        self.stack[dst as usize] = v;
                        reload!();
                    }
                }
                Op::InitFields(c, _) => {
                    // Sin campos ni metodos privados no hay nada que hacer.
                    let Some(co) = reg!(c).as_obj() else { slow!() };
                    match &self.heap.obj(co).kind {
                        Kind::Func(fd) if fd.class.get().is_none() => {}
                        _ => slow!(),
                    }
                }
                Op::IterNext(d, it) => {
                    let Op::Target(t) = ops[pc] else { slow!() };
                    let (i, next) = (reg!(it), reg!(it + 1));
                    match call_rt!(self.iter_step(i, next)) {
                        Some(v) => {
                            reg!(d) = v;
                            pc += 1;
                        }
                        None => pc = t as usize,
                    }
                }
                Op::ForInNext(d, s) => {
                    let st = reg!(s);
                    reg!(d) = call_rt!(self.for_in_next(st));
                }
                Op::ForInPrep(d, s) => {
                    let v = reg!(s);
                    reg!(d) = call_rt!(self.for_in_prep(v));
                }
                Op::JKindNe(r, k) => jump_if!(reg!(r) != Value::int(k as i32)),
                Op::NewTarget(d) => {
                    let nt = self.frames[fi].new_target;
                    reg!(d) = if nt.is_empty() { Value::UNDEFINED } else { nt };
                }
                Op::Home(d) => {
                    reg!(d) = match &self.heap.obj(self.frames[fi].func).kind {
                        Kind::Func(f) => f.home.get(),
                        _ => Value::UNDEFINED,
                    };
                }
                Op::SetHome(f, h) => self.heap.set_home(reg!(f), reg!(h)),
                Op::SuperBase(p) => {
                    let h = reg!(p);
                    reg!(p) = call_rt!(self.super_base(h)).map_or(Value::NULL, Value::obj);
                }
                Op::SuperCtor(d, f) => {
                    let Some(fo) = reg!(f).as_obj() else { slow!() };
                    reg!(d) = call_rt!(self.get_proto(fo));
                }
                Op::CheckCoercible(r) => {
                    if reg!(r).is_nullish() {
                        slow!();
                    }
                }
                Op::RetCtor(r) => {
                    // Solo el caso sin efecto: el constructor derivado sigue y devuelve `this`.
                    if !reg!(r).is_undefined() {
                        slow!();
                    }
                }
                Op::SetProto(o, s) => {
                    let v = reg!(s);
                    if let Some(ob) = reg!(o).as_obj()
                        && (v.is_object() || v.is_null())
                    {
                        call_rt!(self.set_proto(ob, v));
                    }
                }
                Op::DefProp(o, k, s) => {
                    let Op::Target(fl) = ops[pc] else { slow!() };
                    pc += 1;
                    let (ob, kv, v) = (reg!(o), reg!(k), reg!(s));
                    call_rt!(self.def_prop(ob, kv, v, fl));
                }
                Op::ArrSpread(a, s) => {
                    let (Some(arr), v) = (reg!(a).as_obj(), reg!(s)) else { slow!() };
                    call_rt!(self.spread_into(arr, v));
                }
                Op::CopyProps(o, s) => {
                    let (Some(dst), v) = (reg!(o).as_obj(), reg!(s)) else { slow!() };
                    call_rt!(self.copy_props(dst, v, &[]));
                }
                Op::GetIter(d, s) => {
                    let v = reg!(s);
                    let (it, next) = call_rt!(self.get_iterator(v));
                    reg!(d) = it;
                    reg!(d + 1) = next;
                }
                Op::IterStep(d, it) => {
                    let iter = reg!(it);
                    if iter.is_undefined() {
                        reg!(d) = Value::UNDEFINED;
                        continue;
                    }
                    let next = reg!(it + 1);
                    sync!();
                    let r = self.iter_step(iter, next);
                    reload!();
                    match r {
                        Ok(Some(v)) => reg!(d) = v,
                        Ok(None) => {
                            reg!(it) = Value::UNDEFINED;
                            reg!(d) = Value::UNDEFINED;
                        }
                        Err(e) => {
                            reg!(it) = Value::UNDEFINED;
                            break 'run Exit::Throw(e);
                        }
                    }
                }
                Op::IterClose(it) | Op::IterCloseThrow(it) => {
                    if !reg!(it).is_undefined() {
                        slow!();
                    }
                }
                Op::In(d, a, b) => {
                    let (kv, Some(o)) = (reg!(a), reg!(b).as_obj()) else { slow!() };
                    let key = call_rt!(self.to_key(kv));
                    reg!(d) = Value::boolean(call_rt!(self.has(o, key)));
                }
                Op::HasPriv(d, o, k) => {
                    let (Some(ob), V::Sym(s)) = (reg!(o).as_obj(), reg!(k).v()) else { slow!() };
                    if matches!(self.heap.obj(ob).kind, Kind::Namespace(_)) {
                        slow!();
                    }
                    let shape = self.heap.obj(ob).shape;
                    let r = self.heap.lookup(shape, PropKey::Sym(s)).is_some();
                    reload!();
                    reg!(d) = Value::boolean(r);
                }
                Op::InstanceOf(d, a, b) => {
                    let (v, t) = (reg!(a), reg!(b));
                    let fast = self.instance_of_fast(v, t);
                    reload!();
                    let r = match fast {
                        Some(r) => r,
                        None => call_rt!(self.instance_of(v, t)),
                    };
                    reg!(d) = Value::boolean(r);
                }
                Op::WithHas(d, o, k) => {
                    let Some(ob) = reg!(o).as_obj() else { slow!() };
                    let key = code.keys[k as usize];
                    let r = call_rt!(self.with_has(ob, key));
                    reg!(d) = Value::boolean(r);
                }
                Op::TypeofGlobal(d, k) => {
                    reg!(d) = call_rt!(self.global_key(k as usize, code, true));
                }
                _ => slow!(),
            }
        };
        self.frames[fi].pc = pc as u32;
        // Al salir a media pila (camino general, excepcion), los marcos siguen; sus datos se
        // vuelven a buscar al entrar de nuevo.
        self.callers.truncate(callers);
        exit
    }

    /// `instanceof` sin `Symbol.hasInstance` propio en la cadena del constructor ni objetos
    /// exoticos: None si hace falta el camino general.
    fn instance_of_fast(&mut self, v: Value, target: Value) -> Option<bool> {
        let t = target.as_obj()?;
        let fp = self.proto(P::Function);
        // El metodo de Function.prototype no es configurable ni modificable: basta con que
        // nadie antes en la cadena del constructor lo tape. Comprobado una vez, lo recuerda el
        // cache comun, que caduca si algun objeto de la cadena cambia.
        let (m, e) = self.heap.mega_get(t, sym::HAS_INSTANCE);
        if m.is_empty() || e.holder != fp {
            self.plain_has_instance(t, fp)?;
        }
        let ob = self.heap.obj(t);
        if ob.flags & oflags::CALLABLE == 0 || !matches!(ob.kind, Kind::Func(_) | Kind::Native(..) | Kind::NativeData(..) | Kind::HostFn(_)) {
            return None;
        }
        let shape = ob.shape;
        let Some(mut o) = v.as_obj() else { return Some(false) };
        let (slot, a) = self.heap.lookup(shape, atom::PROTOTYPE)?;
        if a & A_ACC != 0 {
            return None;
        }
        let p = self.heap.obj(t).slots[slot as usize];
        let po = p.as_obj()?;
        for _ in 0..1024 {
            let x = self.heap.obj(o);
            if matches!(x.kind, Kind::Proxy(..)) {
                return None;
            }
            match x.proto.as_obj() {
                None => return Some(false),
                Some(q) if q == po => return Some(true),
                Some(q) => o = q,
            }
        }
        None
    }

    /// La cadena de prototipos de `t` llega a `fp` sin ningun `Symbol.hasInstance` por medio
    /// ni objetos exoticos; lo anota en el cache comun. None si no es asi.
    #[inline(never)]
    fn plain_has_instance(&mut self, t: ObjId, fp: ObjId) -> Option<()> {
        let mut chain = [t; MAX_CHAIN];
        let mut cur = t;
        let mut n = 0;
        while cur != fp {
            let ob = self.heap.obj(cur);
            if n == MAX_CHAIN || !matches!(ob.kind, Kind::Func(_) | Kind::Native(..) | Kind::NativeData(..) | Kind::HostFn(_) | Kind::Plain) {
                return None;
            }
            let shape = ob.shape;
            let proto = ob.proto.as_obj()?;
            if self.heap.lookup(shape, sym::HAS_INSTANCE).is_some() {
                return None;
            }
            chain[n] = cur;
            cur = proto;
            n += 1;
        }
        let (slot, _) = self.heap.lookup(self.heap.obj(fp).shape, sym::HAS_INSTANCE)?;
        if n > 0 {
            let ob = self.heap.obj(t);
            let (shape, proto) = (ob.shape, ob.proto);
            self.heap.observe(shape);
            for &c in chain[1..n].iter().chain([&fp]) {
                self.heap.obj_mut(c).flags |= oflags::WATCHED;
            }
            let epoch = self.heap.epoch_of(sym::HAS_INSTANCE);
            self.heap.mega_put(Mega { shape, key: sym::HAS_INSTANCE, proto, holder: fp, slot, epoch, kind: IcKind::Proto });
        }
        Some(())
    }

    /// Deja la pila con la ventana exacta del marco superior.
    pub(crate) fn fit_stack(&mut self) {
        if let Some(f) = self.frames.last() {
            let n = self.heap.func(f.func).map_or(0, |d| d.code.nregs as usize);
            self.stack.resize(f.base as usize + n, Value::UNDEFINED);
        }
    }

    /// Retira los restos del marco `f`, ya desapilado, y entrega su resultado al llamante.
    pub(crate) fn finish_frame(&mut self, f: &Frame, v: Value, stop: usize) {
        self.stack.truncate(f.base as usize);
        if self.frames.len() > stop {
            self.fit_stack();
            if f.dst != NO_DST {
                self.stack[f.dst as usize] = v;
            }
        }
    }
}
