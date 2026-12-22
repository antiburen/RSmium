//! Defensa contra la huella digital al leer pixeles de un lienzo (2D o WebGL).

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::OnceLock;

/// Clave de la sesion: aleatoria por proceso (el renderer es uno por sitio), mezclada con el
/// sitio. `RandomState` de `std` da SipHash con claves del sistema.
fn session() -> &'static std::collections::hash_map::RandomState {
    static KEY: OnceLock<std::collections::hash_map::RandomState> = OnceLock::new();
    KEY.get_or_init(std::collections::hash_map::RandomState::new)
}

/// Clave de la perturbacion para un sitio en esta sesion.
pub fn site_key(site: &str) -> u64 {
    let mut h = session().build_hasher();
    "rsm-canvas".hash(&mut h);
    site.hash(&mut h);
    h.finish()
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Perturbacion minima y estable de pixeles leidos (RGBA sin premultiplicar): en uno de cada
/// 32 pixeles visibles, segun la clave, el contenido y su posicion, cambia el bit menos
/// significativo de un canal de color. El mismo dibujo da el mismo resultado en el mismo sitio
/// y sesion, y otro distinto en otro sitio o en otra sesion; ningun color cambia en mas de 1.
#[doc(hidden)] // interno de rsm-webapi
pub fn perturb(rgba: &mut [u8], key: u64, x0: i32, y0: i32, width: u32) {
    let w = width.max(1) as i64;
    for (i, p) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if p[3] == 0 {
            continue;
        }
        let x = x0 as i64 + (i as i64 % w);
        let y = y0 as i64 + (i as i64 / w);
        let content = u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as u64;
        let h = mix(key ^ mix(((x as u64) << 32 | (y as u64 & 0xFFFF_FFFF)) ^ content.rotate_left(17)));
        if h & 31 == 0 {
            let ch = ((h >> 5) % 3) as usize;
            p[ch] ^= 1;
        }
    }
}
