use super::*;

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn a32(v: Vec<u8>) -> [u8; 32] {
    v.try_into().unwrap()
}

/// RFC 8032, 7.1: (semilla, publica, mensaje, firma).
const VECTORES: &[(&str, &str, &str, &str)] = &[
    (
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        "72",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
    (
        "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
        "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
        "af82",
        "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
    ),
];

#[test]
fn rfc8032() {
    for (seed, public, msg, sig) in VECTORES {
        let seed = a32(hex(seed));
        let public = a32(hex(public));
        let msg = hex(msg);
        let sig: [u8; 64] = hex(sig).try_into().unwrap();
        assert_eq!(public_key(&seed).unwrap(), public);
        assert_eq!(sign(&seed, &public, &msg).unwrap(), sig);
        assert!(verify(&public, &msg, &sig));
        let mut bad = sig;
        bad[5] ^= 1;
        assert!(!verify(&public, &msg, &bad));
        let mut m2 = msg.clone();
        m2.push(0);
        assert!(!verify(&public, &m2, &sig));
    }
}

#[test]
fn rechazos_estrictos() {
    let seed = a32(hex(VECTORES[0].0));
    let public = a32(hex(VECTORES[0].1));
    let sig = sign(&seed, &public, b"hola").unwrap();
    // S + L: misma ecuacion, pero S fuera de rango.
    let mut s = limbs_of(&sig[32..]);
    let mut carry = 0u128;
    for i in 0..4 {
        let v = s[i] as u128 + L[i] as u128 + carry;
        s[i] = v as u64;
        carry = v >> 64;
    }
    let mut big = sig;
    big[32..].copy_from_slice(&bytes_of(&[s[0], s[1], s[2], s[3]]));
    assert!(!verify(&public, b"hola", &big));
    // Clave publica de orden pequeno (el neutro) y codificacion no canonica de y (p + 1).
    let mut ident = [0u8; 32];
    ident[0] = 1;
    assert!(!verify(&ident, b"hola", &sig));
    let mut noncanon = [0xFFu8; 32];
    noncanon[0] = 0xEE;
    noncanon[31] = 0x7F;
    assert!(Point::decode(&noncanon).is_none());
}

#[test]
fn escalares() {
    // L reduce a cero y L - 1 se queda igual.
    let mut l = [0u64; 8];
    l[..4].copy_from_slice(&L);
    assert_eq!(reduce(&l), [0; 4]);
    l[0] -= 1;
    assert_eq!(reduce(&l)[0], L[0] - 1);
    // (L - 1) * (L - 1) + 0 = 1 mod L.
    let m = [L[0] - 1, L[1], L[2], L[3]];
    assert_eq!(muladd(&m, &m, &[0; 4]), [1, 0, 0, 0]);
}

/// Cuerpo de una funcion del codigo fuente de este modulo, hasta la llave que la cierra.
fn body<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src.find(signature).unwrap_or_else(|| panic!("no esta {signature}"));
    let rest = &src[start..];
    let open = rest.find('{').unwrap();
    let mut depth = 0;
    for (i, c) in rest[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..open + i + 1];
                }
            }
            _ => {}
        }
    }
    rest
}

/// Revision mecanica de lo que maneja secretos: sin ramas ni cortocircuitos en la seleccion, la
/// reduccion modular, la aritmetica del campo y la multiplicacion escalar.
#[test]
fn seleccion_sin_ramas() {
    let src = include_str!("ed25519.rs");
    for sig in [
        "fn select(a: &Fe",
        "fn select(a: &Point",
        "fn reduce(",
        "fn muladd(",
        "fn mul(&self, s: &[u8; 32]",
        "fn carry(",
        "fn add(&self, b: &Fe",
        "fn sub(&self, b: &Fe",
        "fn mul(&self, b: &Fe",
        "fn pow(",
        "fn to_bytes(",
        "fn double(",
        "fn add(&self, q: &Point",
    ] {
        let b = body(src, sig);
        let code: String = b.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
        for bad in [" if ", "match ", "&&", "||", " while ", "?", ".find(", "return", "break", "continue"] {
            assert!(!code.contains(bad), "{sig} contiene {bad:?}");
        }
    }
}
