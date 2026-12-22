//! La deteccion propia de `rsm-arch` (`CPUID` y `XGETBV`, sin `std`) dice lo mismo que la de `std` en esta maquina.
#![cfg(target_arch = "x86_64")]

use rsm_arch::simd::{Avx2, Sse41, Ssse3};

#[test]
fn igual_que_is_x86_feature_detected() {
    let std_ssse3 = is_x86_feature_detected!("sse2") && is_x86_feature_detected!("sse3") && is_x86_feature_detected!("ssse3");
    let std_sse41 = std_ssse3 && is_x86_feature_detected!("sse4.1");
    let std_avx2 = std_sse41 && is_x86_feature_detected!("sse4.2") && is_x86_feature_detected!("avx") && is_x86_feature_detected!("avx2");
    assert_eq!(Ssse3::detect().is_some(), std_ssse3);
    assert_eq!(Sse41::detect().is_some(), std_sse41);
    assert_eq!(Avx2::detect().is_some(), std_avx2);
}
