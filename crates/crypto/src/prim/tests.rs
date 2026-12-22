//! Vectores de las normas (cada uno con su origen) y comparacion con CNG sobre datos variados.

use super::*;
use rsm_sys::crypto::HashAlg;

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn a<const N: usize>(v: Vec<u8>) -> [u8; N] {
    v.try_into().unwrap()
}

/// Bytes deterministas (xorshift) para las comparaciones.
fn datos(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[test]
fn sha2_fips_180() {
    // FIPS 180-4, ejemplos de NIST (tambien en RFC 6234, 8.5).
    assert_eq!(Sha256::digest(b"abc").to_vec(), hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    assert_eq!(Sha256::digest(b"").to_vec(), hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
    assert_eq!(
        Sha256::digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").to_vec(),
        hex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")
    );
    assert_eq!(HashKind::Sha384.digest(b"abc"), hex("cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"));
    assert_eq!(
        HashKind::Sha512.digest(b"abc"),
        hex("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")
    );
    // Un millon de 'a' (FIPS 180-2, apendice B.3).
    let mut h = Sha256::new();
    for _ in 0..1000 {
        h.update(&[b'a'; 1000]);
    }
    assert_eq!(h.finish().to_vec(), hex("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"));
}

#[test]
fn sha2_igual_que_cng_y_por_trozos() {
    for (kind, sys) in [(HashKind::Sha256, HashAlg::Sha256), (HashKind::Sha384, HashAlg::Sha384), (HashKind::Sha512, HashAlg::Sha512)] {
        for len in (0..300).chain([511, 512, 513, 1000, 4096]) {
            let d = datos(len as u64 + 7, len);
            let want = rsm_sys::crypto::hash(sys, &d).unwrap();
            assert_eq!(kind.digest(&d), want, "{kind:?} {len}");
            // Por trozos y clonando a medias: el clon sigue por su cuenta.
            let mut h = Hasher::new(kind);
            let cut = len / 3;
            h.update(&d[..cut]);
            let mut c = h.clone();
            h.update(&d[cut..]);
            assert_eq!(h.finish(), want);
            c.update(&d[cut..]);
            assert_eq!(c.finish(), want);
        }
    }
}

#[test]
fn hmac_rfc_4231() {
    // RFC 4231, caso 1.
    let k = [0x0b; 20];
    assert_eq!(hmac(HashKind::Sha256, &k, b"Hi There"), hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"));
    assert_eq!(
        hmac(HashKind::Sha384, &k, b"Hi There"),
        hex("afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6")
    );
    assert_eq!(
        hmac(HashKind::Sha512, &k, b"Hi There"),
        hex("87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854")
    );
    // Claves de todas las longitudes alrededor del bloque, contra CNG.
    for (kind, sys) in [(HashKind::Sha256, HashAlg::Sha256), (HashKind::Sha384, HashAlg::Sha384), (HashKind::Sha512, HashAlg::Sha512)] {
        for klen in [0, 1, 31, 32, 63, 64, 65, 127, 128, 129, 300] {
            let key = datos(klen as u64 + 99, klen);
            let msg = datos(5, 77);
            assert_eq!(hmac(kind, &key, &msg), rsm_sys::crypto::keys::hmac(sys, &key, &msg).unwrap(), "{kind:?} {klen}");
        }
    }
}

#[test]
fn hkdf_rfc_5869() {
    // RFC 5869, A.1.
    let ikm = [0x0b; 22];
    let salt = hex("000102030405060708090a0b0c");
    let info = hex("f0f1f2f3f4f5f6f7f8f9");
    let prk = hkdf_extract(HashKind::Sha256, &salt, &ikm);
    assert_eq!(prk, hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"));
    assert_eq!(
        hkdf_expand(HashKind::Sha256, &prk, &info, 42).unwrap(),
        hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
    );
    // A.3: sin sal ni info.
    let prk = hkdf_extract(HashKind::Sha256, &[], &ikm);
    assert_eq!(prk, hex("19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04"));
    assert_eq!(
        hkdf_expand(HashKind::Sha256, &prk, &[], 42).unwrap(),
        hex("8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8")
    );
    assert!(hkdf_expand(HashKind::Sha256, &prk, &[], 255 * 32 + 1).is_none());
    assert_eq!(hkdf_expand(HashKind::Sha256, &prk, &[], 255 * 32).unwrap().len(), 255 * 32);
}

#[test]
fn programa_de_claves_rfc_8448() {
    // RFC 8448, 3 (apreton de manos simple de 1-RTT): claves X25519 y primeros secretos.
    let client = X25519Key::from_secret(a(hex("49af42ba7f7994852d713ef2784bcbcaa7911de26adc5642cb634540e7ea5005")));
    assert_eq!(client.public().to_vec(), hex("99381de560e4bd43d23d8e435a7dbafeb3c06e51c13cae4d5413691e529aaf2c"));
    let server_pub = a(hex("c9828876112095fe66762bdbf7c672e156d6cc253b833df1dd69b1b04e751f0f"));
    let shared = client.agree(&server_pub).unwrap();
    assert_eq!(shared.to_vec(), hex("8bd4054fb55b9d63fdfbacf9f04b9f0d35e6d63f537563efd46272900f89492d"));
    let server = X25519Key::from_secret(a(hex("b1580eeadf6dd589b8ef4f2d5652578cc810e9980191ec8d058308cea216a21e")));
    assert_eq!(server.public(), server_pub);

    let h = HashKind::Sha256;
    let early = hkdf_extract(h, &[], &[0; 32]);
    assert_eq!(early, hex("33ad0a1c607ec03b09e6cd9893680ce210adf300aa1f2660e1b22e10f170f92a"));
    let derived = derive_secret(h, &early, b"derived", &h.digest(b"")).unwrap();
    assert_eq!(derived, hex("6f2615a108c702c5678f54fc9dbab69716c076189c48250cebeac3576c3611ba"));
    let hs = hkdf_extract(h, &derived, &shared);
    assert_eq!(hs, hex("1dc826e93606aa6fdc0aadc12f741b01046aa6b99f691ed221a9f0ca043fbeac"));
}

#[test]
fn expand_label_limites() {
    let s = [1u8; 32];
    assert!(hkdf_expand_label(HashKind::Sha256, &s, &[b'a'; hkdf::MAX_LABEL], b"", 16).is_some());
    assert!(hkdf_expand_label(HashKind::Sha256, &s, &[b'a'; hkdf::MAX_LABEL + 1], b"", 16).is_none());
    assert!(hkdf_expand_label(HashKind::Sha256, &s, b"key", &[0; 256], 16).is_none());
}

#[test]
fn x25519_rechaza_orden_pequeno() {
    let k = X25519Key::from_secret([7; 32]);
    assert!(k.agree(&[0; 32]).is_none());
    // u = 1 es un punto de orden 4: con el escalar recortado (multiplo de 8) tambien da cero.
    let mut one = [0u8; 32];
    one[0] = 1;
    assert!(k.agree(&one).is_none());
}

#[test]
fn chacha20_rfc_8439() {
    let key: [u8; 32] = a((0u8..32).collect());
    // 2.3.2: bloque.
    let b = chacha::chacha20_block(&key, 1, &a(hex("000000090000004a00000000")));
    assert_eq!(
        b.to_vec(),
        hex("10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4ed2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e")
    );
    // 2.4.2: cifrado.
    let msg = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let mut d = msg.to_vec();
    chacha::chacha20_xor(&key, 1, &a(hex("000000000000004a00000000")), &mut d);
    assert_eq!(
        d,
        hex(
            "6e2e359a2568f98041ba0728dd0d6981e97e7aec1d4360c20a27afccfd9fae0bf91b65c5524733ab8f593dabcd62b3571639d624e65152ab8f530c359f0861d807ca0dbf500d6a6156a38e088a22b65e52bc514d16ccf806818ce91ab77937365af90bbf74a35be6b40b8eedf2785e42874d"
        )
    );
}

#[test]
fn poly1305_rfc_8439() {
    // 2.5.2.
    let key = a(hex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b"));
    let mut p = chacha::Poly1305::new(&key);
    p.update(b"Cryptographic Forum Research Group");
    assert_eq!(p.finish().to_vec(), hex("a8061dc1305136c6c22b8baf0c0127a9"));
    // Por trozos da lo mismo.
    let mut p = chacha::Poly1305::new(&key);
    for c in b"Cryptographic Forum Research Group".chunks(5) {
        p.update(c);
    }
    assert_eq!(p.finish().to_vec(), hex("a8061dc1305136c6c22b8baf0c0127a9"));
    // Calculado a mano: r = 2, s = 0 y un bloque de 0xff da 2^130 - 2, que reducido modulo p es 3.
    let mut k = [0u8; 32];
    k[0] = 2;
    let mut p = chacha::Poly1305::new(&k);
    p.update(&[0xff; 16]);
    assert_eq!(p.finish().to_vec(), hex("03000000000000000000000000000000"));
}

#[test]
fn chacha20_poly1305_rfc_8439() {
    // 2.8.2.
    let key: [u8; 32] = a((0x80u8..0xa0).collect());
    let nonce = a(hex("070000004041424344454647"));
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let msg = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let k = ChaCha20Poly1305::new(&key);
    let mut d = msg.to_vec();
    let tag = k.seal(&nonce, &aad, &mut d).unwrap();
    assert_eq!(
        d,
        hex(
            "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b6116"
        )
    );
    assert_eq!(tag.to_vec(), hex("1ae10b594f09e26a7e902ecbd0600691"));
    // Ida y vuelta; cualquier bit cambiado en texto, aad o etiqueta se rechaza sin descifrar.
    let ct = d.clone();
    assert!(k.open(&nonce, &aad, &mut d, &tag));
    assert_eq!(d, msg);
    for i in [0, 50, ct.len() - 1] {
        let mut bad = ct.clone();
        bad[i] ^= 1;
        assert!(!k.open(&nonce, &aad, &mut bad, &tag));
        assert_eq!(bad[i], ct[i] ^ 1, "no se descifra si falla");
    }
    let mut bad_aad = aad.clone();
    bad_aad[0] ^= 0x80;
    assert!(!k.open(&nonce, &bad_aad, &mut ct.clone(), &tag));
    let mut bad_tag = tag;
    bad_tag[15] ^= 1;
    assert!(!k.open(&nonce, &aad, &mut ct.clone(), &bad_tag));
}

#[test]
fn ghash_campo() {
    let one = 1u128;
    let x = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;
    let y = 0xdead_beef_0bad_f00d_1234_5678_9abc_def0u128;
    assert_eq!(gcm::gf_mul_for_tests(x, one), x);
    assert_eq!(gcm::gf_mul_for_tests(x, y), gcm::gf_mul_for_tests(y, x));
    // x^127 * x = x^128 = x^7 + x^2 + x + 1.
    assert_eq!(gcm::gf_mul_for_tests(1 << 127, 2), 0x87);
}

#[test]
fn aes_gcm_vectores_de_la_norma() {
    // McGrew y Viega, "The Galois/Counter Mode of Operation", casos 2 a 4 (los mismos de NIST).
    let k = AesGcm::new(&[0; 16]).unwrap();
    let mut d = vec![0u8; 16];
    let t = k.seal(&[0; 12], &[], &mut d).unwrap();
    assert_eq!(d, hex("0388dace60b6a392f328c2b971b2fe78"));
    assert_eq!(t.to_vec(), hex("ab6e47d42cec13bdf53a67b21257bddf"));
    let t = k.seal(&[0; 12], &[], &mut []).unwrap();
    assert_eq!(t.to_vec(), hex("58e2fccefa7e3061367f1d57a4e7455a"));

    let k = AesGcm::new(&hex("feffe9928665731c6d6a8f9467308308")).unwrap();
    let iv = a(hex("cafebabefacedbaddecaf888"));
    let p = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255");
    let c = hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985");
    let mut d = p.clone();
    let t = k.seal(&iv, &[], &mut d).unwrap();
    assert_eq!(d, c);
    assert_eq!(t.to_vec(), hex("4d5c2af327cd64a62cf35abd2ba6fab4"));
    let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let mut d = p[..60].to_vec();
    let t = k.seal(&iv, &aad, &mut d).unwrap();
    assert_eq!(d, c[..60]);
    assert_eq!(t.to_vec(), hex("5bc94fbc3221a5db94fae95ae7121a47"));
    assert!(k.open(&iv, &aad, &mut d, &t).unwrap());
    assert_eq!(d, p[..60]);
}

#[test]
fn aes_gcm_igual_que_cng() {
    for klen in [16, 32] {
        let key = datos(klen as u64, klen);
        let k = AesGcm::new(&key).unwrap();
        for (i, len) in [0usize, 1, 15, 16, 17, 255, 1000, 16 * 1024 + 7, 16 * 1024 * 2 + 3].into_iter().enumerate() {
            let iv: [u8; 12] = a(datos(i as u64 + 3, 12));
            let aad = datos(i as u64 + 11, i * 7);
            let msg = datos(i as u64 + 21, len);
            let (want, want_tag) = rsm_sys::crypto::keys::aes_gcm_encrypt(&key, &iv, &aad, &msg).unwrap();
            let mut d = msg.clone();
            let tag = k.seal(&iv, &aad, &mut d).unwrap();
            assert_eq!(d, want, "{klen} {len}");
            assert_eq!(tag, want_tag, "{klen} {len}");
            assert!(k.open(&iv, &aad, &mut d, &tag).unwrap());
            assert_eq!(d, msg);
            let mut bad = want.clone();
            let mut bt = tag;
            bt[0] ^= 1;
            assert!(!k.open(&iv, &aad, &mut bad, &bt).unwrap());
            assert_eq!(bad, want);
        }
    }
    assert!(AesGcm::new(&[0; 24]).is_err());
}

#[test]
fn aes_gcm_etiqueta_entera_y_prefijos() {
    // Cada byte (y cada bit de cada byte) de la etiqueta cuenta, con la completa y con un prefijo.
    for klen in [16, 24, 32] {
        let k = AesGcm::with_any_key(&datos(klen as u64, klen)).unwrap();
        for iv in [datos(5, 12), datos(6, 1), datos(7, 60)] {
            let msg = datos(9, 37);
            let mut ct = msg.clone();
            let tag = k.seal_iv(&iv, b"aad", &mut ct).unwrap();
            for len in [16, 12, 8, 4, 1] {
                let mut d = ct.clone();
                assert!(k.open_iv(&iv, b"aad", &mut d, &tag[..len]).unwrap(), "{klen} {len}");
                assert_eq!(d, msg);
                for i in 0..len {
                    for bit in 0..8 {
                        let mut t = tag;
                        t[i] ^= 1 << bit;
                        let mut d = ct.clone();
                        assert!(!k.open_iv(&iv, b"aad", &mut d, &t[..len]).unwrap(), "{klen} {len} {i} {bit}");
                        assert_eq!(d, ct, "datos tocados");
                    }
                }
            }
            // Una etiqueta vacia o de mas de 16 bytes nunca vale.
            let mut d = ct.clone();
            assert!(!k.open_iv(&iv, b"aad", &mut d, &[]).unwrap());
            let mut long = tag.to_vec();
            long.push(0);
            assert!(!k.open_iv(&iv, b"aad", &mut d, &long).unwrap());
        }
    }
}

#[test]
fn claves_aes_sin_realojar() {
    // La expansion de la clave va en un arreglo fijo: un Vec que crece dejaria copias de la clave
    // en la memoria que suelta al realojar.
    let b = body(include_str!("aes.rs"), "pub fn new(key: &[u8]) -> Option<Aes>");
    assert!(b.contains("[[0u8; 4]; 60]"), "{b}");
    for bad in [".to_vec()", "Vec<[u8; 4]>", "w.push(", "Vec::new()"] {
        assert!(!b.contains(bad), "{bad}");
    }
    assert!(b.contains("Vec::with_capacity(rounds + 1)"));
}

#[test]
fn aead_comun() {
    for alg in [AeadAlg::Aes128Gcm, AeadAlg::Aes256Gcm, AeadAlg::ChaCha20Poly1305] {
        let key = datos(1, alg.key_len());
        let k = Aead::new(alg, &key).unwrap();
        let mut d = b"registro".to_vec();
        let t = k.seal(&[9; 12], b"cabecera", &mut d).unwrap();
        assert_ne!(d, b"registro");
        assert!(!k.open(&[9; 12], b"cabecerA", &mut d.clone(), &t).unwrap());
        assert!(k.open(&[9; 12], b"cabecera", &mut d, &t).unwrap());
        assert_eq!(d, b"registro");
        assert!(Aead::new(alg, &key[1..]).is_err());
    }
}

fn spki_ec(curve: EcCurve, x: &[u8], y: &[u8]) -> Vec<u8> {
    let mut point = vec![4];
    point.extend_from_slice(x);
    point.extend_from_slice(y);
    let c = if curve == EcCurve::P256 { crate::pkix::OID_P256 } else { crate::pkix::OID_P384 };
    crate::pkix::spki(crate::pkix::OID_EC, Some((crate::der::OID, c)), &point)
}

pub(crate) fn raw_to_der(raw: &[u8]) -> Vec<u8> {
    let (r, s) = raw.split_at(raw.len() / 2);
    let mut b = Vec::new();
    crate::der::uint(r, &mut b);
    crate::der::uint(s, &mut b);
    crate::der::wrap(crate::der::SEQUENCE, &b)
}

#[test]
fn ecdsa_der() {
    use rsm_sys::crypto::keys as sys;
    for (curve, h) in [(EcCurve::P256, HashKind::Sha256), (EcCurve::P384, HashKind::Sha384), (EcCurve::P256, HashKind::Sha512)] {
        let k = sys::ec_generate(curve.sys()).unwrap();
        let key = PublicKey::from_spki(&spki_ec(curve, &k.x, &k.y)).unwrap();
        assert_eq!(key.bits(), curve.size() * 8);
        let msg = b"firmado por el servidor";
        let raw = sys::ecdsa_sign(curve.sys(), &k, &h.digest(msg)).unwrap();
        let der = raw_to_der(&raw);
        assert!(verify(&key, SigAlg::Ecdsa(h), msg, &der));
        assert!(!verify(&key, SigAlg::Ecdsa(h), b"otro mensaje", &der));
        // r || s en crudo, DER con basura detras o truncado: invalida.
        assert!(!verify(&key, SigAlg::Ecdsa(h), msg, &raw));
        let mut extra = der.clone();
        extra.push(0);
        assert!(!verify(&key, SigAlg::Ecdsa(h), msg, &extra));
        assert!(!verify(&key, SigAlg::Ecdsa(h), msg, &der[..der.len() - 1]));
        // Esquema RSA con clave EC.
        assert!(!verify(&key, SigAlg::RsaPss(h), msg, &der));
    }
    // Punto fuera de la curva.
    assert!(PublicKey::from_spki(&spki_ec(EcCurve::P256, &[1; 32], &[2; 32])).is_none());
}

#[test]
fn rsa_pkcs1_y_pss() {
    use rsm_sys::crypto::keys as sys;
    let k = sys::rsa_generate(2048).unwrap();
    let mut body = Vec::new();
    crate::der::uint(&k.n, &mut body);
    crate::der::uint(&k.e, &mut body);
    let spki = crate::pkix::spki(crate::pkix::OID_RSA, Some((crate::der::NULL, &[])), &crate::der::wrap(crate::der::SEQUENCE, &body));
    let key = PublicKey::from_spki(&spki).unwrap();
    assert_eq!(key.bits(), 2048);
    let msg = b"CertificateVerify";
    for h in [HashKind::Sha256, HashKind::Sha384, HashKind::Sha512] {
        let sys_h = match h {
            HashKind::Sha256 => HashAlg::Sha256,
            HashKind::Sha384 => HashAlg::Sha384,
            HashKind::Sha512 => HashAlg::Sha512,
        };
        let pss = sys::rsa_sign(&k, sys_h, &h.digest(msg), sys::RsaSignPad::Pss { salt: h.output_len() as u32 }).unwrap();
        assert!(verify(&key, SigAlg::RsaPss(h), msg, &pss));
        assert!(!verify(&key, SigAlg::RsaPkcs1(h), msg, &pss));
        assert!(!verify(&key, SigAlg::RsaPss(h), b"x", &pss));
        let p1 = sys::rsa_sign(&k, sys_h, &h.digest(msg), sys::RsaSignPad::Pkcs1).unwrap();
        assert!(verify(&key, SigAlg::RsaPkcs1(h), msg, &p1));
        assert!(!verify(&key, SigAlg::RsaPss(h), msg, &p1));
        // Firma de otra longitud que el modulo.
        assert!(!verify(&key, SigAlg::RsaPkcs1(h), msg, &p1[1..]));
        assert!(!verify(&key, SigAlg::Ecdsa(h), msg, &p1));
    }
    // Sin el NULL de los parametros, exponente par o modulo pequeno: no se acepta.
    let no_null = crate::pkix::spki(crate::pkix::OID_RSA, None, &crate::der::wrap(crate::der::SEQUENCE, &body));
    assert!(PublicKey::from_spki(&no_null).is_none());
    let mut even = Vec::new();
    crate::der::uint(&k.n, &mut even);
    crate::der::uint(&[0x01, 0x00, 0x00], &mut even);
    let s = crate::pkix::spki(crate::pkix::OID_RSA, Some((crate::der::NULL, &[])), &crate::der::wrap(crate::der::SEQUENCE, &even));
    assert!(PublicKey::from_spki(&s).is_none());
    let mut small = Vec::new();
    crate::der::uint(&k.n[..64], &mut small);
    crate::der::uint(&k.e, &mut small);
    let s = crate::pkix::spki(crate::pkix::OID_RSA, Some((crate::der::NULL, &[])), &crate::der::wrap(crate::der::SEQUENCE, &small));
    assert!(PublicKey::from_spki(&s).is_none());
}

#[test]
fn ecdh_p256_p384() {
    for curve in [EcCurve::P256, EcCurve::P384] {
        let a = EcdhKey::generate(curve).unwrap();
        let b = EcdhKey::generate(curve).unwrap();
        let s1 = a.agree(&b.public()).unwrap();
        let s2 = b.agree(&a.public()).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(s1.len(), curve.size());
        let mut bad = b.public();
        bad[5] ^= 1;
        assert!(a.agree(&bad).is_none());
        let mut compressed = b.public()[..1 + curve.size()].to_vec();
        compressed[0] = 2;
        assert!(a.agree(&compressed).is_none());
    }
}

#[test]
fn entradas_al_azar_sin_panico() {
    // Firmas y claves hostiles: nunca panico.
    let k = rsm_sys::crypto::keys::ec_generate(EcCurve::P256.sys()).unwrap();
    let key = PublicKey::from_spki(&spki_ec(EcCurve::P256, &k.x, &k.y)).unwrap();
    for i in 0..2000u64 {
        let d = datos(i, (i % 120) as usize);
        let _ = PublicKey::from_spki(&d);
        assert!(!verify(&key, SigAlg::Ecdsa(HashKind::Sha256), b"m", &d));
    }
}

/// Cuerpo de la funcion que empieza por `sig` (hasta su llave de cierre).
fn body<'a>(src: &'a str, sig: &str) -> &'a str {
    let start = src.find(sig).unwrap_or_else(|| panic!("no esta {sig}"));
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

/// Revision mecanica de lo que maneja secretos: sin ramas, cortocircuitos ni salidas tempranas.
#[test]
fn secretos_sin_ramas() {
    let files = [
        (include_str!("sha2.rs"), &["fn compress256(", "fn compress512("][..]),
        (include_str!("chacha.rs"), &["fn quarter(", "pub fn chacha20_block(", "fn block(&mut self"][..]),
        (include_str!("gcm.rs"), &["fn clmul32(", "fn clmul64(", "fn gf_mul(", "fn update_padded("][..]),
        (
            include_str!("aes.rs"),
            &[
                "fn sbox(",
                "fn sub_bytes(",
                "fn shift_rows(",
                "fn rot_row1(",
                "fn rot_row2(",
                "fn mix_columns(",
                "fn transpose8(",
                "fn pack(",
                "fn unpack(",
                "fn sub_word(",
                "fn encrypt4(",
                "fn decrypt4(",
                "fn xtime(",
                "fn inv_linear(",
                "fn xor_63(",
                "fn inv_sub_bytes(",
                "fn inv_shift_rows(",
                "fn inv_mix_columns(",
            ][..],
        ),
    ];
    for (src, sigs) in files {
        for sig in sigs {
            let b = body(src, sig);
            let code: String = b.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
            for bad in [" if ", "match ", "&&", "||", " while ", "?", ".find(", "return", "break", "continue"] {
                assert!(!code.contains(bad), "{sig} contiene {bad:?}");
            }
        }
    }
    // La reduccion final de Poly1305 elige con mascara: su unica rama es la del bloque parcial (que
    // depende de la longitud, que es publica).
    let fin = body(include_str!("chacha.rs"), "pub fn finish(mut self) -> [u8; 16]");
    assert_eq!(fin.matches(" if ").count(), 1);
    assert!(fin.contains("if self.n > 0"));
}

/// El AES propio contra el de CNG: claves de 128, 192 y 256 bits y entradas de 1 a 9 bloques.
#[test]
fn aes_igual_que_cng() {
    for klen in [16, 24, 32] {
        for i in 0..20u64 {
            let key = datos(i * 31 + klen as u64, klen);
            let blocks = 1 + (i as usize % 9);
            let msg = datos(i + 101, 16 * blocks);
            let want = rsm_sys::crypto::keys::AesEcb::new(&key).unwrap().encrypt(&msg).unwrap();
            let mut got = msg.clone();
            assert!(super::Aes::new(&key).unwrap().encrypt_blocks(&mut got));
            assert_eq!(got, want, "{klen} {i}");
            // Descifrar lo cifrado por CNG, y comparar con lo que descifra CNG.
            let mut back = want.clone();
            assert!(super::Aes::new(&key).unwrap().decrypt_blocks(&mut back));
            assert_eq!(back, msg, "descifrar {klen} {i}");
            let other = datos(i + 307, 16 * blocks);
            let mut mine = other.clone();
            assert!(super::Aes::new(&key).unwrap().decrypt_blocks(&mut mine));
            assert_eq!(mine, rsm_sys::crypto::keys::AesEcb::new(&key).unwrap().decrypt(&other).unwrap(), "descifrar al azar {klen} {i}");
        }
    }
}
