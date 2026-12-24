//! Archivos temporales que nadie mas abre y que el sistema borra al cerrarlos, tambien si el
//! proceso muere. [`sweep`] quita los que dejara un apagado brusco.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

const ACCESS: u32 = 0x8000_0000 | 0x4000_0000 | 0x0001_0000; // GENERIC_READ | GENERIC_WRITE | DELETE
const TEMPORARY: u32 = 0x100; // FILE_ATTRIBUTE_TEMPORARY: a disco solo si falta memoria
const DELETE_ON_CLOSE: u32 = 0x0400_0000;

/// Un temporal abierto. Al soltarlo desaparece.
pub struct Scratch(File);

impl Scratch {
    /// Uno nuevo en `dir`, que se crea si hace falta.
    pub fn create(dir: &Path) -> io::Result<Scratch> {
        std::fs::create_dir_all(dir)?;
        let mut name = [0u8; 8];
        crate::crypto::random_bytes(&mut name).map_err(|_| io::Error::other("aleatoriedad no disponible"))?;
        let path = dir.join(format!("{:016x}.tmp", u64::from_le_bytes(name)));
        let mut o = OpenOptions::new();
        o.read(true).write(true).create_new(true).share_mode(0).access_mode(ACCESS).attributes(TEMPORARY).custom_flags(DELETE_ON_CLOSE);
        o.open(path).map(Scratch)
    }

    pub fn write_at(&self, mut data: &[u8], mut at: u64) -> io::Result<()> {
        while !data.is_empty() {
            let n = self.0.seek_write(data, at)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            data = &data[n..];
            at += n as u64;
        }
        Ok(())
    }

    /// Llena `out` con lo que hay desde `at`.
    pub fn read_at(&self, mut out: &mut [u8], mut at: u64) -> io::Result<()> {
        while !out.is_empty() {
            let n = self.0.seek_read(out, at)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            out = &mut out[n..];
            at += n as u64;
        }
        Ok(())
    }
}

/// Borra los temporales que haya en `dir`; los que un proceso vivo tiene abiertos no se dejan.
pub fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.path().extension().is_some_and(|x| x == "tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};

    const CHILD: &str = "RSM_SCRATCH_CHILD";

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-sys-scratch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn files(d: &Path) -> usize {
        std::fs::read_dir(d).map_or(0, |e| e.count())
    }

    #[test]
    fn what_is_written_is_read_and_nobody_else_opens_it() {
        let d = dir("basico");
        let s = Scratch::create(&d).unwrap();
        s.write_at(b"abcdef", 0).unwrap();
        s.write_at(b"gh", 6).unwrap();
        let mut out = [0; 5];
        s.read_at(&mut out, 3).unwrap();
        assert_eq!(&out, b"defgh");
        assert!(s.read_at(&mut out, 6).is_err());
        let path = std::fs::read_dir(&d).unwrap().next().unwrap().unwrap().path();
        assert!(std::fs::File::open(&path).is_err(), "exclusivo");
        // Lo de un apagado brusco se barre; lo de quien sigue vivo, no.
        std::fs::write(d.join("resto.tmp"), b"x").unwrap();
        sweep(&d);
        assert_eq!(files(&d), 1);
        s.read_at(&mut out, 0).unwrap();
        drop(s);
        assert_eq!(files(&d), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un proceso que crea un temporal y espera a que lo maten.
    #[test]
    fn scratch_child() {
        let Ok(d) = std::env::var(CHILD) else { return };
        let s = Scratch::create(Path::new(&d)).unwrap();
        s.write_at(b"x", 0).unwrap();
        println!("listo");
        std::io::stdout().flush().unwrap();
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // en pruebas no hay renderers en creacion
    fn a_killed_process_leaves_nothing_behind() {
        let d = dir("muerte");
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args(["--exact", "scratch::tests::scratch_child", "--nocapture", "--test-threads=1"])
            .env(CHILD, &d)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.map_while(Result::ok).any(|l| l.contains("listo")));
        assert_eq!(files(&d), 1);
        child.kill().unwrap();
        child.wait().unwrap();
        // El sistema lo borra al cerrar sus manejadores; el barrido del arranque, si no lo hizo.
        sweep(&d);
        assert_eq!(files(&d), 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}
