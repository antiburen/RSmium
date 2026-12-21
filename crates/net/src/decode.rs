//! Descompresion en streaming de `Content-Encoding` (gzip, deflate, br, zstd) con tope de salida.

use crate::error::NetError;
use crate::headers::Headers;
use rsm_codec::{Decoder, Format};

/// Codificaciones encadenadas maximas (`Content-Encoding: gzip, br`).
const MAX_CODINGS: usize = 2;
/// Trozo de entrada que se da al descompresor de cada vez.
const FEED_SLICE: usize = 512;
/// Salida maxima de cada llamada a un descompresor: ninguna etapa guarda mas que esto (y lo que
/// se pasa, como mucho un bloque de zstd de 128 KiB) aunque la entrada sea una bomba.
pub(crate) const PIECE: usize = 256 << 10;

/// Cadena de descompresores; vacia si el cuerpo va sin codificar.
pub(crate) struct BodyDecoder {
    stages: Vec<Decoder>,
    /// Formato de cada etapa (mismo orden que `stages`).
    formats: Vec<Format>,
    limit: u64,
    produced: u64,
}

impl BodyDecoder {
    /// `limit`: bytes maximos del cuerpo ya descomprimido.
    pub(crate) fn new(headers: &Headers, limit: u64) -> Result<BodyDecoder, NetError> {
        let mut formats = Vec::new();
        for c in headers.get_list("content-encoding") {
            let f = match c.to_ascii_lowercase().as_str() {
                "gzip" | "x-gzip" => Format::HttpGzip,
                "deflate" => Format::HttpDeflate,
                "br" => Format::Brotli,
                "zstd" => Format::Zstd,
                "identity" => continue,
                // Codificacion desconocida: el cuerpo se entrega tal cual, como hace Chromium.
                _ => return Ok(BodyDecoder { stages: Vec::new(), formats: Vec::new(), limit, produced: 0 }),
            };
            formats.push(f);
        }
        if formats.len() > MAX_CODINGS {
            return Err(NetError::Decode("demasiadas codificaciones".into()));
        }
        // Se aplicaron en orden; se deshacen al reves.
        formats.reverse();
        let cap = limit.min(usize::MAX as u64) as usize;
        let stages = formats
            .iter()
            .map(|&f| {
                let mut d = Decoder::new(f, cap);
                d.set_output_piece(PIECE);
                d
            })
            .collect();
        Ok(BodyDecoder { stages, formats, limit, produced: 0 })
    }

    #[cfg(test)]
    pub(crate) fn is_identity(&self) -> bool {
        self.stages.is_empty()
    }

    fn check(&mut self, n: usize) -> Result<(), NetError> {
        self.produced += n as u64;
        if self.produced > self.limit {
            return Err(NetError::TooLarge("cuerpo descomprimido"));
        }
        Ok(())
    }

    /// Procesa un trozo y llama a `emit` con la salida en piezas acotadas.
    pub(crate) fn feed(&mut self, input: &[u8], emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        if self.stages.is_empty() {
            self.check(input.len())?;
            if !input.is_empty() {
                emit(input.to_vec())?;
            }
            return Ok(());
        }
        for slice in input.chunks(FEED_SLICE) {
            self.run_stage(0, slice, false, emit)?;
        }
        Ok(())
    }

    /// Pasa `input` por la etapa `i` y su salida, en piezas de `PIECE` como mucho y en trozos de
    /// `FEED_SLICE`, por las siguientes: asi ninguna etapa recibe ni guarda de golpe lo que una
    /// bomba saca de la anterior (con `zstd, zstd`, 32 bytes llegaban a reservar 1 GiB, y con `br`
    /// 809 bytes 640 MiB). La salida de la ultima se emite.
    fn run_stage(&mut self, i: usize, input: &[u8], finish: bool, emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        let mut out = Vec::new();
        self.stages[i].feed(input, &mut out).map_err(map_err)?;
        loop {
            self.pass(i, &mut out, emit)?;
            if !self.stages[i].has_more_output() {
                break;
            }
            self.stages[i].feed(&[], &mut out).map_err(map_err)?;
        }
        if !finish {
            return Ok(());
        }
        loop {
            match self.stages[i].finish(&mut out) {
                // Como Chrome (medido): un zstd cortado entrega sus bloques completos sin error.
                Err(rsm_codec::Error::Truncated) if self.formats[i] == Format::Zstd => {}
                r => r.map_err(map_err)?,
            }
            self.pass(i, &mut out, emit)?;
            if !self.stages[i].has_more_output() {
                break;
            }
        }
        if i + 1 < self.stages.len() {
            self.run_stage(i + 1, &[], true, emit)?;
        }
        Ok(())
    }

    /// Entrega una pieza de la etapa `i`: a `emit` si es la ultima, a la siguiente si no.
    fn pass(&mut self, i: usize, out: &mut Vec<u8>, emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        if out.is_empty() {
            return Ok(());
        }
        if i + 1 == self.stages.len() {
            self.check(out.len())?;
            return emit(std::mem::take(out));
        }
        for c in out.chunks(FEED_SLICE) {
            self.run_stage(i + 1, c, false, emit)?;
        }
        out.clear();
        Ok(())
    }

    /// Fin del cuerpo: error si el flujo comprimido quedo incompleto.
    pub(crate) fn finish(&mut self, emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        if self.stages.is_empty() {
            return Ok(());
        }
        self.run_stage(0, &[], true, emit)
    }
}

fn map_err(e: rsm_codec::Error) -> NetError {
    match e {
        rsm_codec::Error::OutputLimit => NetError::TooLarge("cuerpo descomprimido"),
        // Chrome: `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`; el mensaje lo distingue.
        e if rsm_codec::is_zstd_window_error(e) => NetError::zstd_window_too_big(),
        e => NetError::Decode(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(ce: &str) -> Headers {
        let mut x = Headers::new();
        x.append("content-encoding", ce);
        x
    }

    fn run(d: &mut BodyDecoder, input: &[u8]) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        for c in input.chunks(7) {
            d.feed(c, &mut |v| {
                out.extend(v);
                Ok(())
            })?;
        }
        d.finish(&mut |v| {
            out.extend(v);
            Ok(())
        })?;
        Ok(out)
    }

    #[test]
    fn gzip_and_deflate_streaming() {
        let text = b"hola hola hola hola mundo".repeat(50);
        let gz = rsm_codec::deflate::gzip_compress(&text);
        assert_eq!(run(&mut BodyDecoder::new(&h("gzip"), 1 << 20).unwrap(), &gz).unwrap(), text);
        let z = rsm_codec::deflate::zlib_compress(&text);
        assert_eq!(run(&mut BodyDecoder::new(&h("deflate"), 1 << 20).unwrap(), &z).unwrap(), text);
        let raw = rsm_codec::deflate::compress(&text);
        assert_eq!(run(&mut BodyDecoder::new(&h("deflate"), 1 << 20).unwrap(), &raw).unwrap(), text);
    }

    #[test]
    fn bomb_is_cut() {
        let zeros = vec![0u8; 8 * 1024 * 1024];
        let gz = rsm_codec::deflate::gzip_compress(&zeros);
        assert!(gz.len() < 100_000);
        let r = run(&mut BodyDecoder::new(&h("gzip"), 1024 * 1024).unwrap(), &gz);
        assert!(matches!(r, Err(NetError::TooLarge(_))));
    }

    #[test]
    fn truncated_and_unknown() {
        // Cortado dentro del DEFLATE: error (cortado en el pie vale, ver `gzip_like_chrome`).
        let gz = rsm_codec::deflate::gzip_compress(b"abcdefabcdef");
        assert!(run(&mut BodyDecoder::new(&h("gzip"), 1024).unwrap(), &gz[..gz.len() - 9]).is_err());
        assert!(BodyDecoder::new(&h("compress"), 10).unwrap().is_identity());
        assert!(BodyDecoder::new(&h("gzip, gzip, gzip"), 10).is_err());
        let id = BodyDecoder::new(&h("identity"), 10).unwrap();
        assert!(id.is_identity());
    }

    /// Regresion: la salida de una etapa pasaba entera a la siguiente, asi que con dos
    /// codificaciones una bomba dentro de otra reservaba de golpe todo el tope (1 GiB con
    /// `zstd, zstd` y 32 bytes). Ahora cada etapa recibe trozos de `FEED_SLICE` y la salida sale
    /// en piezas acotadas.
    #[test]
    fn nested_bombs_come_out_in_bounded_pieces() {
        // zstd con `n` bloques RLE de 128 KiB (4 bytes cada uno) y encima gzip.
        let bomb = |n: u32| {
            let mut inner = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x58];
            for i in 0..n {
                let hd = (128u32 << 10) << 3 | 1 << 1 | u32::from(i == n - 1);
                inner.extend_from_slice(&hd.to_le_bytes()[..3]);
                inner.push(b'z');
            }
            rsm_codec::deflate::gzip_compress(&inner)
        };
        let run_pieces = |body: &[u8], limit: u64| {
            let mut d = BodyDecoder::new(&h("zstd, gzip"), limit).unwrap();
            let (mut biggest, mut total) = (0usize, 0u64);
            let mut emit = |v: Vec<u8>| {
                biggest = biggest.max(v.len());
                total += v.len() as u64;
                Ok(())
            };
            let r = d.feed(body, &mut emit).and_then(|_| d.finish(&mut emit));
            (r, biggest, total)
        };
        // 32 MiB en 1 KiB de zstd, que gzip deja en unos pocos bytes: sale en piezas de como mucho
        // `PIECE` mas un bloque de 128 KiB.
        let (r, biggest, total) = run_pieces(&bomb(256), 1 << 30);
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(total, 32 << 20);
        assert!(biggest <= PIECE + (128 << 10), "pieza de {biggest} bytes");
        // 2 GiB declarados: se corta en el tope.
        let (r, _, total) = run_pieces(&bomb(16384), 64 << 20);
        assert!(matches!(r, Err(NetError::TooLarge(_))), "{r:?}");
        assert!(total <= 64 << 20);
    }

    /// Bomba brotli a mano (la de la revision de 398a080): meta-bloques de 16 MiB con codigos de
    /// un solo simbolo, unos 12,6 bytes cada uno; cada uno es una sola orden de copia de 16 MiB.
    fn brotli_bomb(n: usize) -> Vec<u8> {
        struct W(Vec<u8>, u32);
        impl W {
            fn put(&mut self, v: u32, bits: u32) {
                for k in 0..bits {
                    if self.1 == 0 {
                        self.0.push(0);
                    }
                    let last = self.0.len() - 1;
                    self.0[last] |= (((v >> k) & 1) as u8) << self.1;
                    self.1 = (self.1 + 1) % 8;
                }
            }
            fn simple(&mut self, sym: u32, abits: u32) {
                self.put(1, 2);
                self.put(0, 2);
                self.put(sym, abits);
            }
        }
        let mlen = 1u32 << 24;
        let mut w = W(Vec::new(), 0);
        w.put(0, 1); // WBITS = 16
        for i in 0..n {
            w.put(0, 1); // ISLAST
            w.put(2, 2); // 6 nibbles
            w.put(mlen - 1, 24);
            w.put(0, 1); // comprimido
            for _ in 0..3 {
                w.put(0, 1); // un tipo de bloque
            }
            w.put(0, 2); // NPOSTFIX
            w.put(0, 4); // NDIRECT
            w.put(0, 2); // modo de contexto
            w.put(0, 1); // un arbol de literales
            w.put(0, 1); // un arbol de distancias
            w.simple(u32::from(b'z'), 8);
            if i == 0 {
                w.simple(384 + (1 << 3) + 7, 10); // 1 literal y copia de codigo 23
                w.simple(8, 6); // distancia 1
                w.put(mlen - 1 - 2118, 24);
            } else {
                w.simple(384 + 7, 10); // copia de codigo 23, ultima distancia
                w.simple(0, 6);
                w.put(mlen - 2118, 24);
            }
        }
        w.put(1, 1);
        w.put(1, 1);
        w.0
    }

    /// Regresion (revision de 398a080, H1 por brotli): con 512 bytes de entrada por llamada, 40
    /// meta-bloques de 16 MiB salian en una sola pieza de 640 MiB (capacidad 1 GiB) antes de que
    /// el tope la viera. Ahora cada llamada saca como mucho `PIECE`, tambien en medio de una copia
    /// de 16 MiB, y el tope corta en cuanto se pasa.
    #[test]
    fn brotli_bomb_comes_out_in_bounded_pieces() {
        let run_pieces = |enc: &str, body: &[u8], limit: u64, feed: usize| {
            let mut d = BodyDecoder::new(&h(enc), limit).unwrap();
            let (mut biggest, mut cap, mut total) = (0usize, 0usize, 0u64);
            let mut emit = |v: Vec<u8>| {
                biggest = biggest.max(v.len());
                cap = cap.max(v.capacity());
                total += v.len() as u64;
                Ok(())
            };
            let mut r = Ok(());
            for c in body.chunks(feed) {
                r = d.feed(c, &mut emit);
                if r.is_err() {
                    break;
                }
            }
            if r.is_ok() {
                r = d.finish(&mut emit);
            }
            (r, biggest, cap, total)
        };
        let b = brotli_bomb(4);
        assert!(b.len() < 64, "{} bytes", b.len());
        let gz = rsm_codec::deflate::gzip_compress(&b);
        for (enc, body) in [("br", &b), ("br, gzip", &gz)] {
            for feed in [512, 7, 1 << 14] {
                let (r, biggest, cap, total) = run_pieces(enc, body, 1 << 30, feed);
                assert!(r.is_ok(), "{enc} {r:?}");
                assert_eq!(total, 64 << 20, "{enc}");
                assert!(biggest <= PIECE + (16 << 10) && cap <= 2 * PIECE, "{enc}: pieza de {biggest} (capacidad {cap})");
            }
            let (r, _, _, total) = run_pieces(enc, body, 8 << 20, 512);
            assert!(matches!(r, Err(NetError::TooLarge(_))), "{enc} {r:?}");
            assert!(total <= 8 << 20, "{enc}");
        }
    }

    /// Trama zstd a mano con bloques crudos (sin compresor en el arbol): `window` es el byte
    /// descriptor de ventana y `sum` anade la suma XXH64 correcta.
    fn zstd_raw(data: &[u8], window: u8) -> Vec<u8> {
        let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, window];
        let mut chunks: Vec<&[u8]> = data.chunks(1000).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let n = chunks.len();
        for (i, c) in chunks.into_iter().enumerate() {
            let h = (c.len() as u32) << 3 | u32::from(i + 1 == n);
            f.extend_from_slice(&h.to_le_bytes()[..3]);
            f.extend_from_slice(c);
        }
        f
    }

    #[test]
    fn zstd_like_chrome() {
        let text = b"zstd por la red ".repeat(200);
        let z = zstd_raw(&text, 0x50);
        assert_eq!(run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &z).unwrap(), text);
        // Varias tramas, una saltable y cuerpo vacio: bien.
        let mut two = z.clone();
        two.extend_from_slice(&[0x50, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 7, 7]);
        two.extend_from_slice(&zstd_raw(b"fin", 0x50));
        let mut want = text.clone();
        want.extend_from_slice(b"fin");
        assert_eq!(run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &two).unwrap(), want);
        assert_eq!(run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), b"").unwrap(), b"");
        // Cortado: lo decodificado y sin error. Los bloques crudos salen a trozos, como en libzstd
        // (6 de cabecera, dos bloques de 3 + 1000 y 3 + 485 del tercero).
        let cut = run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &z[..2500]).unwrap();
        assert_eq!(cut, text[..2485]);
        // Basura detras: error.
        let mut bad = z.clone();
        bad.push(0);
        assert!(matches!(run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &bad), Err(NetError::Decode(_))));
        // Ventana: 8 MiB vale, 8 MiB + 1/8 no.
        assert!(run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &zstd_raw(b"x", 13 << 3)).is_ok());
        match run(&mut BodyDecoder::new(&h("zstd"), 1 << 20).unwrap(), &zstd_raw(b"x", 13 << 3 | 1)) {
            Err(e @ NetError::Decode(_)) => assert!(e.is_zstd_window_too_big(), "{e}"),
            r => panic!("{r:?}"),
        }
        // Tope de salida.
        let big = zstd_raw(&vec![b'a'; 100_000], 0x50);
        assert!(matches!(run(&mut BodyDecoder::new(&h("zstd"), 50_000).unwrap(), &big), Err(NetError::TooLarge(_))));
    }

    /// Como `GzipSourceStream` de Chrome: inflate crudo sin CRC ni longitud, el pie de 8 bytes se
    /// salta sin mirarlo (y puede faltar) y todo lo que sigue se ignora, tambien un segundo miembro.
    #[test]
    fn gzip_like_chrome() {
        let text = b"gzip por la red ".repeat(300);
        let gz = rsm_codec::deflate::gzip_compress(&text);
        let dec = |body: &[u8]| run(&mut BodyDecoder::new(&h("gzip"), 1 << 20).unwrap(), body);
        // CRC y longitud del pie equivocados.
        for at in [gz.len() - 8, gz.len() - 1] {
            let mut bad = gz.clone();
            bad[at] ^= 0x55;
            assert_eq!(dec(&bad).unwrap(), text, "byte {at} del pie");
        }
        // Basura detras y un segundo miembro: se ignoran.
        let mut junk = gz.clone();
        junk.extend_from_slice(b"\0\x1fbasura que no es gzip");
        assert_eq!(dec(&junk).unwrap(), text);
        let mut two = gz.clone();
        two.extend_from_slice(&rsm_codec::deflate::gzip_compress(b"segundo"));
        assert_eq!(dec(&two).unwrap(), text);
        // Sin pie, o con medio pie: vale.
        assert_eq!(dec(&gz[..gz.len() - 8]).unwrap(), text);
        assert_eq!(dec(&gz[..gz.len() - 3]).unwrap(), text);
        // Banderas reservadas: Chrome las descarta.
        let mut flags = gz.clone();
        flags[3] |= 0xe0;
        assert_eq!(dec(&flags).unwrap(), text);
        // La cabecera si se comprueba.
        let mut magic = gz.clone();
        magic[2] = 7;
        assert!(matches!(dec(&magic), Err(NetError::Decode(_))));
        // El gzip estricto, para quien lo use fuera de HTTP, sigue rechazando todo eso.
        let strict = |body: &[u8]| rsm_codec::decompress(Format::Gzip, body, 1 << 20);
        let mut bad = gz.clone();
        bad[gz.len() - 8] ^= 0x55;
        assert!(strict(&bad).is_err());
        assert!(strict(&flags).is_err());
        assert!(strict(&gz[..gz.len() - 3]).is_err());
        assert_eq!(strict(&two).unwrap().len(), text.len() + 7);
    }

    #[test]
    fn brotli_small() {
        // Flujo brotli minimo: metabloque vacio final (0x06) -> salida vacia.
        assert_eq!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), &[0x06]).unwrap(), b"");
        assert!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), b"esto no es brotli valido en absoluto").is_err());
    }
}
