use super::*;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;

/// Una carpeta propia bajo la temporal, borrada al soltarla.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("rsm-files-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn part(c: &Chosen, offset: u64, len: u64) -> Part {
    Part::File { source: c.source.clone(), offset, len }
}

#[test]
fn a_chosen_file_is_described_and_read_in_ranges() {
    let dir = Dir::new();
    let c = describe(&dir.file("Foto.JPG", b"0123456789")).unwrap();
    assert_eq!((c.name.as_str(), c.source.size, c.mime(), c.relative.as_str()), ("Foto.JPG", 10, "image/jpeg", ""));
    assert!(c.modified_ms() > 0.0);
    let parts = [Part::Bytes(Arc::from(&b"<"[..])), part(&c, 2, 3), part(&c, 9, 1), Part::Bytes(Arc::from(&b">"[..]))];
    assert_eq!(assemble(&parts).unwrap(), b"<2349>");
    assert_eq!(assemble(&[part(&c, 8, 3)]), Err(ReadError::NotReadable), "fuera del archivo");
    assert_eq!(assemble(&[part(&c, u64::MAX, 2)]), Err(ReadError::NotReadable));
    assert!(describe(&dir.0).is_none(), "una carpeta no es un archivo");
    assert!(describe(&dir.0.join("no")).is_none());
    assert_eq!((mime("a.tar.gz"), mime("sin"), mime("x.raro")), ("application/gzip", "", ""));
}

#[test]
fn a_file_that_changed_or_is_gone_is_not_read() {
    let dir = Dir::new();
    let path = dir.file("a.txt", b"uno");
    let c = describe(&path).unwrap();
    std::fs::write(&path, b"otro contenido").unwrap();
    assert_eq!(assemble(&[part(&c, 0, 3)]), Err(ReadError::NotReadable));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(assemble(&[part(&c, 0, 3)]), Err(ReadError::NotReadable));
}

#[test]
fn a_folder_gives_its_files_by_name_with_their_way_from_it() {
    let dir = Dir::new();
    for name in ["carpeta/b.txt", "carpeta/a.txt", "carpeta/sub/c.txt", "carpeta/sub/d/e.txt", "fuera.txt"] {
        dir.file(name, b"x");
    }
    let root = dir.0.join("carpeta");
    let found = folder(&root, &AtomicBool::new(false)).unwrap();
    let ways: Vec<&str> = found.iter().map(|c| c.relative.as_str()).collect();
    assert_eq!(ways, ["carpeta/a.txt", "carpeta/b.txt", "carpeta/sub/c.txt", "carpeta/sub/d/e.txt"]);
    assert!(folder(&root, &AtomicBool::new(true)).is_none(), "cancelado");
    assert!(folder(&root.join("no"), &AtomicBool::new(false)).is_none());
}

#[test]
fn a_grant_is_only_for_its_owner_while_it_lives() {
    let dir = Dir::new();
    let c = describe(&dir.file("a", b"x")).unwrap();
    let mut grants = Grants::<(u32, u32)>::default();
    let (a, b) = (grants.add((1, 1), &c), grants.add((2, 1), &c));
    assert_ne!(a, b);
    assert!(grants.get(a, |o| o.0 == 1).is_some());
    assert!(grants.get(a, |o| o.0 == 2).is_none(), "de otro");
    assert!(grants.get(99, |_| true).is_none());
    assert_eq!(grants.count((1, 1)), 1);
    grants.retain(|o| o.0 != 1);
    assert!(grants.get(a, |_| true).is_none() && grants.get(b, |_| true).is_some());
    assert!(grants.add((1, 1), &c) > b, "un numero no se repite");
}

#[test]
fn one_owner_does_not_take_all_the_reading_threads() {
    let readers = Readers::default();
    let (started, got) = mpsc::channel();
    let gate = Arc::new(std::sync::Mutex::new(()));
    let held = gate.lock().unwrap();
    for i in 0..4 {
        let (started, gate) = (started.clone(), gate.clone());
        readers.run(1, move || {
            started.send((1, i)).unwrap();
            drop(gate.lock());
        });
    }
    let other = started.clone();
    readers.run(2, move || other.send((2, 0)).unwrap());
    let wait = std::time::Duration::from_secs(60);
    let mut first: Vec<(u32, u32)> = (0..3).map(|_| got.recv_timeout(wait).unwrap()).collect();
    first.sort_unstable();
    assert_eq!(first, [(1, 0), (1, 1), (2, 0)], "el tercero del primero espera, el segundo no");
    readers.forget(1);
    drop(held);
    drop(started);
    assert!(got.recv_timeout(wait).is_err(), "lo olvidado no corre");
}

#[test]
fn without_a_single_thread_the_caller_is_told() {
    let readers = Readers::default();
    readers.refuse_threads();
    assert!(!readers.available());
    assert!(Readers::default().available());
}

#[test]
fn a_body_read_from_disk_gives_exactly_its_length() {
    let dir = Dir::new();
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let c = describe(&dir.file("a.bin", &data)).unwrap();
    let pieces =
        Arc::new(Pieces::new(vec![Part::Bytes(Arc::from(&b"<"[..])), part(&c, 10, 90_000), part(&c, 0, 5), Part::Bytes(Arc::from(&b">"[..]))]).unwrap());
    assert_eq!(pieces.len(), 90_007);
    let want: Vec<u8> = [&b"<"[..], &data[10..90_010], &data[..5], b">"].concat();
    // Cada lectura de principio a fin da lo mismo, en los trozos que se pidan.
    for step in [1 << 20, 4096, 7] {
        let (mut reader, mut got, mut buf) = (pieces.reader(), Vec::new(), vec![0; step]);
        loop {
            let n = reader.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert!(got == want, "{step}: {} bytes", got.len());
    }
    assert_eq!(Pieces::new(vec![part(&c, 99_999, 2)]).unwrap_err(), ReadError::NotReadable, "fuera del archivo");
}

#[test]
fn a_file_that_changes_under_the_reader_is_an_error_not_other_bytes() {
    let dir = Dir::new();
    for (name, change) in [("encoge", 0), ("crece", 1), ("desaparece", 2)] {
        let path = dir.file(name, &[1; 50_000]);
        let c = describe(&path).unwrap();
        let pieces = Arc::new(Pieces::new(vec![part(&c, 0, 50_000)]).unwrap());
        let mut reader = pieces.reader();
        let mut buf = [0; 1000];
        if change < 2 {
            reader.read_exact(&mut buf).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_len(if change == 0 { 500 } else { 60_000 }).unwrap();
        } else {
            // Quitado antes de empezar este envio.
            std::fs::remove_file(&path).unwrap();
        }
        assert!(reader.read_exact(&mut buf).is_err(), "{name}");
        assert!(pieces.reader().read_exact(&mut buf).is_err(), "{name}: otro envio");
        assert_eq!(Pieces::new(vec![part(&c, 0, 1)]).unwrap_err(), ReadError::NotReadable, "{name}");
    }
}
