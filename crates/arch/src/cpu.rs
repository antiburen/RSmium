//! Deteccion de la CPU sin `std`, con `CPUID` y `XGETBV` de `core::arch`: lo mismo que decide
//! `std::arch::is_x86_feature_detected!` para las caracteristicas de los justificantes de `simd`,
//! incluido que el sistema operativo guarde el estado de AVX al cambiar de hilo (`OSXSAVE` y `XCR0`).

use core::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};
use core::sync::atomic::{AtomicU32, Ordering};

pub(crate) const SSE2: u32 = 1 << 0;
pub(crate) const SSE3: u32 = 1 << 1;
pub(crate) const SSSE3: u32 = 1 << 2;
pub(crate) const SSE41: u32 = 1 << 3;
pub(crate) const SSE42: u32 = 1 << 4;
pub(crate) const AVX: u32 = 1 << 5;
pub(crate) const AVX2: u32 = 1 << 6;
/// Marca de "ya detectado" en la cache.
const LISTO: u32 = 1 << 31;

/// Lo que se lee de la CPU para decidir.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Registros {
    /// Hoja basica mas alta (`CPUID(0).EAX`).
    pub max_hoja: u32,
    /// `CPUID(1).ECX` y `CPUID(1).EDX`.
    pub ecx1: u32,
    pub edx1: u32,
    /// `CPUID(7, 0).EBX` (cero si no hay hoja 7).
    pub ebx7: u32,
    /// `XCR0`, solo si el sistema activo `XSAVE` (`OSXSAVE`).
    pub xcr0: Option<u64>,
}

fn bit(r: u32, n: u32) -> bool {
    r >> n & 1 == 1
}

/// Las caracteristicas a partir de los registros, con las mismas reglas que `std_detect`.
pub(crate) fn decidir(r: &Registros) -> u32 {
    let mut f = 0;
    let mut si = |c: bool, m: u32| {
        if c {
            f |= m;
        }
    };
    si(bit(r.edx1, 26), SSE2);
    si(bit(r.ecx1, 0), SSE3);
    si(bit(r.ecx1, 9), SSSE3);
    si(bit(r.ecx1, 19), SSE41);
    si(bit(r.ecx1, 20), SSE42);
    // AVX solo si la CPU tiene XSAVE, el sistema lo activo (OSXSAVE) y guarda los registros XMM e YMM (XCR0 bits 1 y 2).
    let os_avx = bit(r.ecx1, 26) && bit(r.ecx1, 27) && r.xcr0.is_some_and(|x| x & 6 == 6);
    si(os_avx && bit(r.ecx1, 28), AVX);
    si(os_avx && r.max_hoja >= 7 && bit(r.ebx7, 5), AVX2);
    f
}

/// Lee los registros de esta CPU.
fn leer() -> Registros {
    // `CPUID` existe en todo x86_64 y no tiene efectos.
    let h0 = __cpuid(0);
    let h1 = __cpuid(1);
    let ebx7 = if h0.eax >= 7 { __cpuid_count(7, 0).ebx } else { 0 };
    let osxsave = bit(h1.ecx, 26) && bit(h1.ecx, 27);
    let xcr0 = osxsave.then(|| {
        // SAFETY: `XGETBV` solo falla (#UD) si el sistema no activo XSAVE, y `OSXSAVE` dice que si lo hizo.
        unsafe { xgetbv0() }
    });
    Registros { max_hoja: h0.eax, ecx1: h1.ecx, edx1: h1.edx, ebx7, xcr0 }
}

/// `XCR0`.
///
/// # Safety
/// Solo si `CPUID(1).ECX` tiene `XSAVE` y `OSXSAVE`.
#[target_feature(enable = "xsave")]
unsafe fn xgetbv0() -> u64 {
    // SAFETY: lo garantiza quien llama (ver arriba); el registro 0 (XCR0) siempre existe con XSAVE.
    unsafe { _xgetbv(0) }
}

static CACHE: AtomicU32 = AtomicU32::new(0);

/// Las caracteristicas de esta CPU (se detectan una vez).
pub(crate) fn caracteristicas() -> u32 {
    let c = CACHE.load(Ordering::Relaxed);
    if c & LISTO != 0 {
        return c & !LISTO;
    }
    let f = decidir(&leer());
    CACHE.store(f | LISTO, Ordering::Relaxed);
    f
}

/// Si esta CPU tiene todas las caracteristicas de `mascara`.
pub(crate) fn tiene(mascara: u32) -> bool {
    caracteristicas() & mascara == mascara
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODO1: u32 = 1 << 0 | 1 << 9 | 1 << 19 | 1 << 20 | 1 << 26 | 1 << 27 | 1 << 28;

    #[test]
    fn avx_solo_con_el_estado_del_sistema() {
        let r = Registros { max_hoja: 7, ecx1: TODO1, edx1: 1 << 26, ebx7: 1 << 5, xcr0: Some(7) };
        assert_eq!(decidir(&r), SSE2 | SSE3 | SSSE3 | SSE41 | SSE42 | AVX | AVX2);
        // El sistema no guarda YMM: ni AVX ni AVX2, aunque la CPU los tenga.
        let sin_ymm = Registros { xcr0: Some(3), ..r };
        assert_eq!(decidir(&sin_ymm), SSE2 | SSE3 | SSSE3 | SSE41 | SSE42);
        // Sin OSXSAVE no se lee XCR0.
        let sin_os = Registros { ecx1: TODO1 & !(1 << 27), xcr0: None, ..r };
        assert_eq!(decidir(&sin_os) & (AVX | AVX2), 0);
        // Sin hoja 7 no hay AVX2.
        assert_eq!(decidir(&Registros { max_hoja: 6, ..r }) & AVX2, 0);
        assert_eq!(decidir(&Registros::default()), 0);
    }

    #[test]
    fn se_detecta_una_vez() {
        let a = caracteristicas();
        assert_eq!(a, caracteristicas());
        // Todo x86_64 tiene SSE2.
        assert!(tiene(SSE2));
    }
}
