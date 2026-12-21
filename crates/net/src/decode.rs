//! Descompresion en streaming de `Content-Encoding` (gzip, deflate, br, zstd) con tope de salida.

use crate::error::NetError;
use crate::headers::Headers;
use rsm_codec::{Decoder, Format};

/// Codificaciones encadenadas maximas (`Content-Encoding: gzip, br`).
const MAX_CODINGS: usize = 2;
/// Trozo de entrada que se da al descompresor de cada vez: limita la salida por llamada.
const FEED_SLICE: usize = 512;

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
                "gzip" | "x-gzip" => Format::Gzip,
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
        Ok(BodyDecoder { stages: formats.iter().map(|&f| Decoder::new(f, cap)).collect(), formats, limit, produced: 0 })
    }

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

    /// Pasa `input` por la etapa `i` y su salida, en trozos de `FEED_SLICE`, por las siguientes:
    /// asi ninguna etapa recibe de golpe lo que una bomba saca de la anterior (con
    /// `zstd, zstd`, 32 bytes llegaban a reservar 1 GiB). La salida de la ultima se emite.
    fn run_stage(&mut self, i: usize, input: &[u8], finish: bool, emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        let mut out = Vec::new();
        let f = self.formats[i];
        let st = &mut self.stages[i];
        st.feed(input, &mut out).map_err(map_err)?;
        if finish {
            match st.finish(&mut out) {
                // Como Chrome (medido): un zstd cortado entrega sus bloques completos sin error.
                Err(rsm_codec::Error::Truncated) if f == Format::Zstd => {}
                r => r.map_err(map_err)?,
            }
        }
        if i + 1 == self.stages.len() {
            if !out.is_empty() {
                self.check(out.len())?;
                emit(out)?;
            }
            return Ok(());
        }
        for c in out.chunks(FEED_SLICE) {
            self.run_stage(i + 1, c, false, emit)?;
        }
        if finish {
            self.run_stage(i + 1, &[], true, emit)?;
        }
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
        let gz = rsm_codec::deflate::gzip_compress(b"abcdefabcdef");
        assert!(run(&mut BodyDecoder::new(&h("gzip"), 1024).unwrap(), &gz[..gz.len() - 4]).is_err());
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
        // 16 MiB (512 bytes de zstd son como mucho 128 bloques de 128 KiB).
        let (r, biggest, total) = run_pieces(&bomb(256), 1 << 30);
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(total, 32 << 20);
        assert!(biggest <= 16 << 20, "pieza de {biggest} bytes");
        // 2 GiB declarados: se corta en el tope.
        let (r, _, total) = run_pieces(&bomb(16384), 64 << 20);
        assert!(matches!(r, Err(NetError::TooLarge(_))), "{r:?}");
        assert!(total <= 64 << 20);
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

    #[test]
    fn brotli_small() {
        // Flujo brotli minimo: metabloque vacio final (0x06) -> salida vacia.
        assert_eq!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), &[0x06]).unwrap(), b"");
        assert!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), b"esto no es brotli valido en absoluto").is_err());
    }
}
