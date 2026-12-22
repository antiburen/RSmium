//! Pistas de precarga: pedir a la CPU que traiga a cache memoria que se va a leer pronto.
//!
//! Una precarga nunca cambia un resultado: solo puede adelantar (o, mal usada, retrasar) la llegada de los datos.
//! Por eso la API es segura, no entra en panico y en las arquitecturas sin implementacion no hace nada.
//!
//! - **x86_64:** `prefetcht0` (`_mm_prefetch::<_MM_HINT_T0>`), a todos los niveles de cache. SSE es parte de la
//!   base de x86_64, asi que no hace falta detectar la CPU. La intrinseca no puede llamarse sin `unsafe` desde
//!   una funcion sin `#[target_feature(enable = "sse")]`, aunque la caracteristica este activa en la
//!   compilacion: el unico bloque `unsafe` esta aqui.
//! - **aarch64:** pendiente. `core::arch::aarch64::_prefetch` aun es inestable y la alternativa es
//!   `asm!("prfm pldl1keep, [{p}]")`; la toolchain del workspace no tiene el objetivo instalado, asi que no se
//!   ha podido compilar ni probar. Hasta entonces, no hace nada.
//! - **Resto:** no hace nada.
//!
//! Medir antes de usarla: en un bucle que ya recorre la memoria en orden, el precargador de la CPU suele
//! bastar y una precarga de mas solo cuesta una instruccion y ancho de banda.

/// Pide que la linea de cache que contiene `s[index]` se traiga a todos los niveles de cache para leerla
/// pronto. Es una pista: no cambia nada observable, no entra en panico y, si `index` esta fuera de `s`, no
/// hace nada (la comprobacion es una comparacion y un salto bien predicho).
#[inline(always)]
pub fn prefetch_read<T>(s: &[T], index: usize) {
    if let Some(x) = s.get(index) {
        imp::read((x as *const T).cast());
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
mod imp {
    use core::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};

    // Segura por ser `#[target_feature]`: solo exige SSE en quien la llama.
    #[target_feature(enable = "sse")]
    #[inline]
    fn t0(p: *const i8) {
        _mm_prefetch::<_MM_HINT_T0>(p)
    }

    #[inline(always)]
    pub fn read(p: *const u8) {
        // SAFETY: la unica condicion de `t0` es que la CPU tenga SSE, y este modulo solo se compila con
        // `target_feature = "sse"` (siempre en x86_64, que lo incluye en su base). `prefetcht0` no lee la
        // memoria ni falla con ninguna direccion: es una pista y el procesador la ignora si no puede servirla.
        unsafe { t0(p.cast()) }
    }
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse")))]
mod imp {
    #[inline(always)]
    pub fn read(_: *const u8) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nunca_entra_en_panico() {
        let v: [u8; 256] = core::array::from_fn(|i| i as u8);
        for i in [0, 1, 63, 64, 255, 256, 1 << 20, usize::MAX] {
            prefetch_read(&v, i);
        }
        prefetch_read::<u8>(&[], 0);
        prefetch_read::<u8>(&[], usize::MAX);
        let w = [0u16; 7];
        prefetch_read(&w, 6);
        prefetch_read(&w, 7);
        // Tipos de tamano cero: la direccion es colgante, y la pista igualmente no la lee.
        prefetch_read(&[(); 3], 2);
    }

    #[test]
    fn no_cambia_los_datos() {
        let mut v: [u32; 10_000] = core::array::from_fn(|i| i as u32);
        let suma_antes: u64 = v.iter().map(|&x| x as u64).sum();
        let mut suma = 0u64;
        for i in 0..v.len() {
            prefetch_read(&v, i + 64);
            suma += v[i] as u64;
        }
        assert_eq!(suma, suma_antes);
        v[0] = 7;
        prefetch_read(&v, 0);
        assert_eq!(v[0], 7);
    }
}
