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
fn x25519_rfc7748() {
    let a: [u8; 32] = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a").try_into().unwrap();
    let apub = hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let b: [u8; 32] = hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb").try_into().unwrap();
    let bpub: [u8; 32] = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f").try_into().unwrap();
    assert_eq!(x25519_public(&a).unwrap().to_vec(), apub);
    assert_eq!(x25519(&a, &bpub).unwrap().to_vec(), hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"));
    let _ = b;
    let (p, q) = x25519_generate().unwrap();
    assert_eq!(x25519_public(&p).unwrap(), q);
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
