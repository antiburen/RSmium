//! Cifrado de documentos de prueba con el manejador estandar (lado del escritor, ISO 32000-2
//! 7.6.4), sobre las mismas primitivas de CNG. Solo para generar PDF cifrados en las pruebas.

use rsm_sys::crypto::keys::{aes_cbc_encrypt, aes_cbc_raw, rc4_legacy_pdf};
use rsm_sys::crypto::{HashAlg, Hasher, hash};

pub const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C,
    0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

pub const ID0: &[u8] = b"0123456789abcdef";

fn md5(parts: &[&[u8]]) -> Vec<u8> {
    let mut h = Hasher::new(HashAlg::Md5).unwrap();
    for p in parts {
        h.update(p);
    }
    h.finish().unwrap()
}

fn padded(pw: &[u8]) -> Vec<u8> {
    let n = pw.len().min(32);
    let mut v = pw[..n].to_vec();
    v.extend_from_slice(&PAD[..32 - n]);
    v
}

pub fn hex(b: &[u8]) -> String {
    let s: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("<{s}>")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rc4R3,
    Aes128R4,
    /// V 4 con RC4 de 40 bits: la clave de los objetos sale de la del archivo extendida con
    /// ceros a 16 bytes, como hacen los escritores reales que pdf.js y Acrobat aceptan.
    Rc4V4Short,
    Aes256R6,
}

pub struct Enc {
    pub kind: Kind,
    key: Vec<u8>,
    /// Diccionario `/Encrypt` listo para escribir.
    pub dict: String,
}

fn hash_r6(pw: &[u8], salt: &[u8], udata: &[u8]) -> Vec<u8> {
    let mut k = hash(HashAlg::Sha256, &[pw, salt, udata].concat()).unwrap();
    let mut round = 0u32;
    loop {
        let k1 = [pw, &k[..], udata].concat().repeat(64);
        let e = aes_cbc_raw(&k[..16], &k[16..32], &k1, true).unwrap();
        let alg = match e[..16].iter().map(|&b| b as u32).sum::<u32>() % 3 {
            0 => HashAlg::Sha256,
            1 => HashAlg::Sha384,
            _ => HashAlg::Sha512,
        };
        k = hash(alg, &e).unwrap();
        round += 1;
        if round >= 64 && (*e.last().unwrap() as u32) <= round - 32 {
            break;
        }
    }
    k.truncate(32);
    k
}

impl Enc {
    pub fn new(kind: Kind, user: &[u8], owner: &[u8]) -> Enc {
        if kind == Kind::Aes256R6 {
            let key: Vec<u8> = (0..32).map(|i| i as u8 * 7 + 3).collect();
            let (vs, ks, ovs, oks) = (b"vsalt123", b"ksalt123", b"ovsalt12", b"oksalt12");
            let u = [&hash_r6(user, vs, &[])[..], vs, ks].concat();
            let ue = aes_cbc_raw(&hash_r6(user, ks, &[]), &[0; 16], &key, true).unwrap();
            let o = [&hash_r6(owner, ovs, &u)[..], ovs, oks].concat();
            let oe = aes_cbc_raw(&hash_r6(owner, oks, &u), &[0; 16], &key, true).unwrap();
            let dict = format!(
                "<< /Filter /Standard /V 5 /R 6 /Length 256 /CF << /StdCF << /CFM /AESV3 /AuthEvent /DocOpen /Length 32 >> >> /StmF /StdCF /StrF /StdCF /P -4 /O {} /U {} /OE {} /UE {} /Perms <00000000000000000000000000000000> >>",
                hex(&o),
                hex(&u),
                hex(&oe),
                hex(&ue)
            );
            return Enc { kind, key, dict };
        }
        let (r, v, len) = match kind {
            Kind::Rc4R3 => (3, 2, 16usize),
            Kind::Rc4V4Short => (4, 4, 5usize),
            _ => (4, 4, 16usize),
        };
        let p: i32 = -4;
        // Algoritmo 3: /O.
        let mut ok = md5(&[&padded(owner)]);
        for _ in 0..50 {
            ok = md5(&[&ok]);
        }
        ok.truncate(len);
        let mut o = rc4_legacy_pdf(&ok, &padded(user)).unwrap();
        for i in 1..=19u8 {
            let k: Vec<u8> = ok.iter().map(|b| b ^ i).collect();
            o = rc4_legacy_pdf(&k, &o).unwrap();
        }
        // Algoritmo 2: clave del archivo.
        let mut key = md5(&[&padded(user), &o, &p.to_le_bytes(), ID0]);
        for _ in 0..50 {
            key = md5(&[&key[..len]]);
        }
        key.truncate(len);
        // Algoritmo 5: /U.
        let mut u = rc4_legacy_pdf(&key, &md5(&[&PAD, ID0])).unwrap();
        for i in 1..=19u8 {
            let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
            u = rc4_legacy_pdf(&k, &u).unwrap();
        }
        u.extend_from_slice(&[0xAB; 16]);
        let cf = match kind {
            Kind::Aes128R4 => "/CF << /StdCF << /CFM /AESV2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF",
            Kind::Rc4V4Short => "/CF << /StdCF << /CFM /V2 /Length 5 >> >> /StmF /StdCF /StrF /StdCF",
            _ => "",
        };
        if kind == Kind::Rc4V4Short {
            key.resize(16, 0);
        }
        let dict = format!("<< /Filter /Standard /V {v} /R {r} /Length {} {cf} /P {p} /O {} /U {} >>", len * 8, hex(&o), hex(&u));
        Enc { kind, key, dict }
    }

    fn object_key(&self, num: u32, generation: u16) -> Vec<u8> {
        if self.kind == Kind::Aes256R6 {
            return self.key.clone();
        }
        let salt: &[u8] = if self.kind == Kind::Aes128R4 { b"sAlT" } else { b"" };
        let mut k = md5(&[&self.key, &num.to_le_bytes()[..3], &generation.to_le_bytes(), salt]);
        k.truncate((self.key.len() + 5).min(16));
        k
    }

    /// Cifra los bytes de una cadena o un stream del objeto `num 0`.
    pub fn data(&self, num: u32, d: &[u8]) -> Vec<u8> {
        let k = self.object_key(num, 0);
        match self.kind {
            Kind::Rc4R3 | Kind::Rc4V4Short => rc4_legacy_pdf(&k, d).unwrap(),
            _ => {
                let iv = [0x5Au8; 16];
                [&iv[..], &aes_cbc_encrypt(&k, &iv, d).unwrap()].concat()
            }
        }
    }

    /// Cadena cifrada lista para escribir.
    pub fn string(&self, num: u32, s: &[u8]) -> String {
        hex(&self.data(num, s))
    }
}
