//! Juego de instrucciones (8 bytes por operacion, maquina de registros) y
//! unidad compilada, independiente del heap para poder cruzar hilos.

use crate::ast::DeclKind;
use crate::parser::EvalCtx;
use std::sync::Arc;

#[doc(hidden)] // interno de rsm-js
pub type R = u16;

/// Los destinos de salto son indices absolutos. Un salto condicional hacia atras cierra
/// un bucle y, como `Loop`, comprueba la interrupcion y el recolector. Las instrucciones marcadas con
/// `+T` llevan a continuacion un `Target`.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Op {
    Target(u32),
    /// Solo durante la compilacion: `FnOut::compact` la elimina.
    Nop,
    LoadUndef(R),
    LoadNull(R),
    LoadBool(R, bool),
    LoadEmpty(R),
    LoadInt(R, i32),
    LoadConst(R, u32),
    Move(R, R),
    /// El registro pasa a contener una celda con su valor actual.
    NewCell(R),
    /// Copia de la celda para la siguiente iteracion.
    CopyCell(R),
    GetCell(R, R),
    SetCell(R, R),
    GetUp(R, R),
    SetUp(R, R),
    /// Con comprobacion de inicializacion; el tercero es la clave con el nombre.
    GetCellChk(R, R, R),
    GetUpChk(R, R, R),
    /// Lanza si el registro esta sin inicializar.
    CheckInit(R, R),
    ThrowUninit(R),
    ThrowConst,
    /// destino, clave
    GetGlobal(R, R),
    TypeofGlobal(R, R),
    /// valor, clave
    SetGlobal(R, R),
    InitGlobal(R, u32),
    DelGlobal(R, u32),
    DeclareGlobals,
    DefGlobalFunc(R, u32),
    GlobalThis(R),
    Callee(R),
    NewTarget(R),
    Home(R),
    CoerceThis(R),
    /// Enlaza el objeto `arguments` del registro con las celdas de parametros.
    MapArgs(R),

    Add(R, R, R),
    Sub(R, R, R),
    Mul(R, R, R),
    Div(R, R, R),
    Mod(R, R, R),
    Exp(R, R, R),
    Shl(R, R, R),
    Shr(R, R, R),
    UShr(R, R, R),
    BitAnd(R, R, R),
    BitOr(R, R, R),
    BitXor(R, R, R),
    Lt(R, R, R),
    Gt(R, R, R),
    Le(R, R, R),
    Ge(R, R, R),
    Eq(R, R, R),
    Ne(R, R, R),
    SEq(R, R, R),
    SNe(R, R, R),
    In(R, R, R),
    InstanceOf(R, R, R),
    AddI(R, R, i16),
    SubI(R, R, i16),
    MulI(R, R, i16),
    ModI(R, R, i16),
    AndI(R, R, i16),
    OrI(R, R, i16),
    ShlI(R, R, i16),
    ShrI(R, R, i16),
    UShrI(R, R, i16),
    Neg(R, R),
    Plus(R, R),
    Not(R, R),
    BitNot(R, R),
    TypeOf(R, R),
    Inc(R, R),
    Dec(R, R),
    ToNumeric(R, R),
    ToStr(R, R),
    ToKey(R, R),
    /// destino, clave, objeto base: lanza antes si la base es nula.
    ToKeyOf(R, R, R),
    /// destino, primer registro, cantidad
    Concat(R, R, R),

    Jump(u32),
    /// Salto hacia atras con comprobacion de interrupcion.
    Loop(u32),
    JTrue(R, u32),
    JFalse(R, u32),
    JNullish(R, u32),
    JNotNullish(R, u32),
    JNotUndef(R, u32),
    JEmpty(R, u32),
    /// Salta si el entero del registro es distinto del inmediato. +T
    JKindNe(R, R),
    /// Comparaciones fusionadas con salto. +T
    JLt(R, R),
    JLe(R, R),
    JGt(R, R),
    JGe(R, R),
    JNLt(R, R),
    JNLe(R, R),
    JNGt(R, R),
    JNGe(R, R),
    JSEq(R, R),
    JSNe(R, R),
    JEq(R, R),
    JNe(R, R),
    /// Como las anteriores, con un entero inmediato a la derecha. +T
    JLtI(R, i16),
    JLeI(R, i16),
    JGtI(R, i16),
    JGeI(R, i16),
    JNLtI(R, i16),
    JNLeI(R, i16),
    JNGtI(R, i16),
    JNGeI(R, i16),
    JSEqI(R, i16),
    JSNeI(R, i16),

    /// destino, objeto, clave
    GetField(R, R, R),
    /// Lectura de `length`.
    GetLength(R, R, R),
    /// Lectura de metodo: deja la funcion en `d` y el objeto en `d + 1`.
    GetMethod(R, R, R),
    /// objeto, clave, valor
    SetField(R, R, R),
    GetElem(R, R, R),
    SetElem(R, R, R),
    /// destino, objeto, clave en registro
    Delete(R, R, R),
    GetPriv(R, R, R),
    SetPriv(R, R, R),
    HasPriv(R, R, R),
    /// Sustituye el objeto de origen del metodo por su prototipo.
    SuperBase(R),
    /// destino, clave en registro, par (objeto base, this)
    GetSuper(R, R, R),
    /// clave, valor, par (objeto base, this)
    SetSuper(R, R, R),
    /// objeto, clave, valor: propiedad propia enumerable.
    DefField(R, R, R),
    /// objeto, clave en registro, valor; +T con banderas DP_*.
    DefProp(R, R, R),
    SetProto(R, R),
    CopyProps(R, R),
    /// destino, origen, primera clave; +T cantidad
    ObjRest(R, R, R),
    /// destino, propiedades previstas
    NewObj(R, u16),
    NewArr(R, u32),
    ArrPush(R, R),
    ArrHole(R),
    ArrSpread(R, R),
    RegExp(R, u32),
    Template(R, u32),
    Closure(R, u32),
    SetHome(R, R),
    /// destino (constructor, prototipo), herencia (EMPTY si no hay), clave del nombre; +T funcion
    NewClass(R, R, R),
    SetFields(R, R),
    /// constructor, clave, funcion; +T banderas DP_*
    PrivMethod(R, R, R),
    /// constructor, this
    InitFields(R, R),
    NewPrivName(R, u32),

    /// base (funcion, this, argumentos...), cantidad, destino
    Call(R, R, R),
    /// Como Call, con `this` indefinido.
    CallU(R, R, R),
    /// Argumentos en un array en base+2.
    CallArr(R, R),
    New(R, R, R),
    NewArgs(R, R),
    /// destino, funcion activa
    SuperCtor(R, R),
    /// Como New, con new.target en base+1.
    SuperCall(R, R, R),
    SuperArr(R, R),
    /// Posible `eval` directo; +T indice de sitio
    CallEval(R, R, R),
    Ret(R),
    RetUndef,
    /// En constructores derivados: devuelve si es objeto; si es undefined continua.
    RetCtor(R),
    Throw(R),
    /// Referencia invalida u otro error fijo: indice en ERRORS.
    ThrowErr(u32),

    /// destino (iterador, next), origen
    GetIter(R, R),
    GetAsyncIter(R, R),
    /// destino, iterador; +T fin
    IterNext(R, R),
    /// Como IterNext, pero al terminar da undefined y anula el iterador.
    IterStep(R, R),
    IterRest(R, R),
    IterClose(R),
    /// Cierre durante una excepcion: ignora errores.
    IterCloseThrow(R),
    /// Llama a next() sin interpretar el resultado.
    IterCall(R, R),
    /// Interpreta el resultado en `d`; +T fin
    IterUnwrap(R, R),
    /// Llama a return(); EMPTY si no existe.
    IterCloseCall(R, R),
    CheckObj(R),
    /// Lanza TypeError si es null o undefined (desestructuracion).
    CheckCoercible(R),
    ForInPrep(R, R),
    /// Siguiente clave o EMPTY al terminar.
    ForInNext(R, R),
    /// Pila de recursos de un ambito con `using`.
    UsingOpen(R),
    /// pila, valor: `using` y `await using`.
    UsingAdd(R, R),
    UsingAddAsync(R, R),
    /// pila, tipo de salida (el error o valor va en el registro siguiente).
    UsingDispose(R, R),
    UsingBegin(R, R),
    /// destino (lo que hay que esperar, o EMPTY al terminar), pila.
    UsingNext(R, R),
    UsingFail(R, R),
    UsingEnd(R, R),

    GenStart,
    /// destino, valor; +T destino si se reanuda con next(); si no, continua como `return`.
    Yield(R, R),
    Await(R, R),
    /// Registros: iterador, next, recibido, modo, resultado; +T si no hay `return`.
    DelegateCall(R),
    /// +T fin
    DelegateCheck(R),
    /// Cede el resultado sin envolver y guarda recibido y modo.
    DelegateYield(R),

    /// destino, objeto del `with`, clave: comprueba que exista y no este oculta.
    WithHas(R, R, R),
    /// Lectura de una variable hallada en un `with`.
    WithGet(R, R, R),
    /// objeto, clave, valor
    WithSet(R, R, R),
    ToObject(R, R),
    ImportMeta(R),
    /// `import()`: destino, especificador y opciones.
    DynImport(R, R, R),
}

/// Marca de CallEval cuando los argumentos van en un array.
#[doc(hidden)] // interno de rsm-js
pub const EVAL_SPREAD: u16 = u16::MAX;

// Banderas de DefProp y PrivMethod.
#[doc(hidden)] // interno de rsm-js
pub const DP_ENUM: u32 = 1;
#[doc(hidden)] // interno de rsm-js
pub const DP_GET: u32 = 2;
#[doc(hidden)] // interno de rsm-js
pub const DP_SET: u32 = 4;
/// Nombra la funcion con la clave.
#[doc(hidden)] // interno de rsm-js
pub const DP_NAME: u32 = 8;
/// No escribible (metodos privados).
#[doc(hidden)] // interno de rsm-js
pub const DP_RO: u32 = 16;
/// Campo privado: error si ya existe.
#[doc(hidden)] // interno de rsm-js
pub const DP_PRIV: u32 = 32;

#[doc(hidden)] // interno de rsm-js
pub const ERRORS: &[(bool, &str)] = &[
    (true, "Super constructor may only be called once"),
    (true, "Unsupported reference to 'super'"),
    (false, "The iterator does not provide a 'throw' method"),
    (true, "Invalid left-hand side in assignment"),
];

#[doc(hidden)] // interno de rsm-js
pub mod flags {
    pub const STRICT: u16 = 1;
    pub const ARROW: u16 = 2;
    /// Sin [[Construct]].
    pub const NO_CTOR: u16 = 4;
    pub const CLASS: u16 = 8;
    pub const DERIVED: u16 = 16;
    pub const ASYNC: u16 = 32;
    pub const GEN: u16 = 64;
    pub const HAS_ARGS: u16 = 128;
    pub const HAS_REST: u16 = 256;
    /// Parametros no simples: `arguments` sin mapear.
    pub const NON_SIMPLE: u16 = 512;
    /// Aun sin compilar: solo se conoce lo necesario para crear sus closures.
    pub const LAZY: u16 = 1024;
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    pub reg: R,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct UpDesc {
    /// Desde un registro del padre (que contiene una celda) o desde sus capturas.
    pub from_reg: bool,
    pub idx: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum EnvKind {
    Var(DeclKind),
    With,
    EvalVars,
}

/// Variable visible desde un `eval` directo.
#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct EnvVar {
    pub name: Arc<[u16]>,
    pub kind: EnvKind,
    /// Dentro de la funcion que contiene el `eval`.
    pub near: bool,
    /// Una `var` del `eval` con este nombre es un error.
    pub conflict: bool,
    /// Necesita comprobar que este inicializada.
    pub chk: bool,
}

#[derive(Clone, Debug, Default)]
#[doc(hidden)] // interno de rsm-js
pub struct EvalEnv {
    pub vars: Vec<EnvVar>,
    pub ctx: EvalCtx,
    pub strict: bool,
}

#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct EvalSite {
    pub env: Arc<EvalEnv>,
    pub cells: Vec<UpDesc>,
}

#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Const {
    Str(Arc<[u16]>),
    Num(f64),
    /// Digitos hexadecimales.
    BigInt(Arc<[u16]>),
}

#[derive(Clone, Debug, Default)]
#[doc(hidden)] // interno de rsm-js
pub struct FnOut {
    pub ops: Vec<Op>,
    pub keys: Vec<u32>,
    pub handlers: Vec<Handler>,
    /// Pares (instruccion, posicion) en varints con diferencias.
    pub pos: Vec<u8>,
    pub nparams: u16,
    pub nregs: u16,
    pub length: u16,
    pub flags: u16,
    pub name: u32,
    /// Registro de `arguments` y del parametro resto.
    pub args_reg: R,
    pub rest_reg: R,
    pub upvals: Vec<UpDesc>,
    pub src: (u32, u32),
    /// Indices en la unidad de las funciones usadas por Closure/NewClass.
    pub children: Vec<u32>,
    pub evals: Vec<EvalSite>,
    /// (cocido, crudo)
    pub templates: Vec<Vec<(Option<u32>, u32)>>,
    pub lazy: Option<Box<LazyOut>>,
}

/// Lo que hace falta para compilar mas tarde una funcion aplazada.
#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct LazyOut {
    /// Variables externas en el orden de `upvals`: constante con el nombre, tipo y si hay
    /// que comprobar que esten inicializadas. Las demas son globales.
    pub vars: Box<[(u32, DeclKind, bool)]>,
    /// Posicion del fuente donde empieza la lectura.
    pub pos: u32,
    pub goal: crate::parser::LazyGoal,
}

impl FnOut {
    /// Retira las instrucciones `Nop` y reajusta saltos, manejadores y posiciones.
    pub fn compact(&mut self) {
        let mut map = Vec::with_capacity(self.ops.len() + 1);
        let mut n = 0u32;
        for op in &self.ops {
            map.push(n);
            n += !matches!(op, Op::Nop) as u32;
        }
        map.push(n);
        let to = |t: u32| map.get(t as usize).copied().unwrap_or(n);
        let mut payload = false;
        for op in &mut self.ops {
            match op {
                // El `Target` de estas instrucciones es un dato, no un destino.
                Op::Target(_) if payload => {}
                Op::Target(t) | Op::Jump(t) | Op::Loop(t) => *t = to(*t),
                Op::JTrue(_, t) | Op::JFalse(_, t) | Op::JNullish(_, t) | Op::JNotNullish(_, t) | Op::JNotUndef(_, t) | Op::JEmpty(_, t) => *t = to(*t),
                _ => {}
            }
            payload = matches!(op, Op::DefProp(..) | Op::PrivMethod(..) | Op::ObjRest(..) | Op::NewClass(..) | Op::CallEval(..));
        }
        self.ops.retain(|op| !matches!(op, Op::Nop));
        for h in &mut self.handlers {
            (h.start, h.end, h.target) = (to(h.start), to(h.end), to(h.target));
        }
        let old = std::mem::take(&mut self.pos);
        let (mut i, mut at, mut last) = (0, 0u32, 0u32);
        while i < old.len() {
            at += read_varint(&old, &mut i);
            let delta = read_varint(&old, &mut i);
            push_varint(&mut self.pos, to(at) - last);
            push_varint(&mut self.pos, delta);
            last = to(at);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum GlobalKind {
    Var,
    Func,
    Let,
    Const,
}

#[derive(Clone, Debug, Default)]
#[doc(hidden)] // interno de rsm-js
pub struct Unit {
    pub consts: Vec<Const>,
    pub funcs: Vec<FnOut>,
    pub globals: Vec<(u32, GlobalKind)>,
    pub module: Option<Box<ModuleOut>>,
}

/// Nombre tomado de otro modulo; `name` ausente es el espacio de nombres.
#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct EntryOut {
    pub request: u32,
    pub name: Option<u32>,
    /// Celda que recibe la importacion o constante con el nombre exportado.
    pub target: u32,
    pub pos: u32,
}

/// Tablas de enlazado de un modulo. Los textos son indices de constantes. La funcion
/// raiz recibe como capturas las celdas, en el orden de `cells`.
#[derive(Clone, Debug, Default)]
#[doc(hidden)] // interno de rsm-js
pub struct ModuleOut {
    /// Si la variable nace en zona muerta.
    pub cells: Vec<bool>,
    pub requests: Vec<(u32, Option<u32>, u32)>,
    pub imports: Vec<EntryOut>,
    pub indirect: Vec<EntryOut>,
    pub stars: Vec<u32>,
    /// (nombre exportado, celda)
    pub locals: Vec<(u32, u32)>,
    pub has_tla: bool,
    /// El ultimo hijo de la raiz instancia las funciones declaradas al enlazar.
    pub has_init: bool,
}

#[doc(hidden)] // interno de rsm-js
pub fn push_varint(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
#[doc(hidden)] // interno de rsm-js
pub fn read_varint(b: &[u8], i: &mut usize) -> u32 {
    let (mut n, mut s) = (0u32, 0);
    while let Some(&c) = b.get(*i) {
        *i += 1;
        n |= ((c & 127) as u32) << s;
        if c < 128 {
            break;
        }
        s = (s + 7) & 31;
    }
    n
}
/// Posicion en el fuente de la instruccion `pc`.
#[doc(hidden)] // interno de rsm-js
pub fn find_pos(table: &[u8], pc: u32) -> u32 {
    let (mut i, mut p, mut src, mut best) = (0, 0u32, 0i64, 0);
    while i < table.len() {
        p += read_varint(table, &mut i);
        let z = read_varint(table, &mut i);
        src += ((z >> 1) as i64) ^ -((z & 1) as i64);
        if p > pc {
            break;
        }
        best = src as u32;
    }
    best
}
