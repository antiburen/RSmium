//! Documento: carga perezosa de objetos (del archivo o de object streams), cifrado, streams y arbol
//! de paginas (ISO 32000-1, 7.5, 7.7.3).
//!
//! Los objetos se cargan al pedirlos y se guardan resueltos. Una referencia circular, una
//! profundidad excesiva o un objeto ilegible no tumban el documento: el objeto vale lo que se pudo
//! leer o es un error que el visor muestra en su pagina.

use crate::crypt::Handler;
use crate::filters::{self, Decoded};
use crate::function::Function;
use crate::object::{Dict, Object, Ref, Stream};
use crate::parser::Parser;
use crate::xref::{self, Entry, Table};
use crate::{Budget, Error, Limits};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Object stream ya decodificado: sus datos y donde empieza cada objeto.
struct ObjStm {
    data: Vec<u8>,
    objects: Vec<(u32, usize)>,
}

pub struct Document {
    data: Vec<u8>,
    /// Donde empieza `%PDF`: las posiciones de las tablas son relativas a ella.
    base: usize,
    limits: Limits,
    budget: RefCell<Budget>,
    table: Table,
    cache: RefCell<HashMap<u32, Rc<Object>>>,
    objstms: RefCell<HashMap<u32, Rc<ObjStm>>>,
    /// Objetos que se estan cargando (para detectar ciclos).
    loading: RefCell<Vec<u32>>,
    /// Tabla reconstruida, si la original no sirvio para algun objeto.
    repaired: RefCell<Option<HashMap<u32, Entry>>>,
    crypt: Option<Handler>,
    encrypt_ref: Option<Ref>,
    /// Profundidad comun de carga y resolucion (objetos que cargan objetos, por ejemplo object
    /// streams con `/DecodeParms` en otros object streams): acota la pila en todo el documento.
    depth: Cell<usize>,
    /// Objetos que no se pudieron cargar: no se vuelven a leer.
    failed: RefCell<HashMap<u32, Error>>,
    /// Lo que cuesta copiar cada objeto de la cache (se cobra en [`Document::resolve`]).
    sizes: RefCell<HashMap<u32, usize>>,
    /// Funciones ya analizadas, por referencia.
    functions: RefCell<HashMap<Ref, Rc<Function>>>,
    /// Memoria aproximada de las caches; al pasar de `Limits::max_cache_bytes` se vacian.
    cache_bytes: Cell<usize>,
    /// Streams ya decodificados mientras se pinta una pagina (por su posicion en el archivo):
    /// formularios, glifos de Type3, celdas de patron, tablas de Indexed, funciones y mallas no se
    /// decodifican en cada uso. Se vacia al empezar y al acabar cada pagina.
    streams: RefCell<HashMap<usize, Rc<Vec<u8>>>>,
    stream_bytes_cached: Cell<usize>,
}

/// Bytes cifrados por paso al descifrar un stream (medido: RC4 unos 1,7 ns por byte, AES menos).
pub const DECRYPT_BYTES_PER_STEP: u64 = 8;

/// Bytes decodificados de streams que se guardan mientras se pinta una pagina.
pub const MAX_STREAM_CACHE: usize = 32 << 20;

/// Entradas de un diccionario que se copia (parametros de filtro, `/Encrypt` y su `/CF`).
pub const MAX_COPIED_KEYS: usize = 64;

/// Bytes que ocupa una copia de `o`: lo que se cobra al presupuesto al copiar un objeto.
fn copy_size(o: &Object) -> usize {
    let mut n = 0usize;
    let mut stack = vec![o];
    while let Some(o) = stack.pop() {
        n = n.saturating_add(std::mem::size_of::<Object>());
        match o {
            Object::Str(s) | Object::Name(s) => n = n.saturating_add(s.len()),
            Object::Array(a) => stack.extend(a.iter()),
            Object::Dict(d) | Object::Stream(Stream { dict: d, .. }) => {
                for (k, v) in &d.0 {
                    n = n.saturating_add(k.len());
                    stack.push(v);
                }
            }
            _ => {}
        }
    }
    n
}

/// Una pagina con sus atributos heredados ya resueltos (7.7.3.4).
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub id: Option<Ref>,
    pub dict: Dict,
    /// `[x0 y0 x1 y1]` normalizado.
    pub media_box: [f64; 4],
    pub crop_box: [f64; 4],
    /// Grados: 0, 90, 180 o 270.
    pub rotate: i32,
    /// Recursos (propios o heredados), compartidos entre las paginas que los heredan.
    pub resources: Option<Rc<Object>>,
}

impl Document {
    /// Abre un documento con la contrasena vacia.
    pub fn open(data: Vec<u8>, limits: Limits) -> Result<Document, Error> {
        Document::open_with_password(data, limits, b"")
    }

    pub fn open_with_password(data: Vec<u8>, limits: Limits, password: &[u8]) -> Result<Document, Error> {
        if data.len() > limits.max_file_bytes {
            return Err(Error::Limit("tamano del archivo"));
        }
        let head = &data[..data.len().min(1024)];
        let base = head.windows(5).position(|w| w == b"%PDF-").unwrap_or(0);
        let mut budget = Budget::for_document(&limits);
        // Tabla de la cadena `startxref`; si falla o no lleva a un catalogo, reconstruida.
        let table = xref::startxref(&data).and_then(|s| xref::read(&data, base, s, &limits, &mut budget).ok());
        let mut doc = Document {
            data,
            base,
            limits,
            budget: RefCell::new(budget),
            table: table.unwrap_or_default(),
            cache: RefCell::new(HashMap::new()),
            objstms: RefCell::new(HashMap::new()),
            loading: RefCell::new(Vec::new()),
            repaired: RefCell::new(None),
            crypt: None,
            encrypt_ref: None,
            depth: Cell::new(0),
            failed: RefCell::new(HashMap::new()),
            sizes: RefCell::new(HashMap::new()),
            functions: RefCell::new(HashMap::new()),
            streams: RefCell::new(HashMap::new()),
            stream_bytes_cached: Cell::new(0),
            cache_bytes: Cell::new(0),
        };
        // Un catalogo sin `/Pages` tambien delata una tabla que no lleva al documento. Primero la
        // tabla y el trailer reconstruidos; los object streams se leen ya con la clave de cifrado.
        let rebuild = !doc.catalog().is_ok_and(|c| c.contains("Pages"));
        if rebuild {
            doc.rebuild_table()?;
        }
        doc.setup_crypt(password)?;
        // Ya con la clave: lo cargado antes estaba sin descifrar.
        doc.clear_caches();
        if rebuild {
            doc.rebuild_objects();
            doc.clear_caches();
        }
        doc.catalog()?;
        Ok(doc)
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn trailer(&self) -> &Dict {
        &self.table.trailer
    }

    pub fn is_encrypted(&self) -> bool {
        self.crypt.is_some()
    }

    /// La tabla original no servia y se reconstruyo recorriendo el archivo.
    pub fn was_repaired(&self) -> bool {
        self.repaired.borrow().is_some()
    }

    /// Numero de objetos de la tabla.
    pub fn object_count(&self) -> usize {
        self.table.entries.len()
    }

    /// Trabajo hecho hasta ahora (pasos y bytes decodificados).
    pub fn work(&self) -> (u64, u64) {
        let b = self.budget.borrow();
        (b.steps_total(), b.decoded_total())
    }

    /// Presupuesto en curso (el del documento o, al pintar, el de la pagina).
    pub(crate) fn budget(&self) -> std::cell::RefMut<'_, Budget> {
        self.budget.borrow_mut()
    }

    /// Ejecuta `f` con el presupuesto de una pagina (`max_page_steps` y `max_page_bytes`):
    /// pintar una pagina otra vez (zoom, desplazamiento) no gasta el del documento. Devuelve
    /// tambien el trabajo hecho.
    pub(crate) fn with_page_budget<R>(&self, f: impl FnOnce() -> R) -> (R, (u64, u64)) {
        let saved = std::mem::replace(&mut *self.budget.borrow_mut(), Budget::for_page(&self.limits));
        // Lo que quedara sin cobrar de otra pintura no es de esta.
        crate::function::take_work();
        self.clear_streams();
        let r = f();
        self.clear_streams();
        let used = std::mem::replace(&mut *self.budget.borrow_mut(), saved);
        (r, (used.steps_total(), used.decoded_total()))
    }

    /// Decodifica los datos de una imagen en linea (no van cifrados).
    pub(crate) fn inline_data(&self, dict: &Dict, data: &[u8]) -> Result<Decoded, Error> {
        let chain = filters::filter_chain(dict, &self.limits)?;
        let mut b = self.budget.borrow_mut();
        filters::decode(data, &chain, &self.limits, &mut b)
    }

    fn clear_caches(&self) {
        self.evict();
        self.failed.borrow_mut().clear();
    }

    /// Vacia las caches de lo que se puede volver a leer (no los fallos).
    fn evict(&self) {
        self.cache.borrow_mut().clear();
        self.objstms.borrow_mut().clear();
        self.sizes.borrow_mut().clear();
        self.functions.borrow_mut().clear();
        self.cache_bytes.set(0);
    }

    /// Anota `n` bytes mas en las caches; si pasan del tope, se vacian antes.
    fn cache_grows(&self, n: usize) {
        let total = self.cache_bytes.get().saturating_add(n);
        if total > self.limits.max_cache_bytes {
            self.evict();
            self.cache_bytes.set(n);
        } else {
            self.cache_bytes.set(total);
        }
    }

    /// Memoria que ocupan ahora las caches (aproximada).
    pub fn cache_bytes(&self) -> usize {
        self.cache_bytes.get()
    }

    pub(crate) fn cached_function(&self, r: Ref) -> Option<Rc<Function>> {
        self.functions.borrow().get(&r).cloned()
    }

    pub(crate) fn cache_function(&self, r: Ref, f: Rc<Function>) {
        self.cache_grows(f.mem_size());
        self.functions.borrow_mut().insert(r, f);
    }

    /// Cobra el trabajo de las funciones evaluadas desde la ultima vez.
    pub(crate) fn charge_functions(&self) -> Result<(), Error> {
        let w = crate::function::take_work();
        if w == 0 { Ok(()) } else { self.budget.borrow_mut().steps(w) }
    }

    /// Sustituye la tabla por la reconstruida (objetos en el archivo y trailers).
    fn rebuild_table(&mut self) -> Result<(), Error> {
        let mut t = {
            let mut b = self.budget.borrow_mut();
            xref::repair(&self.data, self.base, &self.limits, &mut b)?
        };
        // Lo que la tabla original sabia del trailer (cifrado, /ID...) se conserva si falta.
        let old = std::mem::take(&mut self.table);
        for (k, v) in &old.trailer.0 {
            t.trailer.insert(k, v.clone());
        }
        self.table = t;
        self.clear_caches();
        *self.repaired.borrow_mut() = Some(HashMap::new());
        Ok(())
    }

    /// Completa la tabla reconstruida con los object streams, el trailer de los streams de xref y
    /// el catalogo si `/Root` no lleva a uno. Va tras preparar el cifrado.
    fn rebuild_objects(&mut self) {
        // Object streams y streams de xref de la tabla reconstruida; el catalogo si falta /Root.
        let nums: Vec<u32> = {
            let mut v: Vec<u32> = self.table.entries.keys().copied().collect();
            v.sort_unstable();
            v
        };
        let mut catalog = None;
        let mut extra = Vec::new();
        for num in nums {
            let Some(Entry::InFile { generation, .. }) = self.table.entries.get(&num).copied() else { continue };
            let Ok(o) = self.get(Ref::new(num, generation)) else { continue };
            let Some(d) = o.as_dict() else { continue };
            match d.name("Type") {
                Some(b"ObjStm") => {
                    if let Ok(stm) = self.objstm(num) {
                        for (i, &(n, _)) in stm.objects.iter().enumerate() {
                            extra.push((n, Entry::InStream { stream: num, index: i as u32 }));
                        }
                    }
                }
                Some(b"XRef") => {
                    for k in ["Root", "Info", "Encrypt", "ID"] {
                        if let Some(v) = d.get(k) {
                            self.table.trailer.insert(k.as_bytes(), v.clone());
                        }
                    }
                }
                Some(b"Catalog") if catalog.is_none() => catalog = Some(Ref::new(num, generation)),
                _ => {}
            }
        }
        for (n, e) in extra {
            if self.table.entries.len() >= self.limits.max_objects {
                break;
            }
            self.table.entries.entry(n).or_insert(e);
        }
        let root_ok = self
            .table
            .trailer
            .get("Root")
            .and_then(Object::as_ref)
            .is_some_and(|r| self.get(r).is_ok_and(|o| o.as_dict().is_some_and(|d| d.contains("Pages"))));
        if !root_ok && let Some(c) = catalog {
            self.table.trailer.0.retain(|(k, _)| k != b"Root");
            self.table.trailer.insert(b"Root", Object::Ref(c));
        }
    }

    fn setup_crypt(&mut self, password: &[u8]) -> Result<(), Error> {
        let Some(enc) = self.table.trailer.get("Encrypt").cloned() else { return Ok(()) };
        self.encrypt_ref = enc.as_ref();
        // El diccionario de cifrado no esta cifrado. Se copia lo que usa el manejador: sus valores,
        // y los de `/CF` y sus filtros (dos niveles de diccionarios); los arrays no.
        let enc = self.follow(&enc, false, |o| self.shallow_copy(o, 2))?;
        let Some(enc) = enc.as_dict() else { return Err(Error::Syntax("/Encrypt", 0)) };
        let id0 = self
            .table
            .trailer
            .get("ID")
            .and_then(Object::as_array)
            .and_then(|a| a.first())
            .map(|o| self.resolve(o))
            .transpose()?
            .and_then(|o| o.as_str().map(<[u8]>::to_vec))
            .unwrap_or_default();
        self.crypt = Some(Handler::new(enc, &id0, password)?);
        Ok(())
    }

    /// Copia superficial de un diccionario: sus valores escalares y cadenas (cobradas), y los
    /// diccionarios que contenga hasta `levels` niveles. Arrays y streams quedan en null.
    fn shallow_copy(&self, o: &Object, levels: usize) -> Result<Object, Error> {
        let Object::Dict(d) = o else { return Ok(self.scalar(o)?.unwrap_or(Object::Null)) };
        if d.len() > MAX_COPIED_KEYS {
            return Err(Error::Limit("claves de un diccionario copiado"));
        }
        let _g = self.enter()?;
        let mut out = Dict::default();
        for (k, v) in &d.0 {
            let v = self.follow(v, false, |x| match x {
                Object::Dict(_) if levels > 0 => self.shallow_copy(x, levels - 1),
                _ => Ok(self.scalar(x)?.unwrap_or(Object::Null)),
            })?;
            out.0.push((k.clone(), v));
        }
        Ok(Object::Dict(out))
    }

    /// Copia de un valor escalar o una cadena (cobrada); `None` para arrays, diccionarios y streams.
    fn scalar(&self, o: &Object) -> Result<Option<Object>, Error> {
        Ok(match o {
            Object::Str(s) => {
                self.budget.borrow_mut().decoded(s.len())?;
                Some(o.clone())
            }
            Object::Array(_) | Object::Dict(_) | Object::Stream(_) | Object::Ref(_) => None,
            _ => Some(o.clone()),
        })
    }

    /// Llama a `f` con el objeto al que lleva `o` (siguiendo referencias), sin copiarlo. Con
    /// `file_only`, una referencia a un objeto comprimido aun no cargado es un error de contexto: el
    /// diccionario de un object stream no puede depender de otro object stream.
    fn follow<R>(&self, o: &Object, file_only: bool, f: impl FnOnce(&Object) -> Result<R, Error>) -> Result<R, Error> {
        let Object::Ref(mut r) = *o else { return f(o) };
        for _ in 0..=self.limits.max_ref_depth {
            if file_only && matches!(self.entry(r.num), Some(Entry::InStream { .. })) && !self.cache.borrow().contains_key(&r.num) {
                return Err(Error::Context("objeto comprimido en el diccionario de un object stream"));
            }
            let cur = self.get(r)?;
            match *cur {
                Object::Ref(n) => r = n,
                _ => return f(&cur),
            }
        }
        Err(Error::Limit("cadena de referencias"))
    }

    /// Entra un nivel en la profundidad comun; el guardia lo deshace.
    fn enter(&self) -> Result<DepthGuard<'_>, Error> {
        let d = self.depth.get();
        if d >= self.limits.max_ref_depth + self.limits.max_nesting {
            return Err(Error::Limit("profundidad de objetos"));
        }
        self.depth.set(d + 1);
        Ok(DepthGuard(&self.depth))
    }

    /// Diccionario minimo para decodificar un stream: `/Type` y los filtros y sus parametros
    /// resueltos un solo nivel, sin copiar nada grande. De los parametros quedan los valores
    /// escalares y, si llevan a otra cosa (`/JBIG2Globals`), la referencia tal cual.
    fn filter_dict(&self, d: &Dict, file_only: bool) -> Result<Dict, Error> {
        let mut out = Dict::default();
        if let Some(t) = d.get("Type") {
            out.insert(b"Type", self.follow(t, file_only, |x| Ok(if x.as_name().is_some() { x.clone() } else { Object::Null }))?);
        }
        let parms = |p: &Object| -> Result<Object, Error> {
            let Object::Dict(p) = p else { return Ok(Object::Null) };
            if p.len() > MAX_COPIED_KEYS {
                return Err(Error::Limit("claves de parametros de filtro"));
            }
            let mut q = Dict::default();
            for (k, v) in &p.0 {
                let x = match self.follow(v, file_only, |x| self.scalar(x))? {
                    Some(x) => x,
                    None if matches!(v, Object::Ref(_)) => v.clone(),
                    None => Object::Null,
                };
                q.0.push((k.clone(), x));
            }
            Ok(Object::Dict(q))
        };
        for (key, is_filter) in [("Filter", true), ("F", true), ("DecodeParms", false), ("DP", false)] {
            let Some(v) = d.get(key) else { continue };
            let one =
                |x: &Object| -> Result<Object, Error> { if is_filter { Ok(if x.as_name().is_some() { x.clone() } else { Object::Null }) } else { parms(x) } };
            let v = self.follow(v, file_only, |x| match x {
                Object::Array(a) => {
                    if a.len() > self.limits.max_filters {
                        return Err(Error::Limit("filtros encadenados"));
                    }
                    a.iter().map(|e| self.follow(e, file_only, one)).collect::<Result<Vec<_>, Error>>().map(Object::Array)
                }
                x => one(x),
            })?;
            out.insert(key.as_bytes(), v);
        }
        Ok(out)
    }

    /// Catalogo del documento (`/Root`).
    pub fn catalog(&self) -> Result<Dict, Error> {
        let root = self.table.trailer.get("Root").ok_or(Error::Syntax("falta /Root", 0))?;
        self.resolve(root)?.as_dict().cloned().ok_or(Error::Syntax("/Root no es un diccionario", 0))
    }

    /// Sigue una referencia (y referencias a referencias) hasta un objeto directo.
    ///
    /// Devuelve una copia: lo que cuesta copiar el objeto se cobra al presupuesto (bytes
    /// decodificados). Para no copiar, [`Document::resolve_shared`] o [`Document::get`].
    pub fn resolve(&self, o: &Object) -> Result<Object, Error> {
        let Object::Ref(mut r) = *o else { return self.copy(o) };
        for _ in 0..=self.limits.max_ref_depth {
            let cur = self.get(r)?;
            match *cur {
                Object::Ref(n) => r = n,
                _ => {
                    let size = self.sizes.borrow().get(&r.num).copied().unwrap_or(0);
                    self.budget.borrow_mut().decoded(size)?;
                    return Ok((*cur).clone());
                }
            }
        }
        Err(Error::Limit("cadena de referencias"))
    }

    /// Copia de un objeto directo, cobrada como la de uno de la cache: lo pequeno (hasta 256
    /// bytes) no se cuenta.
    pub(crate) fn copy(&self, o: &Object) -> Result<Object, Error> {
        if matches!(o, Object::Array(_) | Object::Dict(_) | Object::Stream(_)) {
            let size = copy_size(o);
            if size > 256 {
                self.budget.borrow_mut().decoded(size)?;
            }
        }
        Ok(o.clone())
    }

    /// Como [`Document::resolve`], pero sin copiar: comparte el objeto de la cache.
    pub fn resolve_shared(&self, o: &Rc<Object>) -> Result<Rc<Object>, Error> {
        let mut cur = o.clone();
        for _ in 0..=self.limits.max_ref_depth {
            match *cur {
                Object::Ref(r) => cur = self.get(r)?,
                _ => return Ok(cur),
            }
        }
        Err(Error::Limit("cadena de referencias"))
    }

    /// Valor de una clave de un diccionario, resuelto.
    pub fn get_key(&self, d: &Dict, key: &str) -> Result<Option<Object>, Error> {
        d.get(key).map(|o| self.resolve(o)).transpose()
    }

    /// Objeto indirecto `r`. Un objeto libre o ausente vale null (7.3.10).
    pub fn get(&self, r: Ref) -> Result<Rc<Object>, Error> {
        if let Some(o) = self.cache.borrow().get(&r.num) {
            return Ok(o.clone());
        }
        if let Some(e) = self.failed.borrow().get(&r.num) {
            return Err(e.clone());
        }
        let _g = self.enter()?;
        {
            let mut l = self.loading.borrow_mut();
            if l.contains(&r.num) {
                return Err(Error::Context("referencia circular"));
            }
            if l.len() >= self.limits.max_ref_depth {
                return Err(Error::Limit("referencias anidadas"));
            }
            l.push(r.num);
        }
        let res = self.load(r);
        self.loading.borrow_mut().retain(|&n| n != r.num);
        let o = match res {
            Ok(o) => Rc::new(o),
            Err(e) => {
                // Los fallos de presupuesto o de profundidad dependen de quien pide; el resto se
                // guarda para no volver a leer el objeto.
                if !matches!(e, Error::Limit(_) | Error::Context(_)) {
                    self.failed.borrow_mut().insert(r.num, e.clone());
                }
                return Err(e);
            }
        };
        // Lo que costara copiarlo (solo si es grande: lo pequeno no merece la cuenta).
        let size = copy_size(&o);
        self.cache_grows(size);
        if size > 256 {
            self.sizes.borrow_mut().insert(r.num, size);
        }
        self.cache.borrow_mut().insert(r.num, o.clone());
        Ok(o)
    }

    fn entry(&self, num: u32) -> Option<Entry> {
        self.table.entries.get(&num).copied()
    }

    fn load(&self, r: Ref) -> Result<Object, Error> {
        match self.entry(r.num) {
            None | Some(Entry::Free) => Ok(Object::Null),
            Some(Entry::InStream { stream, index }) => self.load_compressed(r.num, stream, index),
            Some(Entry::InFile { offset, .. }) => match self.load_at(r, offset) {
                Ok(o) => Ok(o),
                // La tabla mentia: se busca el objeto en la reconstruida, una sola vez por documento.
                Err(e) => match self.repaired_offset(r.num)? {
                    Some(off) if off != offset => self.load_at(r, off),
                    _ => Err(e),
                },
            },
        }
    }

    fn repaired_offset(&self, num: u32) -> Result<Option<usize>, Error> {
        if self.repaired.borrow().is_none() {
            let t = {
                let mut b = self.budget.borrow_mut();
                xref::repair(&self.data, self.base, &self.limits, &mut b)?
            };
            let map = t.entries;
            *self.repaired.borrow_mut() = Some(map);
        }
        Ok(self.repaired.borrow().as_ref().and_then(|m| m.get(&num)).and_then(|e| match e {
            Entry::InFile { offset, .. } => Some(*offset),
            _ => None,
        }))
    }

    fn load_at(&self, r: Ref, offset: usize) -> Result<Object, Error> {
        let abs = self.base.checked_add(offset).filter(|&a| a < self.data.len()).ok_or(Error::Syntax("posicion de objeto", offset))?;
        let mut p = Parser::new(&self.data, &self.limits);
        p.seek(abs);
        let (id, mut obj) = {
            // El presupuesto se presta al analizador; un `/Length` indirecto se carga aparte.
            let mut b = self.budget.borrow_mut();
            let mut lengths = Vec::new();
            let first = p.indirect(&mut b, &mut |lr, _| {
                lengths.push(lr);
                None
            });
            drop(b);
            match first {
                // Con `/Length` indirecto se vuelve a leer ya con su valor.
                Ok((_, Object::Stream(_))) if !lengths.is_empty() => {
                    let lens: Vec<Option<i64>> = lengths.iter().map(|&lr| self.get(lr).ok().and_then(|o| o.as_int())).collect();
                    p.seek(abs);
                    let mut b = self.budget.borrow_mut();
                    let mut i = 0;
                    p.indirect(&mut b, &mut |_, _| {
                        let v = lens.get(i).copied().flatten();
                        i += 1;
                        v
                    })?
                }
                other => other?,
            }
        };
        if id.num != r.num {
            return Err(Error::Syntax("el objeto no es el de la tabla", offset));
        }
        if let Some(c) = &self.crypt
            && self.encrypt_ref != Some(r)
        {
            c.decrypt_object(r, &mut obj)?;
        }
        if let Object::Stream(s) = &mut obj {
            s.id = Some(r);
        }
        Ok(obj)
    }

    fn objstm(&self, num: u32) -> Result<Rc<ObjStm>, Error> {
        if let Some(s) = self.objstms.borrow().get(&num) {
            return Ok(s.clone());
        }
        // Un object stream esta siempre en el archivo, nunca dentro de otro (7.5.7).
        let Some(Entry::InFile { generation, .. }) = self.entry(num) else { return Err(Error::Syntax("object stream", 0)) };
        let o = self.get(Ref::new(num, generation))?;
        let s = o.as_stream().ok_or(Error::Syntax("object stream", 0))?;
        let n = s.dict.int("N").unwrap_or(0);
        let first = s.dict.int("First").unwrap_or(0);
        let data = self.stream_bytes_in(s, true)?;
        if n < 0 || first < 0 || first as usize > data.len() || n as usize > data.len() / 2 + 1 {
            return Err(Error::Syntax("cabecera de object stream", 0));
        }
        let mut objects = Vec::with_capacity((n as usize).min(4096));
        let mut p = Parser::new(&data[..first as usize], &self.limits);
        {
            let mut b = self.budget.borrow_mut();
            for _ in 0..n {
                let (Ok(Object::Int(on)), Ok(Object::Int(off))) = (p.object(&mut b), p.object(&mut b)) else { break };
                if (0..=u32::MAX as i64).contains(&on) && off >= 0 {
                    objects.push((on as u32, first as usize + off as usize));
                }
            }
        }
        let stm = Rc::new(ObjStm { data, objects });
        self.cache_grows(stm.data.len() + stm.objects.len() * 16);
        self.objstms.borrow_mut().insert(num, stm.clone());
        Ok(stm)
    }

    fn load_compressed(&self, num: u32, stream: u32, index: u32) -> Result<Object, Error> {
        if stream == num {
            return Err(Error::Syntax("object stream que se contiene", 0));
        }
        let stm = self.objstm(stream)?;
        let at = match stm.objects.get(index as usize) {
            Some(&(n, at)) if n == num => at,
            _ => stm.objects.iter().find(|(n, _)| *n == num).map(|&(_, at)| at).ok_or(Error::Syntax("objeto ausente del object stream", 0))?,
        };
        if at >= stm.data.len() {
            return Err(Error::Syntax("posicion en object stream", at));
        }
        let mut p = Parser::new(&stm.data, &self.limits);
        p.seek(at);
        let mut b = self.budget.borrow_mut();
        let o = p.object(&mut b)?;
        // Dentro de un object stream no hay streams, y sus cadenas no van cifradas aparte.
        Ok(o)
    }

    /// Bytes crudos de un stream en el archivo.
    pub fn raw_stream(&self, s: &Stream) -> &[u8] {
        self.data.get(s.start..s.start.saturating_add(s.len)).unwrap_or(&[])
    }

    /// Descifra y decodifica un stream. Los filtros de imagen se dejan para la pintura.
    pub fn stream_data(&self, s: &Stream) -> Result<Decoded, Error> {
        self.stream_data_in(s, false)
    }

    fn stream_data_in(&self, s: &Stream, file_only: bool) -> Result<Decoded, Error> {
        let d = self.filter_dict(&s.dict, file_only)?;
        let chain = filters::filter_chain(&d, &self.limits)?;
        let raw = self.raw_stream(s);
        // Sin cifrado, los filtros leen los bytes del archivo sin copiarlos.
        let decrypted;
        let data = match (&self.crypt, s.id) {
            (Some(c), Some(id)) if !self.skip_decrypt(&d) => {
                let own = chain.iter().find(|(n, _)| n == b"Crypt").map(|(_, p)| p.name("Name").unwrap_or(b"Identity").to_vec());
                self.budget.borrow_mut().steps(1 + raw.len() as u64 / DECRYPT_BYTES_PER_STEP)?;
                decrypted = c.decrypt_stream(id, raw, own.as_deref())?;
                &decrypted[..]
            }
            _ => raw,
        };
        let mut b = self.budget.borrow_mut();
        filters::decode(data, &chain, &self.limits, &mut b)
    }

    /// Streams que no se cifran: los de xref y, si asi se declara, los metadatos (7.6.2).
    fn skip_decrypt(&self, d: &Dict) -> bool {
        match d.name("Type") {
            Some(b"XRef") => true,
            Some(b"Metadata") => self.crypt.as_ref().is_some_and(|c| !c.encrypt_metadata()),
            _ => false,
        }
    }

    fn clear_streams(&self) {
        self.streams.borrow_mut().clear();
        self.stream_bytes_cached.set(0);
    }

    /// Como [`Document::stream_bytes`], pero lo guarda mientras se pinta la pagina: volver a
    /// pedirlo no cuesta mas que la operacion que lo pide. Lo que no cabe en [`MAX_STREAM_CACHE`] se decodifica cada vez (y se
    /// cobra cada vez).
    pub(crate) fn shared_stream_bytes(&self, s: &Stream) -> Result<Rc<Vec<u8>>, Error> {
        if let Some(d) = self.streams.borrow().get(&s.start) {
            return Ok(d.clone());
        }
        let d = Rc::new(self.stream_bytes(s)?);
        let total = self.stream_bytes_cached.get().saturating_add(d.len());
        if total <= MAX_STREAM_CACHE {
            self.stream_bytes_cached.set(total);
            self.streams.borrow_mut().insert(s.start, d.clone());
        }
        Ok(d)
    }

    /// Bytes decodificados de un stream sin filtros de imagen.
    pub fn stream_bytes(&self, s: &Stream) -> Result<Vec<u8>, Error> {
        self.stream_bytes_in(s, false)
    }

    fn stream_bytes_in(&self, s: &Stream, file_only: bool) -> Result<Vec<u8>, Error> {
        let d = self.stream_data_in(s, file_only)?;
        if d.image.is_some() {
            return Err(Error::Unsupported("stream con filtro de imagen donde se esperaban datos"));
        }
        Ok(d.data)
    }

    /// Paginas en orden, con lo heredado resuelto. Recorre el arbol sin recursion, ignora nodos
    /// repetidos (ciclos) y se para en `max_objects` paginas.
    pub fn pages(&self) -> Result<Vec<Page>, Error> {
        let cat = self.catalog()?;
        let Some(root) = cat.get("Pages") else { return Ok(Vec::new()) };
        // Lo heredado se comparte (Rc): cada pagina no copia los recursos de sus antecesores.
        #[derive(Clone, Default)]
        struct Inherited {
            resources: Option<Rc<Object>>,
            media: Option<Rc<Object>>,
            crop: Option<Rc<Object>>,
            rotate: Option<Rc<Object>>,
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![(root.clone(), Inherited::default(), 0usize)];
        while let Some((node, inh, depth)) = stack.pop() {
            self.budget.borrow_mut().steps(1)?;
            if let Object::Ref(r) = node
                && !seen.insert(r)
            {
                continue;
            }
            if depth > self.limits.max_nesting * 4 {
                return Err(Error::Limit("profundidad del arbol de paginas"));
            }
            let id = node.as_ref();
            let Ok(o) = self.resolve(&node) else { continue };
            let Some(d) = o.as_dict() else { continue };
            let pick = |k: &str, prev: &Option<Rc<Object>>| d.get(k).map(|v| Rc::new(v.clone())).or_else(|| prev.clone());
            let here = Inherited {
                resources: pick("Resources", &inh.resources),
                media: pick("MediaBox", &inh.media),
                crop: pick("CropBox", &inh.crop),
                rotate: pick("Rotate", &inh.rotate),
            };
            let kids = match d.get("Kids") {
                Some(k) => self.resolve(k).ok().and_then(|k| k.as_array().map(<[Object]>::to_vec)),
                None => None,
            };
            match (d.name("Type"), kids) {
                // Un nodo `/Pages` con `/Kids` invalido no aporta paginas.
                (Some(b"Pages"), None) => {}
                (Some(b"Page"), _) | (_, None) => {
                    if out.len() >= self.limits.max_objects {
                        return Err(Error::Limit("paginas"));
                    }
                    let media = here.media.as_ref().and_then(|m| self.rect(m)).unwrap_or([0.0, 0.0, 612.0, 792.0]);
                    let crop = here.crop.as_ref().and_then(|c| self.rect(c)).map(|c| intersect(c, media)).unwrap_or(media);
                    let rotate =
                        here.rotate.as_ref().and_then(|r| self.follow(r, false, |x| Ok(x.as_int())).ok().flatten()).unwrap_or(0).rem_euclid(360) as i32 / 90
                            * 90;
                    let resources = here.resources.as_ref().and_then(|r| self.resolve_shared(r).ok());
                    out.push(Page { id, dict: d.clone(), media_box: media, crop_box: crop, rotate, resources });
                }
                (_, Some(kids)) => {
                    for k in kids.into_iter().rev() {
                        stack.push((k, here.clone(), depth + 1));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Rectangulo `[a b c d]` normalizado; `None` si no es valido o es degenerado.
    pub fn rect(&self, o: &Object) -> Option<[f64; 4]> {
        // Sin copiar: un /MediaBox enorme heredado por muchas paginas no se copia en cada una.
        let v = self
            .follow(o, false, |o| {
                let Some(a) = o.as_array().filter(|a| a.len() == 4) else { return Ok(None) };
                let mut v = [0.0; 4];
                for (i, x) in a.iter().enumerate() {
                    match self.follow(x, false, |x| Ok(x.as_f64()))? {
                        Some(f) => v[i] = f,
                        None => return Ok(None),
                    }
                }
                Ok(Some(v))
            })
            .ok()??;
        let r = [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])];
        (r[2] - r[0] > 0.0 && r[3] - r[1] > 0.0).then_some(r)
    }
}

fn intersect(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    if r[2] > r[0] && r[3] > r[1] { r } else { b }
}

/// Deshace un nivel de la profundidad comun al salir.
struct DepthGuard<'a>(&'a Cell<usize>);

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}
