use super::*;

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn aes_ecb_fips197() {
    let k = hex("000102030405060708090a0b0c0d0e0f");
    let e = AesEcb::new(&k).unwrap();
    let c = e.encrypt(&hex("00112233445566778899aabbccddeeff")).unwrap();
    assert_eq!(c, hex("69c4e0d86a7b0430d8cdb78070b4c55a"));
    assert_eq!(e.decrypt(&c).unwrap(), hex("00112233445566778899aabbccddeeff"));
    assert!(e.encrypt(&[0; 15]).is_err());
    assert!(AesEcb::new(&k[..15]).is_err());
}

#[test]
fn aes_cbc_ida_y_vuelta_y_relleno() {
    let k = [7u8; 32];
    let iv = [9u8; 16];
    for n in [0usize, 1, 15, 16, 17, 100] {
        let p: Vec<u8> = (0..n as u8).collect();
        let c = aes_cbc_encrypt(&k, &iv, &p).unwrap();
        assert_eq!(c.len(), (n / 16 + 1) * 16);
        assert_eq!(aes_cbc_decrypt(&k, &iv, &c).unwrap(), p);
    }
    // Relleno roto: error.
    let mut c = aes_cbc_encrypt(&k, &iv, b"hola").unwrap();
    c[15] ^= 1;
    assert!(aes_cbc_decrypt(&k, &iv, &c).is_err());
    assert!(aes_cbc_decrypt(&k, &iv, &[]).is_err());
}

#[test]
fn aes_cbc_raw_sp800_38a() {
    // NIST SP 800-38A, F.2.1 y F.2.2 (CBC-AES128), dos bloques.
    let k = hex("2b7e151628aed2a6abf7158809cf4f3c");
    let iv = hex("000102030405060708090a0b0c0d0e0f");
    let p = hex("6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51");
    let c = hex("7649abac8119b246cee98e9b12e9197d 5086cb9b507219ee95db113a917678b2");
    assert_eq!(aes_cbc_raw(&k, &iv, &p, true).unwrap(), c);
    assert_eq!(aes_cbc_raw(&k, &iv, &c, false).unwrap(), p);
    assert_eq!(aes_cbc_raw(&k, &iv, &[], false).unwrap(), Vec::<u8>::new());
    assert!(aes_cbc_raw(&k, &iv, &p[..17], false).is_err());
    assert!(aes_cbc_raw(&k, &iv[..15], &p, false).is_err());
}

#[test]
fn rc4_legacy_rfc6229() {
    // RFC 6229, clave de 40 bits 0x0102030405: los primeros 16 bytes del flujo.
    let ks = rc4_legacy_pdf(&hex("0102030405"), &[0u8; 16]).unwrap();
    assert_eq!(ks, hex("b2396305f03dc027ccc3524a0a1118a8"));
    // Clave de 128 bits 0x0102...10: desplazamiento 0.
    let k: Vec<u8> = (1..=16).collect();
    assert_eq!(rc4_legacy_pdf(&k, &[0u8; 16]).unwrap(), hex("9ac7cc9a609d1ef7b2932899cde41b97"));
    // Simetrico, y claves fuera de rango rechazadas.
    let c = rc4_legacy_pdf(&k, b"texto").unwrap();
    assert_eq!(rc4_legacy_pdf(&k, &c).unwrap(), b"texto");
    assert!(rc4_legacy_pdf(&k[..4], b"x").is_err());
    assert!(rc4_legacy_pdf(&[0; 17], b"x").is_err());
}

#[test]
fn aes_gcm_vector_nist() {
    // Caso 4 de la especificacion de GCM (McGrew y Viega).
    let k = hex("feffe9928665731c6d6a8f9467308308");
    let iv = hex("cafebabefacedbaddecaf888");
    let p = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
    let a = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let (c, t) = aes_gcm_encrypt(&k, &iv, &a, &p).unwrap();
    assert_eq!(c, hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091"));
    assert_eq!(t.to_vec(), hex("5bc94fbc3221a5db94fae95ae7121a47"));
    assert_eq!(aes_gcm_decrypt(&k, &iv, &a, &c, &t).unwrap(), p);
    let mut t2 = t;
    t2[0] ^= 1;
    assert!(aes_gcm_decrypt(&k, &iv, &a, &c, &t2).is_err());
    // Sin datos ni AAD.
    let (c, _) = aes_gcm_encrypt(&k, &iv, &[], &[]).unwrap();
    assert!(c.is_empty());
}

#[test]
fn hmac_rfc4231() {
    let k = [0x0bu8; 20];
    assert_eq!(hmac(HashAlg::Sha256, &k, b"Hi There").unwrap(), hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"));
    // Clave vacia.
    assert_eq!(hmac(HashAlg::Sha256, &[], b"").unwrap().len(), 32);
}

#[test]
fn pbkdf2_rfc6070() {
    let mut out = [0u8; 20];
    pbkdf2(HashAlg::Sha1, b"password", b"salt", 2, &mut out).unwrap();
    assert_eq!(out.to_vec(), hex("ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"));
    // Contrasena y sal vacias.
    pbkdf2(HashAlg::Sha256, b"", b"", 1, &mut out).unwrap();
    assert!(pbkdf2(HashAlg::Sha256, b"x", b"", 0, &mut out).is_err());
}

/// Varios bloques de salida y una contrasena mas larga que el bloque del resumen (HMAC la
/// resume). Los valores son de otra implementacion (`hashlib` de Python).
#[test]
fn pbkdf2_long_password_and_output() {
    for (alg, want) in [
        (
            HashAlg::Sha1,
            "f5a44a9c3258342be0d1a1450208bf3880e5aa11348dd4a92b5ecba2cf5f9cec84f53828a681bbecc116607b56d3648afbcd3102b9242c101a55d86a22fc23460e76e8c0ae8062d9a76f8cf7096eba6a0fcb1158efe5eb28f386c632f80e3fd69c9bf31a",
        ),
        (
            HashAlg::Sha256,
            "f5481d74a2cd1a880a01c797fcba7c9daebc692dc0bfef80710bf93507719d09028c3b29794a1aca2a58edcf368b79ceed31af4aefa82b6967e0e5280cc445ffbcaa2d8c0c76b0660853965bcadd6a173affcb3531d46b94c67fe079773cf06973df316f",
        ),
        (
            HashAlg::Sha384,
            "5ca4ebe9c6a6a4fca8077b1cd30db360dc1a4d0a24a595f6f39b10638b454326ce62b79df96ceb4221562cf310dfc23b18c42ef7ca8c4cd87d2458acb27ed53f694f97d93a0fe652e463a421c4f1917892dbb122f35b1159b5a336f4ea4890810a8267da",
        ),
        (
            HashAlg::Sha512,
            "fd54ec8b745bc3b29743b7bc3766a90315c351e3d29c8e865e2693d61e4bcf728c0909dcf6b0af3d38f975c38254d1da6a142f0f652e487126c2ab9d90ec39ac6a2d8b0d9bde40fd97abe0ea417296252a95df8b982a0b15b1dc2a81ef6057dcfae15268",
        ),
    ] {
        let mut out = [0u8; 100];
        pbkdf2(alg, &[b'k'; 200], b"salt", 1000, &mut out).unwrap();
        assert_eq!(out.to_vec(), hex(want), "{alg:?}");
    }
}

/// Cortado, no deja nada de la clave a medias.
#[test]
fn pbkdf2_stops_when_asked() {
    let asked = std::cell::Cell::new(0);
    let third = || {
        asked.set(asked.get() + 1);
        asked.get() == 3
    };
    let mut out = [7u8; 64];
    assert!(!pbkdf2_stoppable(HashAlg::Sha256, b"k", b"s", u64::MAX, &mut out, &third).unwrap());
    assert_eq!((asked.get(), out), (3, [0; 64]));
    assert!(pbkdf2_stoppable(HashAlg::Sha256, b"k", b"s", 0, &mut out, &third).is_err());
}

#[test]
fn ecdsa_y_ecdh() {
    for c in [Curve::P256, Curve::P384, Curve::P521] {
        let k = ec_generate(c).unwrap();
        assert_eq!((k.d.len(), k.x.len(), k.y.len()), (c.size(), c.size(), c.size()));
        assert!(ec_public_valid(c, &k.x, &k.y));
        let mut y2 = k.y.clone();
        y2[c.size() - 1] ^= 1;
        assert!(!ec_public_valid(c, &k.x, &y2));
        let again = ec_public_from_private(c, &k.d).unwrap();
        assert_eq!((again.x.clone(), again.y.clone()), (k.x.clone(), k.y.clone()));
        for dl in [20usize, 32, 48, 64] {
            let digest = vec![0x5a; dl];
            let s = ecdsa_sign(c, &k, &digest).unwrap();
            assert_eq!(s.len(), 2 * c.size());
            assert!(ecdsa_verify(c, &k.x, &k.y, &digest, &s).unwrap());
            let mut bad = s.clone();
            bad[3] ^= 1;
            assert!(!ecdsa_verify(c, &k.x, &k.y, &digest, &bad).unwrap());
        }
        let other = ec_generate(c).unwrap();
        let s1 = ecdh(c, &k, &other.x, &other.y).unwrap();
        let s2 = ecdh(c, &other, &k.x, &k.y).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(s1.len(), c.size());
    }
}

#[test]
fn rsa_firma_y_oaep() {
    let k = rsa_generate(2048).unwrap();
    assert_eq!(k.e, vec![1, 0, 1]);
    assert_eq!(k.n.len(), 256);
    assert!(rsa_private_valid(&k));
    let public = RsaPublic { n: k.n.clone(), e: k.e.clone() };
    let digest = super::super::hash(HashAlg::Sha256, b"hola").unwrap();
    for pad in [RsaSignPad::Pkcs1, RsaSignPad::Pss { salt: 32 }, RsaSignPad::Pss { salt: 0 }] {
        let s = rsa_sign(&k, HashAlg::Sha256, &digest, pad).unwrap();
        assert_eq!(s.len(), 256);
        assert!(rsa_verify(&public, HashAlg::Sha256, &digest, &s, pad).unwrap());
        let mut bad = s.clone();
        bad[10] ^= 1;
        assert!(!rsa_verify(&public, HashAlg::Sha256, &digest, &bad, pad).unwrap());
        assert!(!rsa_verify(&public, HashAlg::Sha256, &digest, &s[1..], pad).unwrap());
    }
    let c = rsa_oaep_encrypt(&public, HashAlg::Sha1, b"etiqueta", b"secreto").unwrap();
    assert_eq!(rsa_oaep_decrypt(&k, HashAlg::Sha1, b"etiqueta", &c).unwrap(), b"secreto");
    assert!(rsa_oaep_decrypt(&k, HashAlg::Sha1, b"otra", &c).is_err());
    let c = rsa_oaep_encrypt(&public, HashAlg::Sha256, b"", b"").unwrap();
    assert_eq!(rsa_oaep_decrypt(&k, HashAlg::Sha256, b"", &c).unwrap(), b"");
}

#[test]
fn aes_gcm_vector_iv_largo() {
    // Caso 6 de la especificacion de GCM: vector de inicio de 60 bytes.
    let k = hex("feffe9928665731c6d6a8f9467308308");
    let iv = hex("9313225df88406e555909c5aff5269aa6a7a9538534f7da1e4c303d2a318a728c3c0c95156809539fcf0e2429a6b525416aedbf5a0de6a57a637b39b");
    let p = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
    let a = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let (c, t) = aes_gcm_encrypt(&k, &iv, &a, &p).unwrap();
    assert_eq!(c, hex("8ce24998625615b603a033aca13fb894be9112a5c3a211a8ba262a3cca7e2ca701e4a9a4fba43c90ccdcb281d48c7c6fd62875d2aca417034c34aee5"));
    assert_eq!(t.to_vec(), hex("619cc5aefffe0bfa462af43c1699d050"));
}
