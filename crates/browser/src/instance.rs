//! Un solo navegador por perfil, como Chrome: otro arranque mientras esta abierto le pasa lo que se
//! le pidio y termina. Dos procesos con el mismo perfil se pisarian lo que guardan.

use crate::strings as s;
use rsm_sys::system::SingleInstance;
use rsm_sys::window::dialog::{Buttons, message};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// Lo que se espera a que el otro conteste antes de darlo por colgado (como Chrome).
const HUNG_AFTER: Duration = Duration::from_secs(20);

/// Lo que se le puede preguntar al usuario cuando el perfil esta ocupado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// El que lo tiene no responde: ¿cerrarlo y abrir este?
    CloseHung,
    /// Hay abierta una version que no se anunciaba: que la cierre y reintente.
    CloseOlder,
    /// Lo tiene otro al que no se puede ni hablar ni cerrar. Solo informa.
    Busy,
}

/// El aviso de `ask`. `true`: cerrar el colgado o reintentar.
pub(crate) fn dialog(ask: Ask) -> bool {
    let (text, buttons) = match ask {
        Ask::CloseHung => (s::PROFILE_HUNG, Buttons::YesNo),
        Ask::CloseOlder => (s::PROFILE_OLDER, Buttons::RetryCancel),
        Ask::Busy => (s::PROFILE_BUSY, Buttons::Ok),
    };
    message(s::APP_NAME, text, buttons)
}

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
    /// Otro tiene el perfil y no se abre un segundo encima: el usuario no quiso cerrarlo.
    NotOpened,
}

/// Toma el perfil de `dir` o, si otro lo tiene y `forward`, le pasa `request`. Sin `forward` (las
/// pruebas por guion) nunca se le pasa nada al que este abierto: puede ser el del usuario.
/// `older` son los ejecutables de versiones anteriores que pueden tener el perfil sin anunciarse.
pub(crate) fn claim(dir: &Path, request: &Launch, forward: bool, older: &[&str], ask: &dyn Fn(Ask) -> bool) -> Claim {
    let name = name_of(dir);
    let data = request.encode();
    // El otro puede estar arrancando (aun sin ventana), cerrandose (aun con el perfil) u ocupado.
    let mut give_up = Instant::now() + HUNG_AFTER;
    loop {
        let held = match SingleInstance::acquire(&name) {
            Ok(Some(guard)) => {
                while !older.is_empty() && rsm_sys::window::silent_browser_running(older) {
                    if !ask(Ask::CloseOlder) {
                        return Claim::NotOpened;
                    }
                }
                return Claim::Run(Some((guard, name)));
            }
            // `PermissionDenied`: lo tiene un proceso con mas privilegios.
            Err(e) if e.kind() != ErrorKind::PermissionDenied => return Claim::Run(None),
            _ if !forward => return Claim::Run(None),
            _ => rsm_sys::window::send_to_loop(&name, &data, HUNG_AFTER),
        };
        let Err(error) = held else { return Claim::Forwarded };
        if Instant::now() >= give_up {
            // Contesta a medias o nada: solo al colgado se le puede cerrar, y si el usuario quiere.
            if error.kind() != ErrorKind::TimedOut {
                ask(Ask::Busy);
                return Claim::NotOpened;
            }
            if !ask(Ask::CloseHung) {
                return Claim::NotOpened;
            }
            let closed = std::env::current_exe().and_then(|exe| rsm_sys::window::end_loop_owner(&name, &exe));
            if closed.is_err() {
                ask(Ask::Busy);
                return Claim::NotOpened;
            }
            give_up = Instant::now() + HUNG_AFTER;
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
