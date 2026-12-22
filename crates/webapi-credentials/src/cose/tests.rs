use super::*;

fn data(key: &[u8]) -> Vec<u8> {
    let mut d = vec![0; 32];
    d.push(HAS_CREDENTIAL | 1);
    d.extend_from_slice(&[0; 20]);
    d.extend_from_slice(&[0, 3, 7, 8, 9]);
    d.extend_from_slice(key);
    d
}

fn es256() -> Vec<u8> {
    let mut k = vec![0xA5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
    k.extend_from_slice(&[0xAA; 32]);
    k.extend_from_slice(&[0x22, 0x58, 0x20]);
    k.extend_from_slice(&[0xBB; 32]);
    k
}

#[test]
fn an_es256_key_becomes_its_spki() {
    // Con extensiones detras, como cuando el autenticador las anade.
    let mut key = es256();
    key.extend_from_slice(&[0xA1, 0x61, b'x', 0xF5]);
    let got = public_key(&data(&key)).unwrap();
    assert_eq!(got.alg, ES256);
    let spki = got.spki.unwrap();
    assert_eq!(spki.len(), 91);
    assert_eq!(&spki[..4], [0x30, 0x59, 0x30, 0x13]);
    assert_eq!(&spki[23..27], [0x03, 0x42, 0x00, 0x04]);
    assert_eq!(&spki[27..59], [0xAA; 32]);
    assert_eq!(&spki[59..], [0xBB; 32]);
}

#[test]
fn rsa_and_ed25519_keys_and_unknown_algorithms() {
    // {1: 3, 3: -257, -1: n (256 bytes, primer bit puesto), -2: 65537}
    let mut rsa = vec![0xA4, 0x01, 0x03, 0x03, 0x39, 0x01, 0x00, 0x20, 0x59, 0x01, 0x00];
    rsa.extend_from_slice(&[0xC1; 256]);
    rsa.extend_from_slice(&[0x21, 0x43, 0x01, 0x00, 0x01]);
    let got = public_key(&data(&rsa)).unwrap();
    assert_eq!(got.alg, RS256);
    let spki = got.spki.unwrap();
    assert_eq!(spki.len(), 294);
    assert_eq!(&spki[..4], [0x30, 0x82, 0x01, 0x22]);
    assert_eq!(&spki[spki.len() - 5..], [0x02, 0x03, 0x01, 0x00, 0x01]);
    let mut ed = vec![0xA4, 0x01, 0x01, 0x03, 0x27, 0x20, 0x06, 0x21, 0x58, 0x20];
    ed.extend_from_slice(&[0xCC; 32]);
    assert_eq!(public_key(&data(&ed)).unwrap().spki.unwrap().len(), 44);
    // ES384: el algoritmo se dice, la clave no se traduce.
    let other = public_key(&data(&[0xA2, 0x01, 0x02, 0x03, 0x38, 0x22])).unwrap();
    assert_eq!(other, PublicKey { alg: -35, spki: None });
}

#[test]
fn broken_keys_are_rejected() {
    assert_eq!(public_key(&[]), None);
    assert_eq!(public_key(&[0; 37]), None);
    for key in [
        &[][..],
        &[0x80],
        // Mas entradas de las que caben, longitudes enormes e indefinidas, anidamiento sin fin.
        &[0xBB, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        &[0xA1, 0x01, 0x5B, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        &[0xBF, 0x01, 0x02, 0xFF],
        &[0xA1, 0x01, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x00],
        &[0xA1, 0x01, 0x02],
    ] {
        assert_eq!(public_key(&data(key)), None, "{key:02x?}");
    }
}

/// Entradas al azar y mutaciones de una valida: nunca un panico.
#[test]
fn random_input_never_panics() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let good = data(&es256());
    let mut parsed = 0;
    for round in 0..40_000 {
        let mut input = good.clone();
        if round % 2 == 0 {
            input.truncate(55 + 3);
            input.extend((0..next() % 200).map(|_| next() as u8));
        } else {
            for _ in 0..1 + next() % 4 {
                if input.is_empty() {
                    break;
                }
                let at = next() as usize % input.len();
                match next() % 3 {
                    0 => input[at] = next() as u8,
                    1 => input.truncate(at),
                    _ => input.insert(at, next() as u8),
                }
            }
        }
        parsed += u32::from(public_key(&input).is_some());
    }
    assert!(parsed > 0);
}
