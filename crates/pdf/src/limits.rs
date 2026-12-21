//! Limites contra entradas hostiles y el presupuesto de trabajo de un documento.
//!
//! Los valores por defecto son los de la propuesta del visor: holgados para PDF reales y pequenos
//! frente a lo que un archivo puede declarar. Las pruebas usan limites mas estrechos.

use crate::Error;

/// Limites de un documento. Todos son cotas superiores absolutas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Tamano maximo del archivo que se acepta en memoria.
    pub max_file_bytes: usize,
    /// Numero maximo de objetos (entradas de xref).
    pub max_objects: usize,
    /// Secciones de xref encadenadas por `/Prev` (y `/XRefStm`).
    pub max_xref_sections: usize,
    /// Anidado de arrays y diccionarios.
    pub max_nesting: usize,
    /// Referencias indirectas resueltas una dentro de otra.
    pub max_ref_depth: usize,
    /// Bytes de salida de un stream decodificado.
    pub max_stream_bytes: usize,
    /// Bytes decodificados acumulados en todo el documento.
    pub max_decoded_total: u64,
    /// Filtros encadenados en un stream.
    pub max_filters: usize,
    /// Longitud de una cadena o un nombre.
    pub max_token_bytes: usize,
    /// Objetos que crea el analisis de un solo objeto (todos sus elementos anidados).
    pub max_parsed_items: usize,
    /// Pasos de trabajo de analisis de todo el documento (tokens, entradas de xref...).
    pub max_steps: u64,
    /// Operadores de contenido por pagina (F2).
    pub max_ops_per_page: u64,
    /// Pila de estados graficos `q`/`Q` (F2).
    pub max_gstate_depth: usize,
    /// Form XObjects anidados (F2).
    pub max_form_depth: usize,
    /// Pixeles de una imagen (F2).
    pub max_image_pixels: u64,
    /// Pasos de trabajo al pintar una pagina (analisis, funciones, imagenes y el coste estimado
    /// de rasterizar lo que se graba). Cada pagina tiene los suyos (F2).
    pub max_page_steps: u64,
    /// Bytes que puede reservar la pintura de una pagina: datos decodificados, imagenes y
    /// muestras (F2).
    pub max_page_bytes: u64,
    /// Memoria de las caches del documento (objetos, object streams y funciones). Al pasarla se
    /// vacian: lo que se vuelva a pedir se lee otra vez del archivo, cobrando de nuevo (F2).
    pub max_cache_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 512 << 20,
            max_objects: 8_000_000,
            max_xref_sections: 64,
            max_nesting: 64,
            max_ref_depth: 32,
            max_stream_bytes: 256 << 20,
            max_decoded_total: 1 << 30,
            max_filters: 8,
            max_token_bytes: 32 << 20,
            max_parsed_items: 1 << 22,
            // 1,5·10^8 pasos a 16 bytes por paso: el lexico recorre como mucho 2,4 GB, unas cinco
            // pasadas sobre un archivo del tamano maximo.
            max_steps: 150_000_000,
            max_ops_per_page: 2_000_000,
            max_gstate_depth: 256,
            max_form_depth: 16,
            max_image_pixels: 1 << 28,
            max_page_steps: crate::render::PAGE_STEPS,
            max_page_bytes: 512 << 20,
            max_cache_bytes: 128 << 20,
        }
    }
}

/// Trabajo acumulado de un documento: bytes decodificados y pasos. Se cobra antes de hacer el
/// trabajo; al pasarse, el documento deja de producir mas (los datos ya entregados siguen validos).
#[derive(Debug)]
pub struct Budget {
    decoded: u64,
    max_decoded: u64,
    steps: u64,
    max_steps: u64,
    /// De la pintura de una pagina (cambia el mensaje al pasarse).
    page: bool,
}

impl Budget {
    /// `max_steps` acota el trabajo de analisis (tokens, objetos, entradas de xref...).
    pub fn new(limits: &Limits, max_steps: u64) -> Budget {
        Budget { decoded: 0, max_decoded: limits.max_decoded_total, steps: 0, max_steps, page: false }
    }

    /// Presupuesto de la pintura de una pagina.
    pub fn for_page(limits: &Limits) -> Budget {
        Budget { decoded: 0, max_decoded: limits.max_page_bytes, steps: 0, max_steps: limits.max_page_steps, page: true }
    }

    /// Presupuesto de un documento con los limites dados.
    pub fn for_document(limits: &Limits) -> Budget {
        Budget::new(limits, limits.max_steps)
    }

    /// Cobra `n` bytes decodificados.
    pub fn decoded(&mut self, n: usize) -> Result<(), Error> {
        self.decoded = self.decoded.saturating_add(n as u64);
        if self.decoded <= self.max_decoded {
            Ok(())
        } else if self.page {
            Err(Error::Limit("bytes decodificados de la pagina"))
        } else {
            Err(Error::Limit("bytes decodificados del documento"))
        }
    }

    /// Cobra `n` pasos de trabajo.
    pub fn steps(&mut self, n: u64) -> Result<(), Error> {
        self.steps = self.steps.saturating_add(n);
        if self.steps <= self.max_steps {
            Ok(())
        } else if self.page {
            Err(Error::Limit("trabajo de la pagina"))
        } else {
            Err(Error::Limit("trabajo del documento"))
        }
    }

    pub fn decoded_total(&self) -> u64 {
        self.decoded
    }

    pub fn steps_total(&self) -> u64 {
        self.steps
    }

    /// Pasos que quedan antes de cortar.
    pub fn steps_left(&self) -> u64 {
        self.max_steps.saturating_sub(self.steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_stops_at_the_limit() {
        let l = Limits { max_decoded_total: 10, ..Limits::default() };
        let mut b = Budget::new(&l, 3);
        assert!(b.decoded(10).is_ok());
        assert_eq!(b.decoded(1), Err(Error::Limit("bytes decodificados del documento")));
        assert!(b.steps(3).is_ok());
        assert!(b.steps(1).is_err());
        // Sin desbordar aunque se cobre muchisimo.
        assert!(b.decoded(usize::MAX).is_err());
        assert!(b.steps(u64::MAX).is_err());
    }
}
