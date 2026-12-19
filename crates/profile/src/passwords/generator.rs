//! Generador de contrasenas para los campos de registro, con la aleatoriedad de CNG.
//!
//! Como el de Chrome: 15 caracteres de minusculas, mayusculas y digitos sin los que se confunden
//! (`l`, `I`, `O`, `0`, `1`), al menos uno de cada clase y uno de `-_.:!`.

const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
const DIGITS: &[u8] = b"23456789";
const SYMBOLS: &[u8] = b"-_.:!";
pub const DEFAULT_LEN: usize = 15;

/// Indice uniforme en `0..n` (rechazo para no sesgar).
fn uniform(n: usize, rng: &mut impl FnMut(&mut [u8]) -> bool) -> Option<usize> {
    let n = u32::try_from(n).ok().filter(|n| *n > 0)?;
    let zone = u32::MAX - (u32::MAX % n);
    for _ in 0..64 {
        let mut b = [0u8; 4];
        if !rng(&mut b) {
            return None;
        }
        let v = u32::from_le_bytes(b);
        if v < zone {
            return Some((v % n) as usize);
        }
    }
    None
}

/// Contrasena de `len` caracteres (minimo 8) con la fuente aleatoria `rng`.
pub fn generate_with(len: usize, mut rng: impl FnMut(&mut [u8]) -> bool) -> Option<String> {
    let len = len.clamp(8, 64);
    let classes: [&[u8]; 4] = [LOWER, UPPER, DIGITS, SYMBOLS];
    let all: Vec<u8> = [LOWER, UPPER, DIGITS].concat();
    // Uno de cada clase y el resto del conjunto sin simbolos (mas facil de escribir).
    let mut out: Vec<u8> = Vec::with_capacity(len);
    for c in classes {
        out.push(c[uniform(c.len(), &mut rng)?]);
    }
    while out.len() < len {
        out.push(all[uniform(all.len(), &mut rng)?]);
    }
    // Mezcla de Fisher-Yates para que las clases obligatorias no vayan al principio.
    for i in (1..out.len()).rev() {
        let j = uniform(i + 1, &mut rng)?;
        out.swap(i, j);
    }
    String::from_utf8(out).ok()
}

/// Contrasena nueva con CNG. `None` si el sistema no da aleatoriedad.
pub fn generate() -> Option<String> {
    generate_with(DEFAULT_LEN, |b| rsm_sys::crypto::random_bytes(b).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_every_class_and_no_ambiguous_characters() {
        for _ in 0..200 {
            let p = generate().unwrap();
            assert_eq!(p.len(), DEFAULT_LEN);
            assert!(p.bytes().any(|b| LOWER.contains(&b)));
            assert!(p.bytes().any(|b| UPPER.contains(&b)));
            assert!(p.bytes().any(|b| DIGITS.contains(&b)));
            assert!(p.bytes().any(|b| SYMBOLS.contains(&b)));
            assert!(!p.contains(['l', 'I', 'O', '0', '1']));
        }
        assert_ne!(generate(), generate());
    }

    #[test]
    fn failing_randomness_gives_nothing() {
        assert_eq!(generate_with(15, |_| false), None);
        assert_eq!(generate_with(3, |b| rsm_sys::crypto::random_bytes(b).is_ok()).unwrap().len(), 8);
    }
}
