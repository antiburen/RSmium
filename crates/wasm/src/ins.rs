//! Codigo interno del interprete: instrucciones de registros sobre las ranuras del marco.
//!
//! Cada valor ocupa una ranura de 64 bits (los `v128`, dos). Los operandos se nombran por su ranura,
//! relativa a la base del marco (parametros, locales y temporales); los saltos llevan su destino ya
//! resuelto. Las instrucciones poco frecuentes reciben los operandos en ranuras consecutivas desde
//! `base` y sus datos extra en tablas aparte (`side`).

/// Unaria: `d = op(a)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct U {
    pub d: u32,
    pub a: u32,
}

/// Binaria: `d = op(a, b)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct B {
    pub d: u32,
    pub a: u32,
    pub b: u32,
}

/// Binaria con inmediato de 32 bits (extendido con signo en las de 64).
#[derive(Clone, Copy, Debug)]
pub(crate) struct I {
    pub d: u32,
    pub a: u32,
    pub imm: u32,
}

/// Acceso a la memoria 0 de 32 bits con desplazamiento: `d`/valor, direccion y desplazamiento.
#[derive(Clone, Copy, Debug)]
pub(crate) struct M {
    pub v: u32,
    pub a: u32,
    pub off: u32,
}

/// Carga i32 de la memoria 0 con direccion `b + (a << sh)` mas desplazamiento (suma y carga fundidas).
#[derive(Clone, Copy, Debug)]
pub(crate) struct LA {
    pub v: u16,
    pub a: u16,
    pub b: u16,
    pub sh: u8,
    pub off: u32,
}

// Instrucciones de 16 bytes: las fundidas no pueden crecer mas (cache del interprete).
const _: () = assert!(std::mem::size_of::<Ins>() <= 16);

#[derive(Clone, Copy, Debug)]
pub(crate) enum Ins {
    // ---------- control ----------
    Unreachable,
    /// Cabecera de bucle: gasta presupuesto (las instrucciones del cuerpo del bucle).
    Fuel(u32),
    Br(u32),
    /// Saltos de vuelta a un bucle (los pone `fuse_back_edges`): cobran `cost`, el presupuesto de
    /// la cabecera, y saltan detras de ella.
    BrFuel {
        t: u32,
        cost: u32,
    },
    BrIfFuel {
        c: u32,
        t: u32,
        cost: u32,
    },
    BrIfNotFuel {
        c: u32,
        t: u32,
        cost: u32,
    },
    BrCmpFuel {
        op: CmpOp,
        a: u16,
        b: u16,
        cost: u32,
        t: u32,
    },
    BrCmpIFuel {
        op: CmpOp,
        a: u16,
        imm: u32,
        t: u32,
        cost: u32,
    },
    /// Almacen de una constante en la memoria 0 de 32 bits (extendida con ceros hasta el ancho del
    /// almacen). Una variante por ancho: sin decidirlo al ejecutar.
    StoreI8 {
        a: u32,
        off: u32,
        imm: u32,
    },
    StoreI16 {
        a: u32,
        off: u32,
        imm: u32,
    },
    StoreI32 {
        a: u32,
        off: u32,
        imm: u32,
    },
    StoreI64 {
        a: u32,
        off: u32,
        imm: u32,
    },
    /// Copia 4 bytes de `a + oa` a `b + ob` (una carga de 32 bits cuyo valor solo lee el
    /// almacenamiento siguiente: `memcpy` por palabras, copias de campos). Atrapa como la carga y,
    /// si no, como el almacenamiento.
    MemCopy4 {
        a: u16,
        b: u16,
        oa: u32,
        ob: u32,
    },
    /// Lo mismo con 8 bytes.
    MemCopy8 {
        a: u16,
        b: u16,
        oa: u32,
        ob: u32,
    },
    /// `d = c != 0 ? a : b` con tres operandos (sin copiar `a` antes; el destino se puede redirigir).
    SelectR {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `d = (c != 0) != inv ? a : imm` (el otro valor, constante).
    SelectRI {
        d: u16,
        a: u16,
        c: u16,
        inv: bool,
        imm: u32,
    },
    /// Dos `BrCmp` seguidos al mismo destino: salta si se cumple cualquiera; si no, sigue detras del
    /// segundo.
    BrCmpOr {
        op1: CmpOp,
        op2: CmpOp,
        a1: u16,
        b1: u16,
        a2: u16,
        b2: u16,
        t: u32,
    },
    /// `d = a + b` y el `BrCmp` siguiente sobre `d`: salta si `d op c`; si no, sigue detras de el.
    I32AddBrCmp {
        op: CmpOp,
        d: u16,
        a: u16,
        b: u16,
        c: u16,
        t: u32,
    },
    /// `d = a + imm` y salto a `t` (cobrando `cost`, cero si no vuelve a un bucle).
    I32AddIBr {
        d: u16,
        a: u16,
        cost: u16,
        imm: u32,
        t: u32,
    },
    /// Dos `I32AddIBr` encadenados (el primero salta al segundo): `d1 += imm1`, `d2 += imm2`, cobra
    /// `cost` (el del segundo) y salta a `t`.
    I32AddI2Br {
        d1: u16,
        imm1: i16,
        d2: u16,
        imm2: i16,
        cost: u16,
        t: u32,
    },
    /// `d += imm` y el `BrCmp` siguiente sobre `d` (y `c`): salta a `t` cobrando `cost` si `d op c`;
    /// si no, sigue detras de el.
    I32AddIBrCmp {
        op: CmpOp,
        d: u16,
        imm: i16,
        c: u16,
        cost: u16,
        t: u32,
    },
    /// Almacenamiento de 32 bits de `v` en `d` (sin desplazamiento) y el `I32AddIBrCmp` siguiente
    /// sobre `d`: el bucle de `memset` y de rellenos por palabras. Si no salta, sigue detras de las
    /// dos instrucciones que sustituye (que se quedan para los saltos que llegan a ellas). El paso
    /// cabe en 8 bits para que la instruccion quepa en 16 bytes.
    I32StoreAddIBrCmp {
        op: CmpOp,
        v: u16,
        d: u16,
        imm: i8,
        c: u16,
        cost: u16,
        t: u32,
    },
    /// Como `I32AddIBrCmp` comparando con la constante `k`.
    I32AddIBrCmpI {
        op: CmpOp,
        d: u16,
        imm: i16,
        cost: u16,
        k: u32,
        t: u32,
    },
    /// Carga de 16 bits con el indice leido de una tabla de i32: `i2 = mem32[(i << sh1) + imm]` y
    /// `v = mem16[b + (i2 << sh2)]` (con signo o sin el).
    I32Load16SIdx {
        v: u16,
        i: u16,
        b: u16,
        sh1: u8,
        sh2: u8,
        imm: u32,
    },
    I32Load16UIdx {
        v: u16,
        i: u16,
        b: u16,
        sh1: u8,
        sh2: u8,
        imm: u32,
    },
    /// Salta a `t` si el i32 de la memoria 0 en `a + off` no es cero (`BrLoadZ`: si es cero). La
    /// carga y el `br_if` sobre su resultado, que nadie mas usa.
    BrLoadNz {
        a: u32,
        off: u32,
        t: u32,
    },
    BrLoadZ {
        a: u32,
        off: u32,
        t: u32,
    },
    /// `v` = i32 de la memoria 0 en `a + off` y salto a `t` si no es cero (`LoadBrZ`: si es cero).
    /// La carga y el `br_if` siguiente sobre el valor, que se queda en `v`; la instruccion de detras
    /// (el `br_if` suelto) sigue ahi para los saltos que lleguen a ella y esta se la salta.
    LoadBrNz {
        v: u16,
        a: u16,
        off: u32,
        t: u32,
    },
    LoadBrZ {
        v: u16,
        a: u16,
        off: u32,
        t: u32,
    },
    /// `d = a + b + c` (dos sumas encadenadas).
    I32Add3 {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `d = a * b + c` en `f32`. Cada operacion redondea por separado, como sin fundir (no es
    /// `fma`): solo se ahorra el despacho del producto.
    F32MulAdd {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `d = a * b - c` en `f32`.
    F32MulSub {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `d = c - a * b` en `f32`.
    F32SubMul {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `d = a * b + c * e` en `f32` (productos escalares).
    F32Mul2Add {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
        e: u16,
    },
    /// `d = a * b - c * e` en `f32` (productos vectoriales, determinantes).
    F32Mul2Sub {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
        e: u16,
    },
    /// Las tres de un producto en `f64` (las de dos productos, solo en `f32`).
    F64MulAdd {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    F64MulSub {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    F64SubMul {
        d: u16,
        a: u16,
        b: u16,
        c: u16,
    },
    /// `c = a` y `d = a + imm` (copia y post-incremento).
    I32CopyAddI {
        c: u16,
        d: u16,
        a: u16,
        imm: u32,
    },
    /// `d = !a & b`.
    I32AndNot(B),
    /// `d = imm << a` (desplazamiento de una constante).
    I32ShlRI(I),
    /// `s = a >> 31` (con signo) y `d = (a + s) ^ s`: el valor absoluto con su signo aparte.
    I32AbsSign {
        d: u16,
        s: u16,
        a: u16,
    },
    BrIf {
        c: u32,
        t: u32,
    },
    BrIfNot {
        c: u32,
        t: u32,
    },
    /// Le siguen `n + 1` instrucciones `Br` (la ultima, la de por defecto).
    BrTable {
        i: u32,
        n: u32,
    },
    /// Comparacion i32 y salto fundidos: salta si `a op b`.
    BrCmp {
        op: CmpOp,
        a: u32,
        b: u32,
        t: u32,
    },
    BrCmpI {
        op: CmpOp,
        a: u32,
        imm: u32,
        t: u32,
    },
    Return,
    Call {
        f: u32,
        base: u32,
    },
    ReturnCall {
        f: u32,
        base: u32,
    },
    CallIndirect {
        base: u32,
        side: u32,
    },
    ReturnCallIndirect {
        base: u32,
        side: u32,
    },
    CallRef {
        base: u32,
        side: u32,
    },
    ReturnCallRef {
        base: u32,
        side: u32,
    },
    Throw {
        tag: u32,
        base: u32,
    },
    ThrowRef {
        a: u32,
    },
    // ---------- datos ----------
    Copy {
        d: u32,
        s: u32,
    },
    Copy2 {
        d: u32,
        s: u32,
    },
    Const {
        d: u32,
        v: u64,
    },
    /// `d = c != 0 ? d : b`.
    Select {
        d: u32,
        b: u32,
        c: u32,
    },
    Select2 {
        d: u32,
        b: u32,
        c: u32,
    },
    GlobalGet {
        d: u32,
        g: u32,
    },
    GlobalSet {
        s: u32,
        g: u32,
    },
    GlobalGet2 {
        d: u32,
        g: u32,
    },
    GlobalSet2 {
        s: u32,
        g: u32,
    },
    // ---------- memoria 0 (32 bits) ----------
    I32Load(M),
    I32LoadAdd(LA),
    I32Load8UAdd(LA),
    I32Load8SAdd(LA),
    I32Load16SAdd(LA),
    I32Load16UAdd(LA),
    F32LoadAdd(LA),
    /// Como las de arriba, pero `off` se suma en 32 bits con la direccion (`p + q + C` de wasm, que
    /// da la vuelta) y no hay desplazamiento de la instruccion de carga.
    I32LoadAddI(LA),
    I32Load8SAddI(LA),
    I32Load8UAddI(LA),
    I32Load16SAddI(LA),
    I32Load16UAddI(LA),
    /// `d = (a - b) << sh` (la resta solo la lee el desplazamiento).
    I32SubShlI {
        d: u32,
        a: u32,
        b: u32,
        sh: u8,
    },
    /// `c = p op q` y `d = c != 0 ? a : b`: una comparacion i32 y el `select` que lee su resultado
    /// justo despues (en una temporal o en una local, que tambien se escribe).
    CmpSelR {
        op: CmpOp,
        c: u16,
        p: u16,
        q: u16,
        d: u16,
        a: u16,
        b: u16,
    },
    /// `d = b + (a << sh)` (indexado de arrays fundido).
    I32ShlAdd {
        d: u32,
        a: u32,
        b: u32,
        sh: u8,
    },
    /// `d = (a << sh) + imm` (indexado de un array de direccion fija).
    I32ShlAddI {
        d: u32,
        a: u32,
        sh: u8,
        imm: u32,
    },
    /// Carga i32 de la memoria 0 en `((a << sh) + imm) + off` (la suma da la vuelta en 32 bits
    /// antes del desplazamiento); una variante por carga (`i32.load`, `load8_s/u`, `load16_s/u`).
    LoadShl32 {
        sh: u8,
        v: u16,
        a: u16,
        imm: u32,
        off: u32,
    },
    LoadShl8S {
        sh: u8,
        v: u16,
        a: u16,
        imm: u32,
        off: u32,
    },
    LoadShl8U {
        sh: u8,
        v: u16,
        a: u16,
        imm: u32,
        off: u32,
    },
    LoadShl16S {
        sh: u8,
        v: u16,
        a: u16,
        imm: u32,
        off: u32,
    },
    LoadShl16U {
        sh: u8,
        v: u16,
        a: u16,
        imm: u32,
        off: u32,
    },
    I64Load(M),
    F32Load(M),
    F64Load(M),
    I32Load8S(M),
    I32Load8U(M),
    I32Load16S(M),
    I32Load16U(M),
    I64Load8S(M),
    I64Load8U(M),
    I64Load16S(M),
    I64Load16U(M),
    I64Load32S(M),
    I64Load32U(M),
    I32Store(M),
    I64Store(M),
    F32Store(M),
    F64Store(M),
    I32Store8(M),
    I32Store16(M),
    I64Store8(M),
    I64Store16(M),
    I64Store32(M),
    /// Acceso general (otra memoria, memory64, desplazamiento grande, cargas SIMD especiales):
    /// `k` es el opcode escalar o `0x100 + subopcode` SIMD; datos en `side`.
    MemOp {
        k: u16,
        v: u32,
        a: u32,
        side: u32,
    },
    /// Operaciones de memoria, tablas y segmentos con operandos desde `base` (ver `Cold`).
    Cold {
        op: Cold,
        base: u32,
        x: u32,
        y: u32,
    },
    // ---------- referencias ----------
    RefFunc {
        d: u32,
        f: u32,
    },
    RefAsNonNull {
        a: u32,
    },
    BrOnNull {
        a: u32,
        t: u32,
    },
    /// `d = a` es del tipo de `side` (0/1).
    RefTest {
        d: u32,
        a: u32,
        side: u32,
    },
    /// Trampa si `a` no es del tipo de `side`.
    RefCast {
        a: u32,
        side: u32,
    },
    BrOnNonNull {
        a: u32,
        t: u32,
    },
    // ---------- SIMD ----------
    /// Operacion de GC con operandos desde `base` (`x`, `y`: tipo, campo, segmento, cuenta...).
    Gc {
        op: crate::gc::GcOp,
        base: u32,
        x: u32,
        y: u32,
    },
    /// Subopcode de 0xfd; operandos desde `base` (v128 en dos ranuras), resultado en `base`.
    Simd {
        op: u16,
        base: u32,
        imm: u32,
    },
    /// Subopcode de 0xfd sin memoria con sus operandos donde esten (`a`, `b`, `c`: un v128 ocupa dos
    /// ranuras, un escalar una) y el resultado en `d`; `imm`, el carril o la constante (`consts`).
    V {
        op: u16,
        d: u16,
        a: u16,
        b: u16,
        c: u16,
        imm: u32,
    },
    /// `v128.load` y `v128.store` de la memoria 0 de 32 bits.
    V128Load(M),
    V128Store(M),
    // ---------- numericas ----------
    I32Eqz(U),
    I32Eq(B),
    I32Ne(B),
    I32LtS(B),
    I32LtU(B),
    I32GtS(B),
    I32GtU(B),
    I32LeS(B),
    I32LeU(B),
    I32GeS(B),
    I32GeU(B),
    I64Eqz(U),
    I64Eq(B),
    I64Ne(B),
    I64LtS(B),
    I64LtU(B),
    I64GtS(B),
    I64GtU(B),
    I64LeS(B),
    I64LeU(B),
    I64GeS(B),
    I64GeU(B),
    F32Eq(B),
    F32Ne(B),
    F32Lt(B),
    F32Gt(B),
    F32Le(B),
    F32Ge(B),
    F64Eq(B),
    F64Ne(B),
    F64Lt(B),
    F64Gt(B),
    F64Le(B),
    F64Ge(B),
    I32Clz(U),
    I32Ctz(U),
    I32Popcnt(U),
    I32Add(B),
    I32Sub(B),
    I32Mul(B),
    I32DivS(B),
    I32DivU(B),
    I32RemS(B),
    I32RemU(B),
    I32And(B),
    I32Or(B),
    I32Xor(B),
    I32Shl(B),
    I32ShrS(B),
    I32ShrU(B),
    I32Rotl(B),
    I32Rotr(B),
    I64Clz(U),
    I64Ctz(U),
    I64Popcnt(U),
    I64Add(B),
    I64Sub(B),
    I64Mul(B),
    I64DivS(B),
    I64DivU(B),
    I64RemS(B),
    I64RemU(B),
    I64And(B),
    I64Or(B),
    I64Xor(B),
    I64Shl(B),
    I64ShrS(B),
    I64ShrU(B),
    I64Rotl(B),
    I64Rotr(B),
    F32Abs(U),
    F32Neg(U),
    F32Add(B),
    F32Sub(B),
    F32Mul(B),
    F32Div(B),
    F32Min(B),
    F32Max(B),
    F32Copysign(B),
    F64Abs(U),
    F64Neg(U),
    F64Add(B),
    F64Sub(B),
    F64Mul(B),
    F64Div(B),
    F64Min(B),
    F64Max(B),
    F64Copysign(B),
    I32WrapI64(U),
    I64ExtendI32S(U),
    I64ExtendI32U(U),
    F32ConvertI32S(U),
    F64ConvertI32S(U),
    /// Reinterpretaciones: las ranuras guardan bits, basta con copiar (o truncar a 32).
    Reinterpret32(U),
    I32Extend8S(U),
    I32Extend16S(U),
    /// Redondeos, raices, conversiones y extensiones poco frecuentes (en una sola variante, que
    /// deja sitio a las fundidas): `k` indexa la tabla de `exec::conv`.
    Conv {
        k: u8,
        d: u32,
        a: u32,
    },
    /// Truncados de flotante a entero (poco frecuentes, en una sola variante): `k` 0-7 los que
    /// atrapan (`i32.trunc_f32_s` .. `i64.trunc_f64_u`), 8-15 los saturados en el mismo orden.
    Trunc {
        k: u8,
        d: u32,
        a: u32,
    },
    // ---------- con inmediato ----------
    I32AddI(I),
    I32MulI(I),
    /// `d = imm - a`.
    I32RSubI(I),
    /// Division y resto por una constante que no puede atrapar (distinta de 0, y de -1 con signo).
    I32DivSI(I),
    I32DivUI(I),
    I32RemSI(I),
    I32RemUI(I),
    I32AndI(I),
    I32OrI(I),
    I32XorI(I),
    I32ShlI(I),
    I32ShrSI(I),
    I32ShrUI(I),
    I32EqI(I),
    I32NeI(I),
    I32LtSI(I),
    I32LtUI(I),
    I32GtSI(I),
    I32GtUI(I),
    I32LeSI(I),
    I32LeUI(I),
    I32GeSI(I),
    I32GeUI(I),
    I64AddI(I),
    I64AndI(I),
    I64OrI(I),
    I64XorI(I),
    I64ShlI(I),
    I64ShrSI(I),
    I64ShrUI(I),
    I64EqI(I),
    I64NeI(I),
    I64LtSI(I),
    I64LtUI(I),
    I64GtSI(I),
    I64GtUI(I),
}

/// Comparacion entera de 32 bits de un salto fundido. El valor de cada una es su tabla de verdad:
/// el bit `2 * menor + igual` (0 mayor, 1 igual, 2 menor) y el bit 4 si es con signo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CmpOp {
    Eq = 0b0_0010,
    Ne = 0b0_0101,
    LtS = 0b1_0100,
    LtU = 0b0_0100,
    GtS = 0b1_0001,
    GtU = 0b0_0001,
    LeS = 0b1_0110,
    LeU = 0b0_0110,
    GeS = 0b1_0011,
    GeU = 0b0_0011,
}

impl CmpOp {
    /// La misma comparacion con los operandos cambiados de lado.
    pub(crate) fn swap(self) -> CmpOp {
        use CmpOp::*;
        match self {
            Eq => Eq,
            Ne => Ne,
            LtS => GtS,
            LtU => GtU,
            GtS => LtS,
            GtU => LtU,
            LeS => GeS,
            LeU => GeU,
            GeS => LeS,
            GeU => LeU,
        }
    }

    pub(crate) fn negate(self) -> CmpOp {
        use CmpOp::*;
        match self {
            Eq => Ne,
            Ne => Eq,
            LtS => GeS,
            LtU => GeU,
            GtS => LeS,
            GtU => LeU,
            LeS => GtS,
            LeU => GtU,
            GeS => LtS,
            GeU => LtU,
        }
    }

    /// Sin saltos: el interprete ya paga uno por instruccion y un `match` aqui seria otro salto
    /// indirecto. Las con signo se pasan a sin signo invirtiendo el bit alto y el resultado sale de
    /// la tabla de verdad que es el propio valor de la comparacion.
    #[inline(always)]
    pub(crate) fn eval(self, a: u32, b: u32) -> bool {
        let op = self as u32;
        let flip = (op & 0b1_0000) << 27;
        let (a, b) = (a ^ flip, b ^ flip);
        let k = (((a < b) as u32) << 1) | (a == b) as u32;
        (op >> k) & 1 != 0
    }
}

/// Operaciones poco frecuentes; operandos en ranuras consecutivas desde `base`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cold {
    /// `x` = memoria. Resultado en `base`.
    MemorySize,
    MemoryGrow,
    MemoryFill,
    /// `x` = destino, `y` = origen.
    MemoryCopy,
    /// `x` = segmento de datos, `y` = memoria.
    MemoryInit,
    DataDrop,
    /// `x` = tabla.
    TableGet,
    TableSet,
    TableSize,
    TableGrow,
    TableFill,
    /// `x` = destino, `y` = origen.
    TableCopy,
    /// `x` = segmento, `y` = tabla.
    TableInit,
    ElemDrop,
    AtomicFence,
}

/// `Ins::MemOp` con `k` desde aqui: atomica `k - ATOMIC_K` (subopcode de 0xfe).
pub(crate) const ATOMIC_K: u16 = 0x200;

impl Ins {
    /// Cambia la ranura de destino; `false` si esta instruccion no lo admite.
    pub(crate) fn retarget(&mut self, d: u32) -> bool {
        if let Ins::I32LoadAdd(x)
        | Ins::I32Load8UAdd(x)
        | Ins::I32Load8SAdd(x)
        | Ins::I32Load16SAdd(x)
        | Ins::I32Load16UAdd(x)
        | Ins::F32LoadAdd(x)
        | Ins::I32LoadAddI(x)
        | Ins::I32Load8SAddI(x)
        | Ins::I32Load8UAddI(x)
        | Ins::I32Load16SAddI(x)
        | Ins::I32Load16UAddI(x) = self
        {
            return match u16::try_from(d) {
                Ok(v) => {
                    x.v = v;
                    true
                }
                Err(_) => false,
            };
        }
        if let Ins::SelectR { d: v, .. }
        | Ins::SelectRI { d: v, .. }
        | Ins::LoadShl32 { v, .. }
        | Ins::LoadShl8S { v, .. }
        | Ins::LoadShl8U { v, .. }
        | Ins::LoadShl16S { v, .. }
        | Ins::LoadShl16U { v, .. }
        | Ins::I32Load16SIdx { v, .. }
        | Ins::I32Load16UIdx { v, .. }
        | Ins::I32Add3 { d: v, .. }
        | Ins::CmpSelR { d: v, .. }
        | Ins::F32MulAdd { d: v, .. }
        | Ins::F32MulSub { d: v, .. }
        | Ins::F32SubMul { d: v, .. }
        | Ins::F32Mul2Add { d: v, .. }
        | Ins::F32Mul2Sub { d: v, .. }
        | Ins::F64MulAdd { d: v, .. }
        | Ins::F64MulSub { d: v, .. }
        | Ins::F64SubMul { d: v, .. }
        | Ins::I32AbsSign { d: v, .. }
        | Ins::I32CopyAddI { d: v, .. }
        | Ins::V { d: v, .. } = self
        {
            return match u16::try_from(d) {
                Ok(d) => {
                    *v = d;
                    true
                }
                Err(_) => false,
            };
        }
        match self.dst_mut() {
            Some(x) => {
                *x = d;
                true
            }
            None => false,
        }
    }

    /// Escribe alguna ranura ademas de su destino (no se puede mover detras de las copias que leen
    /// la local antes de un `local.set`).
    pub(crate) fn writes_more(&self) -> bool {
        matches!(self, Ins::I32AbsSign { .. } | Ins::I32CopyAddI { .. } | Ins::CmpSelR { .. })
    }

    /// Ranura de destino que se puede redirigir (para fundir el `local.set` siguiente).
    pub(crate) fn dst_mut(&mut self) -> Option<&mut u32> {
        use Ins::*;
        match self {
            Copy { d, .. } | Const { d, .. } | GlobalGet { d, .. } | RefFunc { d, .. } => Some(d),
            I32LoadAdd(x) | I32Load8UAdd(x) | I32Load8SAdd(x) | I32Load16SAdd(x) | I32Load16UAdd(x) => {
                let _ = x;
                None
            }
            I32ShlAdd { d, .. } | I32ShlAddI { d, .. } | I32SubShlI { d, .. } => Some(d),
            I32Load(m) | I64Load(m) | F32Load(m) | F64Load(m) | I32Load8S(m) | I32Load8U(m) | I32Load16S(m) | I32Load16U(m) | I64Load8S(m) | I64Load8U(m)
            | I64Load16S(m) | I64Load16U(m) | I64Load32S(m) | I64Load32U(m) | V128Load(m) => Some(&mut m.v),
            I32Eqz(u) | I64Eqz(u) | I32Clz(u) | I32Ctz(u) | I32Popcnt(u) | I64Clz(u) | I64Ctz(u) | I64Popcnt(u) | F32Abs(u) | F32Neg(u) | F64Abs(u)
            | F64Neg(u) | I32WrapI64(u) | I64ExtendI32S(u) | I64ExtendI32U(u) | F32ConvertI32S(u) | F64ConvertI32S(u) | Reinterpret32(u) | I32Extend8S(u)
            | I32Extend16S(u) => Some(&mut u.d),
            Trunc { d, .. } | Conv { d, .. } => Some(d),
            I32Eq(b) | I32Ne(b) | I32LtS(b) | I32LtU(b) | I32GtS(b) | I32GtU(b) | I32LeS(b) | I32LeU(b) | I32GeS(b) | I32GeU(b) | I64Eq(b) | I64Ne(b)
            | I64LtS(b) | I64LtU(b) | I64GtS(b) | I64GtU(b) | I64LeS(b) | I64LeU(b) | I64GeS(b) | I64GeU(b) | F32Eq(b) | F32Ne(b) | F32Lt(b) | F32Gt(b)
            | F32Le(b) | F32Ge(b) | F64Eq(b) | F64Ne(b) | F64Lt(b) | F64Gt(b) | F64Le(b) | F64Ge(b) | I32Add(b) | I32Sub(b) | I32Mul(b) | I32DivS(b)
            | I32DivU(b) | I32RemS(b) | I32RemU(b) | I32And(b) | I32Or(b) | I32Xor(b) | I32Shl(b) | I32ShrS(b) | I32ShrU(b) | I32Rotl(b) | I32Rotr(b)
            | I64Add(b) | I64Sub(b) | I64Mul(b) | I64DivS(b) | I64DivU(b) | I64RemS(b) | I64RemU(b) | I64And(b) | I64Or(b) | I64Xor(b) | I64Shl(b)
            | I64ShrS(b) | I64ShrU(b) | I64Rotl(b) | I64Rotr(b) | F32Add(b) | F32Sub(b) | F32Mul(b) | F32Div(b) | F32Min(b) | F32Max(b) | F32Copysign(b)
            | F64Add(b) | F64Sub(b) | F64Mul(b) | F64Div(b) | F64Min(b) | F64Max(b) | F64Copysign(b) | I32AndNot(b) => Some(&mut b.d),
            I32AddI(i) | I32MulI(i) | I32RSubI(i) | I32DivSI(i) | I32DivUI(i) | I32RemSI(i) | I32RemUI(i) | I32AndI(i) | I32OrI(i) | I32XorI(i)
            | I32ShlI(i) | I32ShrSI(i) | I32ShrUI(i) | I32EqI(i) | I32NeI(i) | I32LtSI(i) | I32LtUI(i) | I32GtSI(i) | I32GtUI(i) | I32LeSI(i) | I32LeUI(i)
            | I32GeSI(i) | I32GeUI(i) | I64AddI(i) | I64AndI(i) | I64OrI(i) | I64XorI(i) | I64ShlI(i) | I64ShrSI(i) | I64ShrUI(i) | I64EqI(i) | I64NeI(i)
            | I64LtSI(i) | I64LtUI(i) | I64GtSI(i) | I64GtUI(i) | I32ShlRI(i) => Some(&mut i.d),
            _ => None,
        }
    }
}

/// Instruccion para una numerica simple (`Op::Num` de un byte o `0xfc 0..7`).
pub(crate) fn unary(code: u16, d: u32, a: u32) -> Option<Ins> {
    use Ins::*;
    let u = U { d, a };
    Some(match code {
        0x45 => I32Eqz(u),
        0x50 => I64Eqz(u),
        0x67 => I32Clz(u),
        0x68 => I32Ctz(u),
        0x69 => I32Popcnt(u),
        0x79 => I64Clz(u),
        0x7a => I64Ctz(u),
        0x7b => I64Popcnt(u),
        0x8b => F32Abs(u),
        0x8c => F32Neg(u),
        0x8d => Conv { k: 0, d, a },
        0x8e => Conv { k: 1, d, a },
        0x8f => Conv { k: 2, d, a },
        0x90 => Conv { k: 3, d, a },
        0x91 => Conv { k: 4, d, a },
        0x99 => F64Abs(u),
        0x9a => F64Neg(u),
        0x9b => Conv { k: 5, d, a },
        0x9c => Conv { k: 6, d, a },
        0x9d => Conv { k: 7, d, a },
        0x9e => Conv { k: 8, d, a },
        0x9f => Conv { k: 9, d, a },
        0xa7 => I32WrapI64(u),
        0xa8 => Trunc { k: 0, d, a },
        0xa9 => Trunc { k: 1, d, a },
        0xaa => Trunc { k: 2, d, a },
        0xab => Trunc { k: 3, d, a },
        0xac => I64ExtendI32S(u),
        0xad => I64ExtendI32U(u),
        0xae => Trunc { k: 4, d, a },
        0xaf => Trunc { k: 5, d, a },
        0xb0 => Trunc { k: 6, d, a },
        0xb1 => Trunc { k: 7, d, a },
        0xb2 => F32ConvertI32S(u),
        0xb3 => Conv { k: 10, d, a },
        0xb4 => Conv { k: 11, d, a },
        0xb5 => Conv { k: 12, d, a },
        0xb6 => Conv { k: 13, d, a },
        0xb7 => F64ConvertI32S(u),
        0xb8 => Conv { k: 14, d, a },
        0xb9 => Conv { k: 15, d, a },
        0xba => Conv { k: 16, d, a },
        0xbb => Conv { k: 17, d, a },
        0xbc | 0xbe => Reinterpret32(u),
        0xbd | 0xbf => Copy { d, s: a },
        0xc0 => I32Extend8S(u),
        0xc1 => I32Extend16S(u),
        0xc2 => Conv { k: 18, d, a },
        0xc3 => Conv { k: 19, d, a },
        0xc4 => Conv { k: 20, d, a },
        0x1000 => Trunc { k: 8, d, a },
        0x1001 => Trunc { k: 9, d, a },
        0x1002 => Trunc { k: 10, d, a },
        0x1003 => Trunc { k: 11, d, a },
        0x1004 => Trunc { k: 12, d, a },
        0x1005 => Trunc { k: 13, d, a },
        0x1006 => Trunc { k: 14, d, a },
        0x1007 => Trunc { k: 15, d, a },
        _ => return None,
    })
}

pub(crate) fn binary(code: u16, d: u32, a: u32, b: u32) -> Option<Ins> {
    use Ins::*;
    let x = B { d, a, b };
    Some(match code {
        0x46 => I32Eq(x),
        0x47 => I32Ne(x),
        0x48 => I32LtS(x),
        0x49 => I32LtU(x),
        0x4a => I32GtS(x),
        0x4b => I32GtU(x),
        0x4c => I32LeS(x),
        0x4d => I32LeU(x),
        0x4e => I32GeS(x),
        0x4f => I32GeU(x),
        0x51 => I64Eq(x),
        0x52 => I64Ne(x),
        0x53 => I64LtS(x),
        0x54 => I64LtU(x),
        0x55 => I64GtS(x),
        0x56 => I64GtU(x),
        0x57 => I64LeS(x),
        0x58 => I64LeU(x),
        0x59 => I64GeS(x),
        0x5a => I64GeU(x),
        0x5b => F32Eq(x),
        0x5c => F32Ne(x),
        0x5d => F32Lt(x),
        0x5e => F32Gt(x),
        0x5f => F32Le(x),
        0x60 => F32Ge(x),
        0x61 => F64Eq(x),
        0x62 => F64Ne(x),
        0x63 => F64Lt(x),
        0x64 => F64Gt(x),
        0x65 => F64Le(x),
        0x66 => F64Ge(x),
        0x6a => I32Add(x),
        0x6b => I32Sub(x),
        0x6c => I32Mul(x),
        0x6d => I32DivS(x),
        0x6e => I32DivU(x),
        0x6f => I32RemS(x),
        0x70 => I32RemU(x),
        0x71 => I32And(x),
        0x72 => I32Or(x),
        0x73 => I32Xor(x),
        0x74 => I32Shl(x),
        0x75 => I32ShrS(x),
        0x76 => I32ShrU(x),
        0x77 => I32Rotl(x),
        0x78 => I32Rotr(x),
        0x7c => I64Add(x),
        0x7d => I64Sub(x),
        0x7e => I64Mul(x),
        0x7f => I64DivS(x),
        0x80 => I64DivU(x),
        0x81 => I64RemS(x),
        0x82 => I64RemU(x),
        0x83 => I64And(x),
        0x84 => I64Or(x),
        0x85 => I64Xor(x),
        0x86 => I64Shl(x),
        0x87 => I64ShrS(x),
        0x88 => I64ShrU(x),
        0x89 => I64Rotl(x),
        0x8a => I64Rotr(x),
        0x92 => F32Add(x),
        0x93 => F32Sub(x),
        0x94 => F32Mul(x),
        0x95 => F32Div(x),
        0x96 => F32Min(x),
        0x97 => F32Max(x),
        0x98 => F32Copysign(x),
        0xa0 => F64Add(x),
        0xa1 => F64Sub(x),
        0xa2 => F64Mul(x),
        0xa3 => F64Div(x),
        0xa4 => F64Min(x),
        0xa5 => F64Max(x),
        0xa6 => F64Copysign(x),
        _ => return None,
    })
}

/// Variante con inmediato de una binaria entera cuyo segundo operando es constante.
pub(crate) fn binary_imm(code: u16, d: u32, a: u32, v: u64) -> Option<Ins> {
    use Ins::*;
    let i32v = v as u32;
    let fits64 = (v as i64) == (v as i32 as i64);
    let x = I { d, a, imm: i32v };
    Some(match code {
        0x6a => I32AddI(x),
        0x6b => I32AddI(I { imm: i32v.wrapping_neg(), ..x }),
        0x6c => I32MulI(x),
        0x6d if i32v != 0 && i32v != u32::MAX => I32DivSI(x),
        0x6e if i32v != 0 => I32DivUI(x),
        0x6f if i32v != 0 && i32v != u32::MAX => I32RemSI(x),
        0x70 if i32v != 0 => I32RemUI(x),
        0x71 => I32AndI(x),
        0x72 => I32OrI(x),
        0x73 => I32XorI(x),
        0x74 => I32ShlI(x),
        0x75 => I32ShrSI(x),
        0x76 => I32ShrUI(x),
        0x46 => I32EqI(x),
        0x47 => I32NeI(x),
        0x48 => I32LtSI(x),
        0x49 => I32LtUI(x),
        0x4a => I32GtSI(x),
        0x4b => I32GtUI(x),
        0x4c => I32LeSI(x),
        0x4d => I32LeUI(x),
        0x4e => I32GeSI(x),
        0x4f => I32GeUI(x),
        0x7c if fits64 => I64AddI(x),
        0x7d if fits64 && v as i64 != i32::MIN as i64 => I64AddI(I { imm: (v as i64).wrapping_neg() as u32, ..x }),
        0x83 if fits64 => I64AndI(x),
        0x84 if fits64 => I64OrI(x),
        0x85 if fits64 => I64XorI(x),
        0x86 => I64ShlI(I { imm: (v & 63) as u32, ..x }),
        0x87 => I64ShrSI(I { imm: (v & 63) as u32, ..x }),
        0x88 => I64ShrUI(I { imm: (v & 63) as u32, ..x }),
        0x51 if fits64 => I64EqI(x),
        0x52 if fits64 => I64NeI(x),
        0x53 if fits64 => I64LtSI(x),
        0x55 if fits64 => I64GtSI(x),
        0x54 if v <= u32::MAX as u64 && (v as u32) < 0x8000_0000 => I64LtUI(x),
        0x56 if v <= u32::MAX as u64 && (v as u32) < 0x8000_0000 => I64GtUI(x),
        _ => return None,
    })
}

/// Instruccion rapida de carga/almacen para la memoria 0 de 32 bits.
pub(crate) fn mem_fast(code: u8, m: M) -> Option<Ins> {
    use Ins::*;
    Some(match code {
        0x28 => I32Load(m),
        0x29 => I64Load(m),
        0x2a => F32Load(m),
        0x2b => F64Load(m),
        0x2c => I32Load8S(m),
        0x2d => I32Load8U(m),
        0x2e => I32Load16S(m),
        0x2f => I32Load16U(m),
        0x30 => I64Load8S(m),
        0x31 => I64Load8U(m),
        0x32 => I64Load16S(m),
        0x33 => I64Load16U(m),
        0x34 => I64Load32S(m),
        0x35 => I64Load32U(m),
        0x36 => I32Store(m),
        0x37 => I64Store(m),
        0x38 => F32Store(m),
        0x39 => F64Store(m),
        0x3a => I32Store8(m),
        0x3b => I32Store16(m),
        0x3c => I64Store8(m),
        0x3d => I64Store16(m),
        0x3e => I64Store32(m),
        _ => return None,
    })
}
