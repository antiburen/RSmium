//! Un solo navegador por perfil, como Chrome: otro arranque mientras esta abierto le pasa lo que se
//! le pidio y termina. Dos procesos con el mismo perfil se pisarian lo que guardan.

use rsm_sys::system::SingleInstance;
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// Lo que pide un arranque.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Launch {
    pub incognito: bool,
    pub urls: Vec<String>,
}

impl Launch {
    /// Un byte (incognito) y las direcciones separadas por nulos. Las que no quepan se quedan.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![u8::from(self.incognito)];
        for u in &self.urls {
            if out.len() + u.len() < rsm_sys::window::MAX_LOOP_MESSAGE {
                out.extend_from_slice(u.as_bytes());
                out.push(0);
            }
        }
        out
    }

    pub(crate) fn decode(data: &[u8]) -> Option<Launch> {
        let (&first, rest) = data.split_first()?;
        let text = std::str::from_utf8(rest).ok()?;
        Some(Launch { incognito: first != 0, urls: text.split_terminator('\0').map(str::to_string).collect() })
    }
}

/// Que hace este arranque.
pub(crate) enum Claim {
    /// Se ejecuta. Con el guardia es el navegador del perfil y escucha con ese nombre.
    Run(Option<(SingleInstance, String)>),
    /// Otro lo tenia abierto y ya ha recibido lo pedido.
    Forwarded,
    /// Otro tiene el perfil y no contesta: no se abre un segundo encima.
    Unreachable,
}

/// Toma el perfil de `dir` o, si otro lo tiene y `forward`, le pasa `request`. Sin `forward` (las
/// pruebas por guion) nunca se le pasa nada al que este abierto: puede ser el del usuario.
pub(crate) fn claim(dir: &Path, request: &Launch, forward: bool) -> Claim {
    let name = name_of(dir);
    let data = request.encode();
    // El otro puede estar arrancando (aun sin ventana) o cerrandose (aun con el perfil).
    let give_up = Instant::now() + Duration::from_secs(30);
    loop {
        match SingleInstance::acquire(&name) {
            Ok(Some(guard)) => return Claim::Run(Some((guard, name))),
            // `PermissionDenied`: lo tiene un proceso con mas privilegios.
            Err(e) if e.kind() != ErrorKind::PermissionDenied => return Claim::Run(None),
            _ if !forward => return Claim::Run(None),
            _ => {
                if rsm_sys::window::send_to_loop(&name, &data, Duration::from_secs(10)).is_ok() {
                    return Claim::Forwarded;
                }
            }
        }
        if Instant::now() >= give_up {
            return Claim::Unreachable;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// El mismo para todas las formas de escribir la carpeta del perfil.
fn name_of(dir: &Path) -> String {
    let _ = std::fs::create_dir_all(dir);
    let full = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    // FNV-1a: ha de dar lo mismo en dos versiones distintas del programa.
    let hash = full.to_string_lossy().to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!("rsmium.perfil.{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_arrives_as_it_was_sent() {
        for urls in [vec![], vec!["http://a.example/?q=1 2".to_string(), "b".to_string()]] {
            for incognito in [false, true] {
                let r = Launch { incognito, urls: urls.clone() };
                assert_eq!(Launch::decode(&r.encode()), Some(r));
            }
        }
        assert_eq!(Launch::decode(&[]), None);
        assert_eq!(Launch::decode(&[0, 0xFF]), None);
        let long = Launch { incognito: false, urls: vec!["x".repeat(rsm_sys::window::MAX_LOOP_MESSAGE), "y".into()] };
        assert_eq!(Launch::decode(&long.encode()).unwrap().urls, ["y"]);
    }

    #[test]
    fn one_profile_has_one_name_however_it_is_written() {
        let dir = std::env::temp_dir().join(format!("rsmium-instancia-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("x")).unwrap();
        let name = name_of(&dir);
        assert_eq!(name_of(&dir.join("x").join("..")), name);
        assert_ne!(name_of(&dir.join("x")), name);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
