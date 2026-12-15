//! Dialogos nativos de abrir y guardar archivo (modales para la ventana propietaria).

use super::Window;
use crate::w32::gui::{Comdlg32, OPENFILENAMEW};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

const OFN_OVERWRITEPROMPT: u32 = 0x2;
const OFN_HIDEREADONLY: u32 = 0x4;
const OFN_NOCHANGEDIR: u32 = 0x8;
const OFN_ALLOWMULTISELECT: u32 = 0x200;
const OFN_PATHMUSTEXIST: u32 = 0x800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const OFN_EXPLORER: u32 = 0x8_0000;
/// Unidades UTF-16 del bufer de resultado.
const RESULT_UNITS: usize = 64 * 1024;

/// Filtro: nombre visible y patrones separados por `;` (p. ej. `"*.png;*.jpg"`).
#[derive(Clone, Debug)]
pub struct FileFilter {
    pub name: String,
    pub patterns: String,
}

fn filter_string(filters: &[FileFilter]) -> Vec<u16> {
    let mut v = Vec::new();
    for f in filters {
        for s in [&f.name, &f.patterns] {
            v.extend(s.encode_utf16().filter(|&c| c != 0));
            v.push(0);
        }
    }
    v.push(0);
    v.push(0);
    v
}

fn zstr(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&c| c != 0).chain(std::iter::once(0)).collect()
}

fn run(owner: Option<&Window>, title: &str, filters: &[FileFilter], initial: &str, flags: u32, save: bool) -> io::Result<Option<Vec<u16>>> {
    let api = Comdlg32::get()?;
    let filter = filter_string(filters);
    let title = zstr(title);
    let mut buf = vec![0u16; RESULT_UNITS];
    for (i, c) in initial.encode_utf16().filter(|&c| c != 0).take(RESULT_UNITS - 2).enumerate() {
        buf[i] = c;
    }
    // SAFETY: OPENFILENAMEW a cero es valido; se rellenan los campos usados.
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner.map_or(std::ptr::null_mut(), |w| w.hwnd());
    ofn.lpstrFilter = if filters.is_empty() { std::ptr::null() } else { filter.as_ptr() };
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = RESULT_UNITS as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = flags | OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
    // SAFETY: todos los punteros de `ofn` viven durante la llamada modal.
    let ok = unsafe { if save { (api.GetSaveFileNameW)(&mut ofn) } else { (api.GetOpenFileNameW)(&mut ofn) } };
    if ok == 0 {
        // SAFETY: sin argumentos.
        let err = unsafe { (api.CommDlgExtendedError)() };
        return if err == 0 { Ok(None) } else { Err(io::Error::other(format!("dialogo comun 0x{err:x}"))) };
    }
    Ok(Some(buf))
}

/// Dialogo de abrir. Vacio si el usuario cancela.
pub fn open_files(owner: Option<&Window>, title: &str, filters: &[FileFilter], multiple: bool) -> io::Result<Vec<PathBuf>> {
    let flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | if multiple { OFN_ALLOWMULTISELECT } else { 0 };
    let Some(buf) = run(owner, title, filters, "", flags, false)? else { return Ok(Vec::new()) };
    Ok(parse_multi(&buf))
}

/// Dialogo de guardar con nombre propuesto. `None` si el usuario cancela.
pub fn save_file(owner: Option<&Window>, title: &str, filters: &[FileFilter], suggested_name: &str) -> io::Result<Option<PathBuf>> {
    let name: String = suggested_name.chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()).collect();
    let flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    Ok(run(owner, title, filters, &name, flags, true)?.and_then(|b| parse_multi(&b).into_iter().next()))
}

/// "ruta\0" o "carpeta\0a\0b\0\0".
fn parse_multi(buf: &[u16]) -> Vec<PathBuf> {
    let parts: Vec<&[u16]> = buf.split(|&c| c == 0).take_while(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [] => Vec::new(),
        [one] => vec![PathBuf::from(OsString::from_wide(one))],
        [dir, files @ ..] => {
            let dir = PathBuf::from(OsString::from_wide(dir));
            files.iter().map(|f| dir.join(OsString::from_wide(f))).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_results() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(parse_multi(&w("C:\\a\\b.txt\0\0")), vec![PathBuf::from("C:\\a\\b.txt")]);
        assert_eq!(parse_multi(&w("C:\\d\0x\0y\0\0")), vec![PathBuf::from("C:\\d\\x"), PathBuf::from("C:\\d\\y")]);
        assert!(parse_multi(&w("\0\0")).is_empty());
        let f = filter_string(&[FileFilter { name: "Imagenes".into(), patterns: "*.png".into() }]);
        assert_eq!(String::from_utf16(&f).unwrap(), "Imagenes\0*.png\0\0\0");
    }
}
