//! SIMD seguro para el resto de crates: la unica via permitida para usar intrinsecas x86
//! (ver `docs/RULES.md`).
//!
//! Rust exige `unsafe` para entrar en una funcion `#[target_feature]` desde una que no la tiene
//! y para cargar o guardar vectores por puntero. Este modulo encierra las dos cosas:
//!
//! - **Justificantes** ([`Ssse3`], [`Sse41`], [`Avx2`]): tipos de tamano cero que solo se
//!   construyen tras comprobar la CPU. Tener uno es la prueba de que la caracteristica existe.
//! - **[`simd_fn!`]**: declara en el crate que la usa una funcion compilada con esa
//!   caracteristica y un envoltorio seguro que exige el justificante. El cuerpo lo escribe el
//!   usuario y se comprueba como codigo seguro (un `unsafe` escrito en el sigue rechazandose); el
//!   unico `unsafe` es la llamada que genera la macro, cuyo razonamiento esta aqui.
//! - **Cargas y almacenes** desde referencias a arrays de tamano exacto ([`load128`],
//!   [`store256`]...), y [`chunk`]/[`chunk_mut`] para sacar esas referencias de un slice
//!   comprobando limites sin entrar en panico.
//!
//! Dentro de una funcion declarada con [`simd_fn!`] las intrinsecas de valor de
//! `std::arch::x86_64` (sumas, multiplicaciones, barajados...) ya son seguras.
//!
//! **Rendimiento:** en el cuerpo, mejor bucles con indices (`for i in a..b`) y `macro_rules!`
//! locales que cierres y adaptadores de iteradores (`iter().enumerate().take()`, `step_by`,
//! `array::map`...). Esas funciones genericas se compilan sin la caracteristica y a menudo no se
//! integran en la funcion acelerada: cada vector pasa entonces por memoria y el nucleo se llena
//! de llamadas y de accesos a la pila (en el filtro de bucle de VP9 costaba mas del doble).

// Clippy toma las funciones seguras con `#[target_feature]` por `unsafe fn`: no lo son; solo
// exigen que quien llama tenga la caracteristica, y eso lo comprueba el compilador.
#![allow(clippy::missing_safety_doc)]

// La deteccion de la CPU (`is_x86_feature_detected!`) es de `std`: el unico sitio del crate que la usa.
extern crate std;

use core::arch::x86_64::*;

macro_rules! token {
    ($(#[$m:meta])* $name:ident, $($feat:tt),+) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name(());

        impl $name {
            /// El justificante, si esta CPU tiene la caracteristica (y las que implica).
            pub fn detect() -> Option<$name> {
                if true $(&& std::arch::is_x86_feature_detected!($feat))+ { Some($name(())) } else { None }
            }
        }
    };
}

token!(
    /// SSE2, SSE3 y SSSE3 (`pshufb`, `pmaddubsw`, `pmulhrsw`).
    Ssse3,
    "sse2",
    "sse3",
    "ssse3"
);
token!(
    /// Hasta SSE4.1 (`pmulld`, `pminsd`, `blendv`...).
    Sse41,
    "sse2",
    "sse3",
    "ssse3",
    "sse4.1"
);
token!(
    /// AVX2 y todo lo anterior a ella (incluido AVX).
    Avx2,
    "sse2",
    "sse3",
    "ssse3",
    "sse4.1",
    "sse4.2",
    "avx",
    "avx2"
);

impl Avx2 {
    /// AVX2 implica SSE4.1.
    pub fn sse41(self) -> Sse41 {
        Sse41(())
    }
    pub fn ssse3(self) -> Ssse3 {
        Ssse3(())
    }
}

impl Sse41 {
    pub fn ssse3(self) -> Ssse3 {
        Ssse3(())
    }
}

/// Declara una funcion acelerada con SIMD y su envoltorio seguro.
///
/// ```
/// #![forbid(unsafe_code)]
/// use rsm_arch::simd::{self, Avx2};
/// use std::arch::x86_64::*;
///
/// rsm_arch::simd_fn! {
///     /// Suma dos bloques de 16 valores.
///     pub fn sumar(Avx2; a: &[i16; 16], b: &[i16; 16], out: &mut [i16; 16]) {
///         let v = _mm256_add_epi16(simd::load256(a), simd::load256(b));
///         simd::store256(out, v);
///     }
/// }
///
/// let mut out = [0i16; 16];
/// if let Some(t) = Avx2::detect() {
///     sumar(t, &[1; 16], &[2; 16], &mut out);
///     assert_eq!(out, [3; 16]);
/// }
/// ```
///
/// Se genera `pub fn sumar(t: Avx2, a, b, out)`: sin el justificante no se puede llamar. Admite
/// parametros genericos constantes (`fn f<const W: usize>(Ssse3; ...)`). Los argumentos han de ser
/// identificadores.
///
/// Un `unsafe` escrito en el cuerpo se rechaza igual que en cualquier otro sitio:
///
/// ```compile_fail
/// #![forbid(unsafe_code)]
/// use rsm_arch::simd::Ssse3;
/// use std::arch::x86_64::*;
///
/// rsm_arch::simd_fn! {
///     fn leer(Ssse3; a: &[u8; 16]) -> __m128i {
///         unsafe { _mm_loadu_si128(a.as_ptr().cast()) }
///     }
/// }
/// # fn main() {}
/// ```
///
/// Y un justificante no se fabrica sin comprobar la CPU:
///
/// ```compile_fail
/// let t = rsm_arch::simd::Avx2(());
/// ```
/// Y no hay macros auxiliares exportadas que acepten una caracteristica cualquiera (con ellas se podria compilar
/// para AVX-512 con un justificante de SSSE3: comportamiento indefinido desde codigo seguro):
///
/// ```compile_fail
/// #![forbid(unsafe_code)]
/// rsm_arch::__simd_fn_body! { "avx512f" Ssse3 fn f() {} }
/// # fn main() {}
/// ```
///
/// ```compile_fail
/// #![forbid(unsafe_code)]
/// rsm_arch::__simd_feature! { Ssse3 => fn f() {} }
/// # fn main() {}
/// ```
///
/// ```compile_fail
/// #![forbid(unsafe_code)]
/// rsm_arch::simd_fn! { fn f(Avx512; a: &[u8; 16]) {} }
/// # fn main() {}
/// ```
//
// Cada rama fija a la vez el justificante y su caracteristica: ninguna entrada de la macro permite elegir la
// caracteristica por separado. Las tres ramas son iguales salvo esas dos cosas.
//
// SAFETY (de la llamada que genera cada rama): la unica condicion para llamar a `inner`, que es una funcion segura
// con `#[target_feature]`, es que la CPU tenga la caracteristica. El justificante del primer argumento, del tipo que
// corresponde a esa caracteristica en esta misma rama, solo lo construye `detect()` tras comprobarla (su campo es
// privado de `rsm_arch::simd`). Los argumentos son variables ya evaluadas: dentro del bloque no hay codigo del
// usuario. Sin `#[allow(unsafe_code)]`: el lint no se aplica a lo que expande una macro de otro crate, y un `allow`
// chocaria con `#![forbid(unsafe_code)]` en quien la usa.
#[macro_export]
macro_rules! simd_fn {
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident $(<$(const $g:ident : $gt:ty),+ $(,)?>)? (Ssse3; $($arg:ident : $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block
    ) => {
        $(#[$meta])*
        #[inline]
        $vis fn $name $(<$(const $g: $gt),+>)? (_: $crate::simd::Ssse3, $($arg: $ty),*) $(-> $ret)? {
            #[target_feature(enable = "ssse3")]
            #[inline]
            fn inner $(<$(const $g: $gt),+>)? ($($arg: $ty),*) $(-> $ret)? $body
            // SAFETY: el justificante `Ssse3` prueba SSSE3 (ver el comentario de la macro).
            unsafe { inner $(::<$($g),+>)? ($($arg),*) }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident $(<$(const $g:ident : $gt:ty),+ $(,)?>)? (Sse41; $($arg:ident : $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block
    ) => {
        $(#[$meta])*
        #[inline]
        $vis fn $name $(<$(const $g: $gt),+>)? (_: $crate::simd::Sse41, $($arg: $ty),*) $(-> $ret)? {
            #[target_feature(enable = "sse4.1")]
            #[inline]
            fn inner $(<$(const $g: $gt),+>)? ($($arg: $ty),*) $(-> $ret)? $body
            // SAFETY: el justificante `Sse41` prueba SSE4.1 (ver el comentario de la macro).
            unsafe { inner $(::<$($g),+>)? ($($arg),*) }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident $(<$(const $g:ident : $gt:ty),+ $(,)?>)? (Avx2; $($arg:ident : $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block
    ) => {
        $(#[$meta])*
        #[inline]
        $vis fn $name $(<$(const $g: $gt),+>)? (_: $crate::simd::Avx2, $($arg: $ty),*) $(-> $ret)? {
            #[target_feature(enable = "avx2")]
            #[inline]
            fn inner $(<$(const $g: $gt),+>)? ($($arg: $ty),*) $(-> $ret)? $body
            // SAFETY: el justificante `Avx2` prueba AVX2 (ver el comentario de la macro).
            unsafe { inner $(::<$($g),+>)? ($($arg),*) }
        }
    };
}

/// Arrays que ocupan exactamente un registro de 64, 128 o 256 bits. Sellado: solo los de aqui.
pub trait Bits64: private::Sealed + Copy {}
pub trait Bits128: private::Sealed + Copy {}
pub trait Bits256: private::Sealed + Copy {}

mod private {
    pub trait Sealed {}
}

macro_rules! bits {
    ($tr:ident: $($t:ty),+) => {
        $(impl private::Sealed for $t {} impl $tr for $t {})+
    };
}
bits!(Bits64: [u8; 8], [i8; 8], [i16; 4], [u16; 4], [i32; 2], [u32; 2]);
bits!(Bits128: [u8; 16], [i8; 16], [i16; 8], [u16; 8], [i32; 4], [u32; 4]);
bits!(Bits256: [u8; 32], [i8; 32], [i16; 16], [u16; 16], [i32; 8], [u32; 8]);

// En todas las cargas y almacenes: el tipo sellado garantiza que el array mide exactamente lo
// que lee o escribe la instruccion, la referencia garantiza que esa memoria es valida (y, para
// escribir, exclusiva), y las variantes `loadu`/`storeu` no exigen alineacion. Todos los tipos
// son enteros sin bits invalidos.

/// Los 8 bytes de `a` en la mitad baja (la alta a cero).
#[target_feature(enable = "sse2")]
#[inline]
pub fn load64<T: Bits64>(a: &T) -> __m128i {
    // SAFETY: ver arriba; `_mm_loadl_epi64` lee 8 bytes sin alineacion.
    unsafe { _mm_loadl_epi64((a as *const T).cast()) }
}

/// Guarda la mitad baja de `v`.
#[target_feature(enable = "sse2")]
#[inline]
pub fn store64<T: Bits64>(a: &mut T, v: __m128i) {
    // SAFETY: ver arriba; `_mm_storel_epi64` escribe 8 bytes sin alineacion.
    unsafe { _mm_storel_epi64((a as *mut T).cast(), v) }
}

#[target_feature(enable = "sse2")]
#[inline]
pub fn load128<T: Bits128>(a: &T) -> __m128i {
    // SAFETY: ver arriba.
    unsafe { _mm_loadu_si128((a as *const T).cast()) }
}

#[target_feature(enable = "sse2")]
#[inline]
pub fn store128<T: Bits128>(a: &mut T, v: __m128i) {
    // SAFETY: ver arriba.
    unsafe { _mm_storeu_si128((a as *mut T).cast(), v) }
}

#[target_feature(enable = "avx")]
#[inline]
pub fn load256<T: Bits256>(a: &T) -> __m256i {
    // SAFETY: ver arriba.
    unsafe { _mm256_loadu_si256((a as *const T).cast()) }
}

#[target_feature(enable = "avx")]
#[inline]
pub fn store256<T: Bits256>(a: &mut T, v: __m256i) {
    // SAFETY: ver arriba.
    unsafe { _mm256_storeu_si256((a as *mut T).cast(), v) }
}

#[target_feature(enable = "sse")]
#[inline]
pub fn load_f32x4(a: &[f32; 4]) -> __m128 {
    // SAFETY: ver arriba; 16 bytes de `f32`.
    unsafe { _mm_loadu_ps(a.as_ptr()) }
}

#[target_feature(enable = "sse")]
#[inline]
pub fn store_f32x4(a: &mut [f32; 4], v: __m128) {
    // SAFETY: ver arriba.
    unsafe { _mm_storeu_ps(a.as_mut_ptr(), v) }
}

#[target_feature(enable = "avx")]
#[inline]
pub fn load_f32x8(a: &[f32; 8]) -> __m256 {
    // SAFETY: ver arriba; 32 bytes de `f32`.
    unsafe { _mm256_loadu_ps(a.as_ptr()) }
}

#[target_feature(enable = "avx")]
#[inline]
pub fn store_f32x8(a: &mut [f32; 8], v: __m256) {
    // SAFETY: ver arriba.
    unsafe { _mm256_storeu_ps(a.as_mut_ptr(), v) }
}

/// `N` elementos de `s` desde `at`, o `None` si no caben. Sin panico.
#[inline(always)]
pub fn chunk<T, const N: usize>(s: &[T], at: usize) -> Option<&[T; N]> {
    s.get(at..)?.first_chunk::<N>()
}

/// Como [`chunk`], para escribir.
#[inline(always)]
pub fn chunk_mut<T, const N: usize>(s: &mut [T], at: usize) -> Option<&mut [T; N]> {
    s.get_mut(at..)?.first_chunk_mut::<N>()
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::simd_fn! {
        fn madd(Ssse3; a: &[i16; 8], b: &[i16; 8]) -> [i32; 4] {
            let mut out = [0i32; 4];
            store128(&mut out, _mm_madd_epi16(load128(a), load128(b)));
            out
        }
    }

    crate::simd_fn! {
        fn sum_rows<const W: usize>(Avx2; src: &[u8], out: &mut [u16; 16]) {
            // Suma W filas de 16 bytes en 16 carriles de 16 bits.
            let mut acc = _mm256_setzero_si256();
            for r in 0..W {
                let Some(row) = chunk::<u8, 16>(src, r * 16) else { break };
                acc = _mm256_add_epi16(acc, _mm256_cvtepu8_epi16(load128(row)));
            }
            store256(out, acc);
        }
    }

    crate::simd_fn! {
        fn halves(Sse41; a: &[u8; 8], f: &[f32; 4]) -> ([u8; 8], [f32; 4]) {
            let mut b = [0u8; 8];
            store64(&mut b, _mm_add_epi8(load64(a), _mm_set1_epi8(1)));
            let mut g = [0f32; 4];
            store_f32x4(&mut g, _mm_mul_ps(load_f32x4(f), _mm_set1_ps(2.0)));
            (b, g)
        }
    }

    #[test]
    fn tokens_and_kernels() {
        let Some(t) = Ssse3::detect() else { return };
        let a: [i16; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
        let b: [i16; 8] = [10, 20, 30, 40, -1, -2, -3, -4];
        assert_eq!(madd(t, &a, &b), [50, 250, -17, -53]);
        if let Some(s) = Sse41::detect() {
            let (x, y) = halves(s, &[0, 1, 2, 3, 4, 5, 6, 255], &[1.0, -2.0, 0.5, 3.0]);
            assert_eq!(x, [1, 2, 3, 4, 5, 6, 7, 0]);
            assert_eq!(y, [2.0, -4.0, 1.0, 6.0]);
        }
        if let Some(v) = Avx2::detect() {
            assert!(Sse41::detect().is_some() && v.sse41().ssse3() == t);
            let src: [u8; 64] = core::array::from_fn(|i| i as u8);
            let mut out = [0u16; 16];
            sum_rows::<4>(v, &src, &mut out);
            let want: [u16; 16] = core::array::from_fn(|i| (0..4).map(|r| (r * 16 + i) as u16).sum());
            assert_eq!(out, want);
            // Filas que no caben: se paran, sin panico.
            sum_rows::<9>(v, &src, &mut out);
            assert_eq!(out, want);
        }
    }

    #[test]
    fn chunks_check_bounds() {
        let s = [1u8, 2, 3, 4, 5];
        assert_eq!(chunk::<u8, 4>(&s, 1), Some(&[2, 3, 4, 5]));
        assert_eq!(chunk::<u8, 4>(&s, 2), None);
        assert_eq!(chunk::<u8, 1>(&s, 99), None);
        let mut m = [0u8; 3];
        *chunk_mut::<u8, 2>(&mut m, 1).unwrap() = [7, 8];
        assert_eq!(m, [0, 7, 8]);
        assert!(chunk_mut::<u8, 2>(&mut m, 2).is_none());
    }
}
