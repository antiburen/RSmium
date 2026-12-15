//! Descompresion en streaming de `Content-Encoding` (gzip, deflate, br) con tope de salida.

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
                "identity" => continue,
                // Codificacion desconocida: el cuerpo se entrega tal cual, como hace Chromium.
                _ => return Ok(BodyDecoder { stages: Vec::new(), limit, produced: 0 }),
            };
            formats.push(f);
        }
        if formats.len() > MAX_CODINGS {
            return Err(NetError::Decode("demasiadas codificaciones".into()));
        }
        // Se aplicaron en orden; se deshacen al reves.
        formats.reverse();
        let cap = limit.min(usize::MAX as u64) as usize;
        Ok(BodyDecoder { stages: formats.into_iter().map(|f| Decoder::new(f, cap)).collect(), limit, produced: 0 })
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
            let out = self.run_stages(slice, false)?;
            if !out.is_empty() {
                self.check(out.len())?;
                emit(out)?;
            }
        }
        Ok(())
    }

    fn run_stages(&mut self, input: &[u8], finish: bool) -> Result<Vec<u8>, NetError> {
        let mut data = input.to_vec();
        for st in self.stages.iter_mut() {
            let mut out = Vec::new();
            st.feed(&data, &mut out).map_err(map_err)?;
            if finish {
                st.finish(&mut out).map_err(map_err)?;
            }
            data = out;
        }
        Ok(data)
    }

    /// Fin del cuerpo: error si el flujo comprimido quedo incompleto.
    pub(crate) fn finish(&mut self, emit: &mut dyn FnMut(Vec<u8>) -> Result<(), NetError>) -> Result<(), NetError> {
        if self.stages.is_empty() {
            return Ok(());
        }
        let out = self.run_stages(&[], true)?;
        if !out.is_empty() {
            self.check(out.len())?;
            emit(out)?;
        }
        Ok(())
    }
}

fn map_err(e: rsm_codec::Error) -> NetError {
    match e {
        rsm_codec::Error::OutputLimit => NetError::TooLarge("cuerpo descomprimido"),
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

    #[test]
    fn brotli_small() {
        // Flujo brotli minimo: metabloque vacio final (0x06) -> salida vacia.
        assert_eq!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), &[0x06]).unwrap(), b"");
        assert!(run(&mut BodyDecoder::new(&h("br"), 1024).unwrap(), b"esto no es brotli valido en absoluto").is_err());
    }
}
