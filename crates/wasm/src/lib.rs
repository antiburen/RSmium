//! WebAssembly propio: decodificador del formato binario, validador e interprete (sin JIT).
//!
//! Cubre WebAssembly 2.0 (MVP, multi-value, bulk memory, reference types, sign-ext, non-trapping
//! float-to-int, SIMD de 128 bits, mutable globals) y lo que Chrome tiene estable encima: excepciones
//! (`try_table`/`exnref` y la version heredada `try`/`catch`/`delegate`), llamadas de cola,
//! extended-const, multi-memory, memory64, relaxed SIMD, referencias tipadas y los tipos de GC.
//!
//! Todo modulo es hostil: el decodificador no hace panico, no recursa y aplica los limites de la API
//! JS de WebAssembly (`limits`). Ninguna reserva depende de una cuenta declarada en la entrada sin
//! haber comprobado antes que caben esos bytes.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod compile;
mod decode;
mod exec;
mod gc;
mod ins;
pub mod limits;
mod mem;
pub mod module;
mod numsig;
mod ops;
mod reach;
mod reader;
mod simd;
#[cfg(test)]
mod simd_fuzz;
mod store;
pub mod types;
mod validate;

// Lector de WAT de la suite (`examples/wast`), para las pruebas de dentro del crate.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/wast/instr.rs"]
mod instr;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/wast/names.rs"]
mod names;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/wast/nums.rs"]
mod nums;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/wast/sexp.rs"]
mod sexp;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/wast/wat.rs"]
mod wat;

pub use gc::{MAX_GC_HEAP_BYTES, RefKind, i31_ref};
pub use module::Module;
pub use reach::{Marks, Node};
pub use rsm_shmem::SharedMemory;
use std::borrow::Cow;
use std::fmt;
pub use store::{
    CompiledModule, Extern, Host, InstantiateError, MAX_ACTIVATIONS, MAX_FRAMES, MAX_STACK_SLOTS, MemoryBudget, Store, Trap, TrapKind, Val, compile,
};

/// Clase de error de compilacion: mal codificado (el binario no se puede leer) o invalido (se lee pero
/// no valida). En JS los dos son `WebAssembly.CompileError`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    Malformed,
    Invalid,
}

/// Error al decodificar o validar un modulo.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    /// Desplazamiento en bytes dentro del modulo.
    pub offset: usize,
    pub message: Cow<'static, str>,
}

impl Error {
    pub(crate) fn malformed(offset: usize, msg: &'static str) -> Error {
        Error { kind: ErrorKind::Malformed, offset, message: Cow::Borrowed(msg) }
    }

    pub(crate) fn invalid(offset: usize, msg: &'static str) -> Error {
        Error { kind: ErrorKind::Invalid, offset, message: Cow::Borrowed(msg) }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} @+{}", self.message, self.offset)
    }
}

impl std::error::Error for Error {}

/// Decodifica y valida un modulo.
pub fn decode(bytes: &[u8]) -> Result<Module, Error> {
    decode::decode(bytes)
}

/// Lo que hace `WebAssembly.validate`: valido y ademas ejecutable aqui. Un modulo que usa lo que el
/// interprete aun no ejecuta (GC) no compila, asi que tampoco se da por valido: `validate` y la
/// compilacion siempre coinciden.
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    compile(bytes).map(|_| ())
}
