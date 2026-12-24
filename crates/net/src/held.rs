//! Cookies y HSTS guardados que estan y no se han podido leer: no se escriben encima, lo que se
//! borre mientras tanto se apunta en `<archivo>.borrar` y se aplica al leerlos, y entonces se
//! juntan con lo de ahora. Mientras tanto lo de ahora se guarda al lado
//! ([`rsm_sys::replace::beside`]) y se carga al arrancar, asi que no se olvida aunque lo de antes no
//! se lea nunca. Las cookies se retienen igual mientras no se sepan las reglas del usuario.

use crate::ClearFilter;
use crate::error::NetError;
use crate::store::{self, escape};
use rsm_sys::replace::Stored;
use std::path::{Path, PathBuf};

/// Borrados apuntados por almacen como mucho.
const MAX_GONE: usize = 10_000;
const NOTES_ENTROPY: &[u8] = b"rsmium-net-borrados-v1";

/// Un borrado pedido con el almacen retenido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gone {
    All,
    Matching(ClearFilter),
    /// Una cookie (lo que la identifica) o un host de HSTS.
    One(String),
}

impl Gone {
    /// Apunta `gone` en `list`; borrarlo todo deja lo demas sin efecto.
    pub(crate) fn note(list: &mut Vec<Gone>, gone: Gone) {
        let gone = match gone {
            Gone::Matching(f) if f == ClearFilter::all() => Gone::All,
            g => g,
        };
        if gone == Gone::All {
            list.clear();
        } else if list.first() == Some(&Gone::All) || list.len() >= MAX_GONE || list.contains(&gone) {
            return;
        }
        list.push(gone);
    }

    fn line(&self) -> String {
        match self {
            Gone::All => "*".into(),
            Gone::Matching(f) => format!("f\t{}\t{}\t{}", f.since, f.until, f.site.as_deref().map(escape).unwrap_or_default()),
            Gone::One(key) => format!("1\t{}", escape(key)),
        }
    }

    fn parse(line: &str) -> Option<Gone> {
        let f: Vec<&str> = line.split('\t').collect();
        match f[..] {
            ["*"] => Some(Gone::All),
            ["f", since, until, site] => {
                let site = Some(store::unescape(site)).filter(|s| !s.is_empty());
                Some(Gone::Matching(ClearFilter { since: since.parse().ok()?, until: until.parse().ok()?, site }))
            }
            ["1", key] => Some(Gone::One(store::unescape(key))),
            _ => None,
        }
    }
}

/// Un almacen que se puede retener.
pub(crate) trait Keep {
    /// Lo que se le ha borrado estando retenido; `None` si no lo esta.
    fn gone(&self) -> Option<Vec<Gone>>;
    fn hold(&self);
    fn note(&self, gone: Gone);
    /// Lo apuntado ya esta cumplido en el archivo.
    fn fulfilled(&self);
    /// Deja de estar retenido y junta lo de ahora, que manda, con lo que quede del archivo.
    fn release(&self, file: Option<&[u8]>);
    /// El contenido del archivo sin lo borrado.
    fn filtered(file: &[u8], gone: &[Gone]) -> Vec<u8>;
    fn load(&self, file: &[u8]);
    /// El contenido a guardar, si ha cambiado.
    fn snapshot(&self) -> Option<Vec<u8>>;
    /// Lo ultimo que dio [`Self::snapshot`] no se ha podido escribir.
    fn unsaved(&self);
}

fn notes_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".borrar");
    PathBuf::from(name)
}

/// Lo apuntado de `path`; `None` si esta y no se puede leer.
fn notes(path: &Path, patient: bool) -> Option<Vec<Gone>> {
    let file = notes_path(path);
    match store::load(&file, NOTES_ENTROPY, patient) {
        Stored::Value(data) => Some(String::from_utf8_lossy(&data).lines().filter_map(Gone::parse).collect()),
        Stored::Missing => Some(Vec::new()),
        Stored::Damaged => set_aside(&file).then(Vec::new),
        Stored::Unread => None,
    }
}

/// El archivo ya esta escrito entero: lo apuntado sobra.
pub(crate) fn written(path: &Path) {
    let _ = rsm_sys::replace::remove(&notes_path(path));
}

fn set_aside(path: &Path) -> bool {
    let done = rsm_sys::replace::set_aside(path).is_ok();
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let what = if done { "se ha apartado" } else { "no se ha podido apartar" };
    eprintln!("rsmium: {name} estaba danado y {what}");
    done
}

/// Carga `path` al arrancar, y lo que quedo al lado; si no se puede, `keeper` queda retenido.
/// `true` si lo de al lado esta y no se puede leer: entonces no se escribe encima.
pub(crate) fn open(keeper: &impl Keep, path: &Path, entropy: &[u8]) -> bool {
    let side = rsm_sys::replace::beside(path);
    let (mut newer, mut blocked) = (false, false);
    match store::load(&side, entropy, true) {
        Stored::Value(data) => {
            keeper.load(&data);
            newer = true;
        }
        Stored::Missing => {}
        Stored::Damaged => blocked = !set_aside(&side),
        Stored::Unread => blocked = true,
    }
    let kept = notes(path, true);
    let file = store::load(path, entropy, true);
    match (file, kept) {
        (Stored::Value(data), Some(gone)) if gone.is_empty() && !newer => keeper.load(&data),
        (Stored::Missing, Some(gone)) if gone.is_empty() && !newer => {}
        (_, gone) => {
            keeper.hold();
            gone.into_iter().flatten().for_each(|g| keeper.note(g));
            settle(keeper, path, entropy, true, false);
        }
    }
    blocked
}

/// Guarda lo que haya cambiado: en su sitio o, sin haber leido lo que habia, al lado (`blocked`: ni
/// ahi, que lo de al lado tampoco se lee).
pub(crate) fn persist(keeper: &impl Keep, path: &Path, entropy: &[u8], blocked: bool, rules_unknown: bool) -> Result<(), NetError> {
    let held = keeper.gone().is_some();
    if held && (blocked || rules_unknown) {
        return Ok(());
    }
    let Some(snap) = keeper.snapshot() else { return Ok(()) };
    let side = rsm_sys::replace::beside(path);
    let done = store::save(if held { &side } else { path }, entropy, &snap);
    if done.is_err() {
        keeper.unsaved();
    } else if !held {
        written(path);
        if !blocked {
            let _ = rsm_sys::replace::remove(&side);
        }
    }
    done
}

/// Lo que se pueda hacer ahora con un almacen retenido. Con `rules_unknown` no deja de estarlo, pero
/// se cumplen los borrados. `patient`: esperando a quien tenga el archivo.
pub(crate) fn settle<K: Keep>(keeper: &K, path: &Path, entropy: &[u8], patient: bool, rules_unknown: bool) {
    if keeper.gone().is_none() {
        return;
    }
    // Sin lo apuntado en otro arranque no se junta nada.
    let Some(before) = notes(path, patient) else { return };
    before.iter().for_each(|g| keeper.note(g.clone()));
    let Some(gone) = keeper.gone() else { return };
    let fulfilled = || {
        keeper.fulfilled();
        written(path);
    };
    if gone.first() == Some(&Gone::All) {
        // Borrarlo todo no necesita leerlo.
        if rsm_sys::replace::remove(path).is_ok() {
            rsm_sys::replace::purge(path);
            fulfilled();
            if !rules_unknown {
                keeper.release(None);
            }
        }
    } else {
        match store::load(path, entropy, patient) {
            Stored::Value(data) if rules_unknown => {
                if !gone.is_empty() && store::save(path, entropy, &K::filtered(&data, &gone)).is_ok() {
                    fulfilled();
                }
            }
            Stored::Value(data) => keeper.release(Some(&data)),
            Stored::Missing => {
                fulfilled();
                if !rules_unknown {
                    keeper.release(None);
                }
            }
            Stored::Damaged => {
                if set_aside(path) && !rules_unknown {
                    keeper.release(None);
                }
            }
            Stored::Unread => {}
        }
    }
    // Lo que queda por cumplir sobrevive a este arranque.
    if let Some(left) = keeper.gone()
        && !left.is_empty()
        && left != before
    {
        let text: String = left.iter().map(|g| g.line() + "\n").collect();
        if store::save(&notes_path(path), NOTES_ENTROPY, text.as_bytes()).is_err() {
            eprintln!("rsmium: borrado sin apuntar");
        }
    }
}

#[cfg(all(test, windows))]
mod tests;
