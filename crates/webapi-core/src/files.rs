//! La lectura de lo que un `Blob` tiene en archivos elegidos (ver [`rsm_webapi_host::files`]).
//!
//! En la ventana se pide al navegador sin parar la pagina ([`read`]) y la respuesta llega por
//! [`data`]. Un worker lee esperando en su hilo, y tambien espera [`read_now`], que es para lo que
//! no puede seguir sin los bytes.

use crate::cx::{Cx, Res};
use crate::data::BlobData;
use crate::limits::MAX_BLOB_BYTES;
use crate::obj::{ObjData, Picked};
use rsm_dom::NodeId;
use rsm_js::{HostResult, Runtime, Value};
use rsm_webapi_host::files::{BlobBytes, ChosenFile, Piece};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// Cuanto se pide de una vez.
const CHUNK: u64 = 1 << 20;

/// Lo que se hace con los bytes; `None`: no se pudieron leer.
pub type Then = Box<dyn FnOnce(&Cx, &mut Runtime, Option<Arc<[u8]>>) -> Res<()>>;

/// Una lectura a medias, mientras espera un trozo.
pub struct Reading {
    rest: VecDeque<Piece>,
    done: Vec<u8>,
    asked: u32,
    then: Then,
}

/// Un selector abierto: el campo que lo pidio y lo que ha ido llegando.
pub struct Choosing {
    pub input: NodeId,
    /// Mantiene vivo el campo aunque salga del documento.
    pub keep: rsm_js::Rooted,
    pub got: Vec<ChosenFile>,
}

/// Un `FileList` con un `File` por cada uno de `files`.
pub fn new_list(cx: &Cx, rt: &mut Runtime, files: Vec<BlobData>) -> HostResult {
    let files: Rc<[BlobData]> = files.into();
    let c = cx.c().get("FileList");
    let list = cx.new_obj(rt, c, ObjData::FileList(files.clone()))?;
    let keep = rt.root(list);
    for (i, f) in (0..).zip(files.iter()) {
        let file = crate::data::new_blob(cx, rt, f.clone())?;
        let list = keep.get(rt);
        rt.define_property(list, &u32::to_string(&i), file, true).map_err(|e| cx.jerr(e))?;
    }
    Ok(keep.get(rt))
}

/// Un `FileList` con los objetos `File` de `files`, los mismos (el de un `DataTransfer`).
pub fn list_of_objects(cx: &Cx, rt: &mut Runtime, files: &[Value]) -> HostResult {
    let data: Vec<BlobData> = files.iter().filter_map(|&f| crate::data::blob_of(cx, rt, f)).collect();
    if data.len() != files.len() {
        return Err(cx.type_error(rt, "Not a File."));
    }
    let c = cx.c().get("FileList");
    let list = cx.new_obj(rt, c, ObjData::FileList(data.into()))?;
    let keep = rt.root(list);
    for (i, &file) in (0u32..).zip(files) {
        let list = keep.get(rt);
        rt.define_property(list, &i.to_string(), file, true).map_err(|e| cx.jerr(e))?;
    }
    Ok(keep.get(rt))
}

/// Los archivos de `v` si es un `FileList`.
pub fn list_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<Rc<[BlobData]>> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::FileList(f)) => Some(f.clone()),
        _ => None,
    }
}

/// Los archivos puestos en el campo `n`.
pub fn set_picked(cx: &Cx, rt: &mut Runtime, n: NodeId, picked: Option<Picked>) {
    cx.s.borrow_mut().node_extra.entry(n).or_default().picked = picked.map(Rc::new);
    // Lo pintado (el nombre del archivo, `:valid`) cambia.
    crate::forms::state_changed(cx, rt, n);
}

pub fn picked(cx: &Cx, n: NodeId) -> Option<Rc<Picked>> {
    cx.s.borrow().node_extra.get(&n).and_then(|x| x.picked.clone())
}

/// Lo que se puede juntar en memoria: `None` si `b` es demasiado grande o no hay sitio.
fn room(b: &BlobBytes) -> Option<Vec<u8>> {
    let len = usize::try_from(b.len()).ok().filter(|&n| n <= MAX_BLOB_BYTES)?;
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    Some(v)
}

/// Los bytes de `b`, esperando a lo que este en disco. `None`: no se pueden leer.
pub fn read_now(cx: &Cx, b: &BlobBytes) -> Option<Arc<[u8]>> {
    if let Some(m) = b.mem() {
        return Some(m.clone());
    }
    let mut out = room(b)?;
    for piece in b.pieces() {
        match piece {
            Piece::Mem(m) => out.extend_from_slice(&m),
            Piece::File { id, offset, len } => {
                let mut at = 0;
                while at < len {
                    let n = (len - at).min(CHUNK) as u32;
                    let data = cx.host().file_read_now(id, offset + at, n).filter(|d| d.len() == n as usize)?;
                    out.extend_from_slice(&data);
                    at += u64::from(n);
                }
            }
        }
    }
    Some(out.into())
}

/// `then` con los bytes de `b`: ya, si estan en memoria o el anfitrion no lee sin esperar (un
/// worker); si no, cuando lleguen.
pub fn read(cx: &Cx, rt: &mut Runtime, b: BlobBytes, then: Then) -> Res<()> {
    if let Some(m) = b.mem() {
        return then(cx, rt, Some(m.clone()));
    }
    let Some(done) = room(&b) else { return then(cx, rt, None) };
    next(cx, rt, Reading { rest: b.pieces().into(), done, asked: 0, then })
}

/// Junta lo que ya esta en memoria y pide el siguiente trozo de archivo; sin nada mas que pedir,
/// entrega.
fn next(cx: &Cx, rt: &mut Runtime, mut r: Reading) -> Res<()> {
    loop {
        match r.rest.front() {
            None => return (r.then)(cx, rt, Some(r.done.into())),
            Some(Piece::Mem(m)) => r.done.extend_from_slice(m),
            Some(&Piece::File { id, offset, len }) => {
                let n = len.min(CHUNK) as u32;
                let request = cx.host().file_read(id, offset, n);
                let Some(request) = request else {
                    // Sin lectura aparte: en el propio hilo.
                    let rest = BlobBytes::from_pieces(r.rest.into());
                    let all = read_now(cx, &rest).map(|b| {
                        r.done.extend_from_slice(&b);
                        Arc::from(r.done)
                    });
                    return (r.then)(cx, rt, all);
                };
                r.asked = n;
                cx.page.borrow_mut().reads.insert(request, r);
                return Ok(());
            }
        }
        r.rest.pop_front();
    }
}

/// Llega la respuesta a la lectura `request`.
pub fn data(cx: &Cx, rt: &mut Runtime, request: u32, data: Option<Vec<u8>>) -> Res<()> {
    let Some(mut r) = cx.page.borrow_mut().reads.remove(&request) else { return Ok(()) };
    let Some(data) = data.filter(|d| d.len() == r.asked as usize) else { return (r.then)(cx, rt, None) };
    r.done.extend_from_slice(&data);
    if let Some(Piece::File { offset, len, .. }) = r.rest.front_mut() {
        let got = u64::from(r.asked);
        (*offset, *len) = (*offset + got, *len - got);
        if *len == 0 {
            r.rest.pop_front();
        }
    }
    next(cx, rt, r)
}
