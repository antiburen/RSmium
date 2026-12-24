//! La lectura de lo elegido, en hilos propios.

use crate::walk::Source;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// Un trozo de lo que se pide junto: bytes que ya se tienen o un rango de un archivo.
#[derive(Clone, Debug)]
pub enum Part {
    Bytes(Arc<[u8]>),
    File { source: Arc<Source>, offset: u64, len: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// El archivo no esta, no se puede abrir, cambio desde que se eligio o el rango no cabe en el.
    NotReadable,
    /// El sistema no da memoria para juntarlo.
    NoMemory,
}

/// Los trozos de `parts`, seguidos.
pub fn assemble(parts: &[Part]) -> Result<Vec<u8>, ReadError> {
    let total = parts.iter().try_fold(0u64, |n, p| {
        n.checked_add(match p {
            Part::Bytes(b) => b.len() as u64,
            Part::File { len, .. } => *len,
        })
    });
    let total = total.and_then(|n| usize::try_from(n).ok()).ok_or(ReadError::NoMemory)?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).map_err(|_| ReadError::NoMemory)?;
    for part in parts {
        match part {
            Part::Bytes(b) => out.extend_from_slice(b),
            Part::File { source, offset, len } => append(&mut out, source, *offset, *len)?,
        }
    }
    Ok(out)
}

fn append(out: &mut Vec<u8>, source: &Source, offset: u64, len: u64) -> Result<(), ReadError> {
    let fail = |_| ReadError::NotReadable;
    let mut file = open(source, offset, len)?;
    let before = out.len();
    let read = (&mut file).take(len).read_to_end(out).map_err(fail)?;
    // Cambiado mientras se leia: no vale.
    if read as u64 != len || !unchanged(&file, source) {
        out.truncate(before);
        return Err(ReadError::NotReadable);
    }
    Ok(())
}

/// El archivo de `source`, tal como estaba al elegirlo, puesto en `offset` para leer `len` bytes.
pub(crate) fn open(source: &Source, offset: u64, len: u64) -> Result<File, ReadError> {
    let fail = |_| ReadError::NotReadable;
    if offset.checked_add(len).is_none_or(|end| end > source.size) {
        return Err(ReadError::NotReadable);
    }
    let mut file = File::open(&source.path).map_err(fail)?;
    if !unchanged(&file, source) {
        return Err(ReadError::NotReadable);
    }
    file.seek(SeekFrom::Start(offset)).map_err(fail)?;
    Ok(file)
}

pub(crate) fn unchanged(f: &File, source: &Source) -> bool {
    f.metadata().is_ok_and(|m| m.is_file() && m.len() == source.size && m.modified().ok() == source.modified)
}

type Job = Box<dyn FnOnce() + Send>;

/// Hilos que leen a la vez.
const THREADS: usize = 4;
/// Y de ellos, como mucho, los de un mismo peticionario: uno con archivos en un disco lento no
/// para a los demas.
const PER_OWNER: usize = 2;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<(u32, Job)>,
    running: Vec<u32>,
    threads: usize,
    idle: usize,
    /// No pedir hilos al sistema: solo lo ponen las pruebas, para hacer como si no los diera.
    no_threads: bool,
}

/// Los hilos de lectura, compartidos por todos los peticionarios.
#[derive(Clone, Default)]
pub struct Readers(Arc<(Mutex<Queue>, Condvar)>);

impl Readers {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Si hay algun hilo de lectura, creando el primero si hace falta. `false`: el sistema no da
    /// ninguno, nada de lo que se pidiera se haria y quien lo pide tiene que contestar con error.
    #[must_use]
    pub fn available(&self) -> bool {
        let mut q = self.queue();
        if q.threads == 0 {
            self.add_thread(&mut q);
        }
        q.threads > 0
    }

    /// `job` en uno de los hilos, cuando le toque a `owner` (ver [`Self::available`]).
    pub fn run(&self, owner: u32, job: impl FnOnce() + Send + 'static) {
        let mut q = self.queue();
        q.waiting.push_back((owner, Box::new(job)));
        if q.idle == 0 && q.threads < THREADS {
            self.add_thread(&mut q);
        }
        drop(q);
        self.0.1.notify_all();
    }

    fn add_thread(&self, q: &mut Queue) {
        let readers = self.clone();
        if !q.no_threads && std::thread::Builder::new().name("rsm-files".into()).spawn(move || readers.work()).is_ok() {
            q.threads += 1;
        }
    }

    #[cfg(test)]
    pub(crate) fn refuse_threads(&self) {
        self.queue().no_threads = true;
    }

    /// Olvida lo que `owner` tenia esperando.
    pub fn forget(&self, owner: u32) {
        self.queue().waiting.retain(|(o, _)| *o != owner);
    }

    fn work(&self) {
        let mut q = self.queue();
        loop {
            let next = q.waiting.iter().position(|(o, _)| q.running.iter().filter(|r| *r == o).count() < PER_OWNER);
            let Some((owner, job)) = next.and_then(|i| q.waiting.remove(i)) else {
                q.idle += 1;
                q = self.0.1.wait(q).unwrap_or_else(PoisonError::into_inner);
                q.idle -= 1;
                continue;
            };
            q.running.push(owner);
            drop(q);
            job();
            q = self.queue();
            if let Some(i) = q.running.iter().position(|r| *r == owner) {
                q.running.swap_remove(i);
            }
            self.0.1.notify_all();
        }
    }
}
