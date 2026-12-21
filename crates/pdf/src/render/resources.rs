//! Recursos de los streams (7.8.3): busqueda sin copias, herencia compartida y la clave que
//! identifica las fuentes directas.

use super::*;

/// De quien son los recursos de un stream: identifica sus fuentes directas sin comparar
/// diccionarios.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum ResKey {
    Page,
    /// El diccionario de recursos indirecto.
    Res(Ref),
    /// El objeto (formulario, patron) que lleva sus recursos directos. Distinto de `Res`: un
    /// formulario puede usar como recursos otro objeto que tiene los suyos directos.
    Owner(Ref),
}

/// Clave de los recursos `/Resources` de `owner`: los suyos (por su referencia o la del dueño) o,
/// si no tiene, los heredados.
pub(super) fn res_key(entry: Option<&Object>, owner: Option<Ref>, inherited: Option<ResKey>) -> Option<ResKey> {
    match entry {
        Some(Object::Ref(r)) => Some(ResKey::Res(*r)),
        Some(_) => owner.map(ResKey::Owner),
        None => inherited,
    }
}

/// Recursos de un stream hijo (formulario, patron, glifo): los suyos (`own`, ya resueltos) o,
/// si no tiene, los de `frame` compartidos, sin copiarlos: un formulario sin recursos pintado mil
/// veces no copia mil veces los de la pagina.
pub(super) fn inherit(own: Option<Object>, frame: &Frame) -> Option<Rc<Dict>> {
    match own {
        Some(o) => o.as_dict().cloned().map(Rc::new),
        None => frame.resources.clone(),
    }
}

/// Pasos por entrada de una categoria de recursos al buscar un nombre: cada clave esta en su
/// propio bloque de memoria (medido: unos 18 ns por entrada con 80 000).
pub const RESOURCE_ENTRY_STEPS: u64 = 2;

impl Painter<'_> {
    /// Recurso `name` de la categoria `cat`. Solo se copia la entrada (cobrada si es grande),
    /// nunca la categoria entera.
    pub(super) fn resource(&self, res: Option<&Dict>, cat: &str, name: &[u8]) -> Result<Option<Object>, Error> {
        let Some(res) = res else { return Ok(None) };
        let key = String::from_utf8_lossy(name);
        let shared;
        // Buscar la categoria tambien recorre el diccionario de recursos entero.
        self.charge(1 + res.0.len() as u64 * RESOURCE_ENTRY_STEPS)?;
        let d = match res.get(cat) {
            None => return Ok(None),
            Some(Object::Ref(r)) => {
                shared = self.doc.resolve_shared(&self.doc.get(*r)?)?;
                &*shared
            }
            Some(o) => o,
        };
        let Some(d) = d.as_dict() else { return Ok(None) };
        // La busqueda recorre la categoria entera.
        self.charge(1 + d.0.len() as u64 * RESOURCE_ENTRY_STEPS)?;
        d.get(&key).map(|o| self.doc.copy(o)).transpose()
    }

    /// Fuente de `Tf`: con referencia o directa, se carga una vez por pagina. Las directas se
    /// recuerdan por `key` (sus recursos y su nombre).
    pub(super) fn load_font(&mut self, f: &Object, key: Option<(ResKey, Vec<u8>)>) -> Result<Option<Rc<PdfFont>>, Error> {
        let r = f.as_ref();
        if let Some(r) = r
            && let Some(c) = self.font_cache.get(&r)
        {
            return Ok(c.clone());
        }
        self.charge(FONT_STEPS)?;
        let d = self.doc.resolve(f)?;
        let font = match d.as_dict().map(|d| PdfFont::load_with(self.doc, d, self.fonts, &mut self.programs)) {
            Some(Ok(f)) => Some(Rc::new(f)),
            Some(Err(Error::Limit(m))) => return Err(Error::Limit(m)),
            _ => None,
        };
        if font.is_none() {
            self.skipped += 1;
        }
        if let Some(r) = r {
            self.font_cache.insert(r, font.clone());
        } else if let Some(k) = key
            && self.direct_fonts.len() < MAX_DIRECT_FONTS
        {
            self.direct_fonts.insert(k, font.clone());
        }
        Ok(font)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_resources_are_shared() {
        let mut d = Dict::default();
        d.0.push((b"Junk".to_vec(), Object::Array(vec![Object::Int(0); 1000])));
        let frame = Frame { resources: Some(Rc::new(d)), res_key: Some(ResKey::Page), base: IDENTITY, uncolored: false };
        // Sin recursos propios, los mismos (no una copia).
        let inherited = inherit(None, &frame).unwrap();
        assert!(Rc::ptr_eq(&inherited, frame.resources.as_ref().unwrap()));
        // Con los suyos, esos.
        let own = inherit(Some(Object::Dict(Dict::default())), &frame).unwrap();
        assert!(own.0.is_empty());
        assert!(inherit(Some(Object::Null), &frame).is_none());
    }
}
