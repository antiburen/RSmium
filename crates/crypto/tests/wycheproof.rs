//! Suite externa: vectores de Wycheproof (C2SP) por la interfaz de WebCrypto de `rsm-crypto`, como los
//! usaria una pagina (importar, verificar, derivar, descifrar).
//!
//! No incluye ningun vector: lee la carpeta `testvectors_v1` de una copia local en `RSM_WYCHEPROOF_DIR`
//! (version fija en `pruebas/suites.txt`). Sin la variable no hace nada. Cada caso `valid` debe
//! funcionar y dar lo esperado, cada `invalid` debe fallar o dar otra cosa; `acceptable` vale de las
//! dos formas. Imprime `SUITE crypto-vectores <familia> <casos conformes>` para `cargo x suites`.
//! Las familias `tls-*` pasan por `rsm_crypto::prim`, la interfaz de TLS.
#![forbid(unsafe_code)]

use rsm_crypto::{Format, Hash, Jwk, KeyData, Normalized, Op, Usage, Usages, Value, prim};
use std::collections::BTreeMap;
use std::path::Path;

// ---- JSON minimo (solo para leer los vectores) ----

#[derive(Debug, Clone)]
enum J {
    Null,
    Bool,
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    fn s(&self, k: &str) -> &str {
        match self.get(k) {
            Some(J::Str(s)) => s,
            _ => "",
        }
    }
    fn n(&self, k: &str) -> u32 {
        match self.get(k) {
            Some(J::Num(n)) => *n as u32,
            _ => 0,
        }
    }
    fn arr(&self, k: &str) -> &[J] {
        match self.get(k) {
            Some(J::Arr(a)) => a,
            _ => &[],
        }
    }
    fn hex(&self, k: &str) -> Vec<u8> {
        hex(self.s(k))
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0)).collect()
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn value(&mut self, depth: u32) -> Option<J> {
        if depth > 64 {
            return None;
        }
        self.ws();
        let c = *self.s.get(self.i)?;
        match c {
            b'{' => {
                self.i += 1;
                let mut m = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Some(J::Obj(m));
                    }
                    let J::Str(k) = self.value(depth + 1)? else { return None };
                    self.ws();
                    self.i += 1; // ':'
                    let v = self.value(depth + 1)?;
                    m.push((k, v));
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Some(J::Arr(a));
                    }
                    a.push(self.value(depth + 1)?);
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'"' => {
                self.i += 1;
                let mut out = String::new();
                loop {
                    let c = *self.s.get(self.i)?;
                    self.i += 1;
                    match c {
                        b'"' => return Some(J::Str(out)),
                        b'\\' => {
                            let e = *self.s.get(self.i)?;
                            self.i += 1;
                            match e {
                                b'n' => out.push('\n'),
                                b't' => out.push('\t'),
                                b'u' => {
                                    let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                                    self.i += 4;
                                    out.push(char::from_u32(u32::from_str_radix(h, 16).ok()?).unwrap_or('?'));
                                }
                                c => out.push(c as char),
                            }
                        }
                        _ => {
                            let start = self.i - 1;
                            let mut end = self.i;
                            while end < self.s.len() && self.s[end] != b'"' && self.s[end] != b'\\' {
                                end += 1;
                            }
                            out.push_str(std::str::from_utf8(&self.s[start..end]).ok()?);
                            self.i = end;
                        }
                    }
                }
            }
            b't' => {
                self.i += 4;
                Some(J::Bool)
            }
            b'f' => {
                self.i += 5;
                Some(J::Bool)
            }
            b'n' => {
                self.i += 4;
                Some(J::Null)
            }
            _ => {
                let start = self.i;
                while self.i < self.s.len() && matches!(self.s[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok().map(J::Num)
            }
        }
    }
}

fn load(dir: &Path, file: &str) -> Option<J> {
    let text = std::fs::read(dir.join(file)).ok()?;
    P { s: &text, i: 0 }.value(0)
}

// ---- ayuda para WebCrypto ----

fn norm(op: Op, name: &str, members: Vec<(&'static str, Value)>) -> Normalized {
    let (alg, _) = rsm_crypto::dictionary(op, name).unwrap();
    let mut n = Normalized::new(alg);
    n.members = members;
    n
}

fn hash_of(s: &str) -> Option<Hash> {
    match s {
        "SHA-1" => Some(Hash::Sha1),
        "SHA-256" => Some(Hash::Sha256),
        "SHA-384" => Some(Hash::Sha384),
        "SHA-512" => Some(Hash::Sha512),
        _ => None,
    }
}

fn jwk_of(j: &J) -> Jwk {
    let mut k = Jwk::default();
    for name in rsm_crypto::jwk::STRING_MEMBERS {
        if let Some(J::Str(s)) = j.get(name)
            && let Some(f) = k.field_mut(name)
        {
            *f = Some(s.clone());
        }
    }
    k
}

fn import(format: Format, data: KeyData, n: &Normalized, usages: &[Usage]) -> Option<rsm_crypto::Key> {
    rsm_crypto::import_key(format, &data, n, false, Usages::from_list(usages)).ok()
}

/// Resultado de un caso: `Some(true)` si se comporto como pide el vector.
fn judge(result: &str, ok: bool) -> bool {
    match result {
        "valid" => ok,
        "invalid" => !ok,
        _ => true,
    }
}

#[derive(Default)]
struct Tally {
    pass: u64,
    fail: Vec<String>,
}

fn run_family(dir: &Path, files: &[&str], tally: &mut Tally, case: &mut dyn FnMut(&J, &J) -> Option<bool>) {
    for f in files {
        let Some(doc) = load(dir, f) else {
            tally.fail.push(format!("{f}: no se pudo leer"));
            continue;
        };
        for g in doc.arr("testGroups") {
            for t in g.arr("tests") {
                let Some(ok) = case(g, t) else { continue };
                if judge(t.s("result"), ok) {
                    tally.pass += 1;
                } else {
                    tally.fail.push(format!("{f} #{} ({}): {}", t.n("tcId"), t.s("result"), t.s("comment")));
                }
            }
        }
    }
}

#[test]
fn wycheproof() {
    let Ok(root) = std::env::var("RSM_WYCHEPROOF_DIR") else { return };
    let dir = Path::new(&root).join("testvectors_v1");
    let mut out: BTreeMap<&str, Tally> = BTreeMap::new();

    // ECDSA (firmas IEEE P1363, como las de WebCrypto).
    run_family(
        &dir,
        &[
            "ecdsa_secp256r1_sha256_p1363_test.json",
            "ecdsa_secp256r1_sha512_p1363_test.json",
            "ecdsa_secp384r1_sha384_p1363_test.json",
            "ecdsa_secp384r1_sha512_p1363_test.json",
            "ecdsa_secp521r1_sha512_p1363_test.json",
        ],
        out.entry("ecdsa").or_default(),
        &mut |g, t| {
            let jwk = jwk_of(g.get("publicKeyJwk")?);
            let curve = jwk.crv.clone()?;
            let imp = norm(Op::ImportKey, "ECDSA", vec![("namedCurve", Value::Str(curve))]);
            let key = import(Format::Jwk, KeyData::Jwk(Box::new(jwk)), &imp, &[Usage::Verify])?;
            let n = norm(Op::Verify, "ECDSA", vec![("hash", Value::Hash(hash_of(g.s("sha"))?))]);
            Some(rsm_crypto::verify(&n, &key, &t.hex("sig"), &t.hex("msg")).unwrap_or(false))
        },
    );

    // ECDH con claves JWK (los ficheros `webcrypto`).
    run_family(
        &dir,
        &["ecdh_secp256r1_webcrypto_test.json", "ecdh_secp384r1_webcrypto_test.json", "ecdh_secp521r1_webcrypto_test.json"],
        out.entry("ecdh").or_default(),
        &mut |g, t| {
            let curve = g.s("curve").to_string();
            let imp = norm(Op::ImportKey, "ECDH", vec![("namedCurve", Value::Str(curve))]);
            let ok = (|| {
                let public = import(Format::Jwk, KeyData::Jwk(Box::new(jwk_of(t.get("public")?))), &imp, &[])?;
                let private = import(Format::Jwk, KeyData::Jwk(Box::new(jwk_of(t.get("private")?))), &imp, &[Usage::DeriveBits])?;
                let n = norm(Op::DeriveBits, "ECDH", vec![("public", Value::Key(std::sync::Arc::new(public)))]);
                let s = rsm_crypto::derive_bits(&n, &private, None).ok()?;
                Some(s == t.hex("shared"))
            })();
            Some(ok == Some(true))
        },
    );

    // Ed25519.
    run_family(&dir, &["ed25519_test.json"], out.entry("ed25519").or_default(), &mut |g, t| {
        let pk = hex(g.get("publicKey")?.s("pk"));
        let n = norm(Op::ImportKey, "Ed25519", vec![]);
        let ok = (|| {
            let key = import(Format::Raw, KeyData::Bytes(pk), &n, &[Usage::Verify])?;
            rsm_crypto::verify(&norm(Op::Verify, "Ed25519", vec![]), &key, &t.hex("sig"), &t.hex("msg")).ok()
        })();
        Some(ok == Some(true))
    });

    // X25519: la privada en PKCS #8 y la publica en raw.
    run_family(&dir, &["x25519_test.json"], out.entry("x25519").or_default(), &mut |_, t| {
        let n = norm(Op::ImportKey, "X25519", vec![]);
        let ok = (|| {
            let mut p8 = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20];
            p8.extend_from_slice(&t.hex("private"));
            let private = import(Format::Pkcs8, KeyData::Bytes(p8), &n, &[Usage::DeriveBits])?;
            let public = import(Format::Raw, KeyData::Bytes(t.hex("public")), &n, &[])?;
            let d = norm(Op::DeriveBits, "X25519", vec![("public", Value::Key(std::sync::Arc::new(public)))]);
            Some(rsm_crypto::derive_bits(&d, &private, None).ok()? == t.hex("shared"))
        })();
        Some(ok == Some(true))
    });

    // HKDF.
    for (file, h) in
        [("hkdf_sha1_test.json", "SHA-1"), ("hkdf_sha256_test.json", "SHA-256"), ("hkdf_sha384_test.json", "SHA-384"), ("hkdf_sha512_test.json", "SHA-512")]
    {
        run_family(&dir, &[file], out.entry("hkdf").or_default(), &mut |_, t| {
            let imp = norm(Op::ImportKey, "HKDF", vec![]);
            let ok = (|| {
                let key = import(Format::Raw, KeyData::Bytes(t.hex("ikm")), &imp, &[Usage::DeriveBits])?;
                let n = norm(
                    Op::DeriveBits,
                    "HKDF",
                    vec![("hash", Value::Hash(hash_of(h)?)), ("info", Value::Bytes(t.hex("info"))), ("salt", Value::Bytes(t.hex("salt")))],
                );
                Some(rsm_crypto::derive_bits(&n, &key, Some(t.n("size").checked_mul(8)?)).ok()? == t.hex("okm"))
            })();
            Some(ok == Some(true))
        });
    }

    // HMAC: WebCrypto solo compara etiquetas completas; los grupos de etiquetas truncadas no aplican.
    for (file, h, bits) in [
        ("hmac_sha1_test.json", "SHA-1", 160),
        ("hmac_sha256_test.json", "SHA-256", 256),
        ("hmac_sha384_test.json", "SHA-384", 384),
        ("hmac_sha512_test.json", "SHA-512", 512),
    ] {
        run_family(&dir, &[file], out.entry("hmac").or_default(), &mut |g, t| {
            if g.n("tagSize") != bits {
                return None;
            }
            let imp = norm(Op::ImportKey, "HMAC", vec![("hash", Value::Hash(hash_of(h)?))]);
            let ok = (|| {
                let key = import(Format::Raw, KeyData::Bytes(t.hex("key")), &imp, &[Usage::Verify])?;
                rsm_crypto::verify(&norm(Op::Verify, "HMAC", vec![]), &key, &t.hex("tag"), &t.hex("msg")).ok()
            })();
            Some(ok == Some(true))
        });
    }

    // PBKDF2.
    for (file, h) in [
        ("pbkdf2_hmacsha1_test.json", "SHA-1"),
        ("pbkdf2_hmacsha256_test.json", "SHA-256"),
        ("pbkdf2_hmacsha384_test.json", "SHA-384"),
        ("pbkdf2_hmacsha512_test.json", "SHA-512"),
    ] {
        run_family(&dir, &[file], out.entry("pbkdf2").or_default(), &mut |_, t| {
            let imp = norm(Op::ImportKey, "PBKDF2", vec![]);
            let ok = (|| {
                let key = import(Format::Raw, KeyData::Bytes(t.hex("password")), &imp, &[Usage::DeriveBits])?;
                let n = norm(
                    Op::DeriveBits,
                    "PBKDF2",
                    vec![("hash", Value::Hash(hash_of(h)?)), ("iterations", Value::Num(t.n("iterationCount"))), ("salt", Value::Bytes(t.hex("salt")))],
                );
                Some(rsm_crypto::derive_bits(&n, &key, Some(t.n("dkLen").checked_mul(8)?)).ok()? == t.hex("dk"))
            })();
            Some(ok == Some(true))
        });
    }

    // RSA-OAEP (MGF1 con el mismo resumen, como en WebCrypto).
    run_family(
        &dir,
        &[
            "rsa_oaep_2048_sha1_mgf1sha1_test.json",
            "rsa_oaep_2048_sha256_mgf1sha256_test.json",
            "rsa_oaep_2048_sha384_mgf1sha384_test.json",
            "rsa_oaep_2048_sha512_mgf1sha512_test.json",
        ],
        out.entry("rsa-oaep").or_default(),
        &mut |g, t| {
            let imp = norm(Op::ImportKey, "RSA-OAEP", vec![("hash", Value::Hash(hash_of(g.s("sha"))?))]);
            let key = import(Format::Pkcs8, KeyData::Bytes(g.hex("privateKeyPkcs8")), &imp, &[Usage::Decrypt])?;
            let n = norm(Op::Decrypt, "RSA-OAEP", vec![("label", Value::Bytes(t.hex("label")))]);
            Some(rsm_crypto::decrypt(&n, &key, &t.hex("ct")).ok() == Some(t.hex("msg")))
        },
    );

    // RSA-PSS.
    run_family(
        &dir,
        &[
            "rsa_pss_2048_sha1_mgf1_20_test.json",
            "rsa_pss_2048_sha256_mgf1_0_test.json",
            "rsa_pss_2048_sha256_mgf1_32_test.json",
            "rsa_pss_2048_sha384_mgf1_48_test.json",
        ],
        out.entry("rsa-pss").or_default(),
        &mut |g, t| {
            let imp = norm(Op::ImportKey, "RSA-PSS", vec![("hash", Value::Hash(hash_of(g.s("sha"))?))]);
            let key = import(Format::Spki, KeyData::Bytes(g.hex("publicKeyDer")), &imp, &[Usage::Verify])?;
            let n = norm(Op::Verify, "RSA-PSS", vec![("saltLength", Value::Num(g.n("sLen")))]);
            Some(rsm_crypto::verify(&n, &key, &t.hex("sig"), &t.hex("msg")).unwrap_or(false))
        },
    );

    // RSASSA-PKCS1-v1_5.
    run_family(
        &dir,
        &["rsa_signature_2048_sha256_test.json", "rsa_signature_2048_sha384_test.json", "rsa_signature_2048_sha512_test.json"],
        out.entry("rsa-pkcs1").or_default(),
        &mut |g, t| {
            let imp = norm(Op::ImportKey, "RSASSA-PKCS1-v1_5", vec![("hash", Value::Hash(hash_of(g.s("sha"))?))]);
            let key = import(Format::Spki, KeyData::Bytes(g.hex("publicKeyDer")), &imp, &[Usage::Verify])?;
            Some(rsm_crypto::verify(&norm(Op::Verify, "RSASSA-PKCS1-v1_5", vec![]), &key, &t.hex("sig"), &t.hex("msg")).unwrap_or(false))
        },
    );

    // AES-GCM (descifrar con la etiqueta; la longitud de etiqueta del grupo).
    run_family(&dir, &["aes_gcm_test.json"], out.entry("aes-gcm").or_default(), &mut |g, t| {
        let imp = norm(Op::ImportKey, "AES-GCM", vec![]);
        let ok = (|| {
            let key = import(Format::Raw, KeyData::Bytes(t.hex("key")), &imp, &[Usage::Decrypt])?;
            let n = norm(
                Op::Decrypt,
                "AES-GCM",
                vec![("additionalData", Value::Bytes(t.hex("aad"))), ("iv", Value::Bytes(t.hex("iv"))), ("tagLength", Value::Num(g.n("tagSize")))],
            );
            let mut data = t.hex("ct");
            data.extend_from_slice(&t.hex("tag"));
            Some(rsm_crypto::decrypt(&n, &key, &data).ok()? == t.hex("msg"))
        })();
        Some(ok == Some(true))
    });

    // AES-CBC con relleno PKCS #7.
    run_family(&dir, &["aes_cbc_pkcs5_test.json"], out.entry("aes-cbc").or_default(), &mut |_, t| {
        let imp = norm(Op::ImportKey, "AES-CBC", vec![]);
        let ok = (|| {
            let key = import(Format::Raw, KeyData::Bytes(t.hex("key")), &imp, &[Usage::Decrypt])?;
            let n = norm(Op::Decrypt, "AES-CBC", vec![("iv", Value::Bytes(t.hex("iv")))]);
            Some(rsm_crypto::decrypt(&n, &key, &t.hex("ct")).ok()? == t.hex("msg"))
        })();
        Some(ok == Some(true))
    });

    // AES-KW: desenvolver como clave HMAC en raw (cualquier longitud multiplo de 8 bytes).
    run_family(&dir, &["aes_wrap_test.json"], out.entry("aes-kw").or_default(), &mut |_, t| {
        let imp = norm(Op::ImportKey, "AES-KW", vec![]);
        let ok = (|| {
            let kek = import(Format::Raw, KeyData::Bytes(t.hex("key")), &imp, &[Usage::UnwrapKey])?;
            let target = norm(Op::ImportKey, "HMAC", vec![("hash", Value::Hash(Hash::Sha256))]);
            let k = rsm_crypto::unwrap_key(Format::Raw, &t.hex("ct"), &kek, &norm(Op::UnwrapKey, "AES-KW", vec![]), &target, true, Usages::of(&[Usage::Sign]))
                .ok()?;
            let KeyData::Bytes(b) = &rsm_crypto::export_key(Format::Raw, &k).ok()? else { return None };
            Some(*b == t.hex("msg"))
        })();
        Some(ok == Some(true))
    });

    prim_families(&dir, &mut out);

    let mut total_fail = 0;
    for (family, t) in &out {
        println!("SUITE crypto-vectores {family} {}", t.pass);
        eprintln!("{family:10} {} conformes, {} no", t.pass, t.fail.len());
        for f in t.fail.iter().take(10) {
            eprintln!("    {f}");
        }
        total_fail += t.fail.len();
    }
    eprintln!("TOTAL {} conformes, {total_fail} no", out.values().map(|t| t.pass).sum::<u64>());
}

fn prim_kind(s: &str) -> Option<prim::HashKind> {
    match s {
        "SHA-256" => Some(prim::HashKind::Sha256),
        "SHA-384" => Some(prim::HashKind::Sha384),
        "SHA-512" => Some(prim::HashKind::Sha512),
        _ => None,
    }
}

/// Familias por `rsm_crypto::prim` (lo que usa TLS): solo los parametros de TLS 1.3 (nonce de 96 bits,
/// etiqueta de 128, sal de PSS del tamano del resumen); los demas grupos no aplican.
fn prim_families<'a>(dir: &Path, out: &mut BTreeMap<&'a str, Tally>) {
    let aead = |alg: prim::AeadAlg| {
        move |g: &J, t: &J| -> Option<bool> {
            if g.n("ivSize") != 96 || g.n("tagSize") != 128 || g.n("keySize") as usize != alg.key_len() * 8 {
                return None;
            }
            let ok = (|| {
                let k = prim::Aead::new(alg, &t.hex("key")).ok()?;
                let nonce: [u8; 12] = t.hex("iv").try_into().ok()?;
                let tag: [u8; 16] = t.hex("tag").try_into().ok()?;
                let mut d = t.hex("ct");
                Some(k.open(&nonce, &t.hex("aad"), &mut d, &tag).ok()? && d == t.hex("msg"))
            })();
            Some(ok == Some(true))
        }
    };
    run_family(dir, &["chacha20_poly1305_test.json"], out.entry("tls-chacha20-poly1305").or_default(), &mut aead(prim::AeadAlg::ChaCha20Poly1305));
    run_family(dir, &["aes_gcm_test.json"], out.entry("tls-aes-gcm").or_default(), &mut aead(prim::AeadAlg::Aes128Gcm));
    run_family(dir, &["aes_gcm_test.json"], out.entry("tls-aes-gcm").or_default(), &mut aead(prim::AeadAlg::Aes256Gcm));

    // ECDSA con firma DER, como en TLS y X.509.
    run_family(
        dir,
        &[
            "ecdsa_secp256r1_sha256_test.json",
            "ecdsa_secp256r1_sha512_test.json",
            "ecdsa_secp384r1_sha256_test.json",
            "ecdsa_secp384r1_sha384_test.json",
            "ecdsa_secp384r1_sha512_test.json",
        ],
        out.entry("tls-ecdsa").or_default(),
        &mut |g, t| {
            let key = prim::PublicKey::from_spki(&g.hex("publicKeyDer"));
            let h = prim_kind(g.s("sha"))?;
            Some(key.is_some_and(|k| prim::verify(&k, prim::SigAlg::Ecdsa(h), &t.hex("msg"), &t.hex("sig"))))
        },
    );

    let mut rsa = |files: &[&str], family: &'a str, pss: bool| {
        run_family(dir, files, out.entry(family).or_default(), &mut |g, t| {
            let h = prim_kind(g.s("sha"))?;
            if pss && (g.s("mgfSha") != g.s("sha") || g.n("sLen") as usize != h.output_len()) {
                return None;
            }
            let key = prim::PublicKey::from_spki(&g.hex("publicKeyDer"));
            let alg = if pss { prim::SigAlg::RsaPss(h) } else { prim::SigAlg::RsaPkcs1(h) };
            Some(key.is_some_and(|k| prim::verify(&k, alg, &t.hex("msg"), &t.hex("sig"))))
        });
    };
    rsa(
        &[
            "rsa_signature_2048_sha256_test.json",
            "rsa_signature_2048_sha384_test.json",
            "rsa_signature_2048_sha512_test.json",
            "rsa_signature_3072_sha256_test.json",
            "rsa_signature_3072_sha384_test.json",
            "rsa_signature_3072_sha512_test.json",
            "rsa_signature_4096_sha256_test.json",
            "rsa_signature_4096_sha384_test.json",
            "rsa_signature_4096_sha512_test.json",
        ],
        "tls-rsa-pkcs1",
        false,
    );
    rsa(
        &[
            "rsa_pss_2048_sha256_mgf1_32_test.json",
            "rsa_pss_2048_sha384_mgf1_48_test.json",
            "rsa_pss_3072_sha256_mgf1_32_test.json",
            "rsa_pss_4096_sha256_mgf1_32_test.json",
            "rsa_pss_4096_sha384_mgf1_48_test.json",
            "rsa_pss_4096_sha512_mgf1_64_test.json",
        ],
        "tls-rsa-pss",
        true,
    );

    for (file, h) in [("hkdf_sha256_test.json", "SHA-256"), ("hkdf_sha384_test.json", "SHA-384"), ("hkdf_sha512_test.json", "SHA-512")] {
        run_family(dir, &[file], out.entry("tls-hkdf").or_default(), &mut |_, t| {
            let k = prim_kind(h)?;
            let prk = prim::hkdf_extract(k, &t.hex("salt"), &t.hex("ikm"));
            Some(prim::hkdf_expand(k, &prk, &t.hex("info"), t.n("size") as usize).is_some_and(|o| o == t.hex("okm")))
        });
    }

    // HMAC con etiquetas completas o truncadas (se compara el prefijo).
    for (file, h) in [("hmac_sha256_test.json", "SHA-256"), ("hmac_sha384_test.json", "SHA-384"), ("hmac_sha512_test.json", "SHA-512")] {
        run_family(dir, &[file], out.entry("tls-hmac").or_default(), &mut |g, t| {
            let k = prim_kind(h)?;
            let bytes = g.n("tagSize") as usize / 8;
            let tag = prim::hmac(k, &t.hex("key"), &t.hex("msg"));
            Some(tag.get(..bytes) == Some(&t.hex("tag")[..]))
        });
    }

    // X25519 con el rechazo de TLS: un secreto todo ceros no se acepta.
    run_family(dir, &["x25519_test.json"], out.entry("tls-x25519").or_default(), &mut |_, t| {
        let private: [u8; 32] = t.hex("private").try_into().ok()?;
        let Ok(public) = <[u8; 32]>::try_from(t.hex("public")) else { return Some(false) };
        let shared = prim::X25519Key::from_secret(private).agree(&public);
        Some(shared.is_some_and(|s| s.to_vec() == t.hex("shared")))
    });
}
