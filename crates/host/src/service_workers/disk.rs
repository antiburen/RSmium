//! El almacen de registros en su propio hilo: abrirlo, leer y guardar tocan el disco, esperan a
//! que escriba y descifran, y con eso la ventana no se puede parar. Todo pasa por una cola, en
//! orden: lo que se pide despues ve lo de antes. Lo que se guarda se deja y no se espera.

use super::store::Store;
use rsm_idb::disk::Cipher;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

type Job = Box<dyn FnOnce(&mut Store) + Send>;

pub(super) struct Disk {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Disk {
    /// Abre el almacen de `dir` en su hilo, sin esperarlo, y le pasa `opened`. `None` si el
    /// sistema no da otro hilo.
    pub fn open(dir: &Path, cipher: Option<Arc<dyn Cipher>>, opened: impl FnOnce(&Store) + Send + 'static) -> Option<Disk> {
        let (jobs, queue) = channel::<Job>();
        let dir = dir.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("sw-disk".into())
            .spawn(move || {
                let mut store = Store::open(&dir, cipher);
                opened(&store);
                for job in queue {
                    job(&mut store);
                }
            })
            .ok()?;
        Some(Disk { jobs: Some(jobs), thread: Some(thread) })
    }

    /// Deja `job` en la cola.
    pub fn post(&self, job: impl FnOnce(&mut Store) + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Box::new(job));
        }
    }

    /// Lo que conteste `job`, despues de lo que ya esta en la cola. Si el hilo ya no esta, lo de
    /// no haber nada.
    pub fn ask<T: Default + Send + 'static>(&self, job: impl FnOnce(&mut Store) -> T + Send + 'static) -> T {
        let (answer, got) = channel();
        self.post(move |s| {
            let _ = answer.send(job(s));
        });
        got.recv().unwrap_or_default()
    }

    /// Espera a que lo de la cola este hecho.
    pub fn sync(&self) {
        self.ask(|_| ());
    }
}

/// Lo que quede en la cola se hace antes de soltarlo.
impl Drop for Disk {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_idb::tlv::Item;

    /// Guardar no espera al disco, y lo que se pide despues ve lo guardado.
    #[test]
    fn guardar_no_espera_y_va_en_orden() {
        let dir = std::env::temp_dir().join(format!("rsm-sw-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = ("https://a.example".to_string(), "https://a.example".to_string());
        let disk = Disk::open(&dir, None, |_| {}).expect("un hilo");
        // El disco se queda parado hasta que la prueba lo suelte.
        let (go, stopped) = channel::<()>();
        disk.post(move |_| {
            let _ = stopped.recv();
        });
        let (saved, items) = (key.clone(), vec![Item::str("uno")]);
        disk.post(move |s| s.save(&saved, &items));
        assert!(!dir.exists(), "guardar ha esperado al disco");
        go.send(()).expect("el hilo sigue");
        let asked = key.clone();
        assert_eq!(disk.ask(move |s| s.load(&asked)), vec![Item::str("uno")]);
        let gone = key.clone();
        disk.post(move |s| s.remove(&gone));
        let last = key.clone();
        disk.post(move |s| s.save(&last, &[Item::str("dos")]));
        drop(disk);
        let mut store = Store::open(&dir, None);
        assert_eq!(store.load(&key), vec![Item::str("dos")], "lo de la cola se ha perdido al soltarlo");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
