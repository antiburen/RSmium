//! Dialogos nativos de abrir, guardar y elegir carpeta (modales para la ventana propietaria).
//!
//! Se usan los dialogos modernos (`IFileDialog`). Si COM no esta disponible, abrir y guardar
//! recurren a los clasicos.

use super::Window;
use crate::w32::gui::{Comdlg32, GUID, OPENFILENAMEW, Ole32, Shell32, User32};
use crate::w32::{HRESULT, HWND, check_hr, wide};
use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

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

/// Botones de un aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buttons {
    /// Si y No; No por omision.
    YesNo,
    /// Reintentar y Cancelar.
    RetryCancel,
    Ok,
}

/// Aviso sin ventana propietaria, delante de las demas. `true` si se responde Si o Reintentar.
pub fn message(title: &str, text: &str, buttons: Buttons) -> bool {
    const MB_ICONWARNING: u32 = 0x30;
    const MB_SETFOREGROUND: u32 = 0x1_0000;
    const MB_DEFBUTTON2: u32 = 0x100;
    let flags = match buttons {
        Buttons::Ok => 0,
        Buttons::YesNo => 0x4 | MB_DEFBUTTON2,
        Buttons::RetryCancel => 0x5,
    };
    let Ok(u) = User32::get() else { return false };
    let (text, title) = (zstr(text), zstr(title));
    // SAFETY: cadenas terminadas en NUL que viven durante la llamada.
    let answer = unsafe { (u.MessageBoxW)(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), flags | MB_ICONWARNING | MB_SETFOREGROUND) };
    matches!(answer, 4 | 6)
}

/// Dialogo de abrir. Vacio si el usuario cancela.
pub fn open_files(owner: Option<&Window>, title: &str, filters: &[FileFilter], multiple: bool) -> io::Result<Vec<PathBuf>> {
    if let Ok(d) = FileDialog::new(Kind::Open { multiple }, title, filters, "", None) {
        return d.show(owner);
    }
    let flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | if multiple { OFN_ALLOWMULTISELECT } else { 0 };
    let Some(buf) = run(owner, title, filters, "", flags, false)? else { return Ok(Vec::new()) };
    Ok(parse_multi(&buf))
}

/// Dialogo de guardar con nombre propuesto. `None` si el usuario cancela.
pub fn save_file(owner: Option<&Window>, title: &str, filters: &[FileFilter], suggested_name: &str) -> io::Result<Option<PathBuf>> {
    save_file_in(owner, title, filters, suggested_name, None)
}

/// Como [`save_file`], empezando en la carpeta `folder` si se da.
pub fn save_file_in(owner: Option<&Window>, title: &str, filters: &[FileFilter], suggested_name: &str, folder: Option<&Path>) -> io::Result<Option<PathBuf>> {
    let name = clean_name(suggested_name);
    if let Ok(d) = FileDialog::new(Kind::Save, title, filters, &name, folder) {
        return Ok(d.show(owner)?.into_iter().next());
    }
    let initial = match folder {
        Some(f) => f.join(&name).to_string_lossy().into_owned(),
        None => name,
    };
    let flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    Ok(run(owner, title, filters, &initial, flags, true)?.and_then(|b| parse_multi(&b).into_iter().next()))
}

/// Selector de carpeta, empezando en `initial` si se da. `None` si el usuario cancela.
pub fn pick_folder(owner: Option<&Window>, title: &str, initial: Option<&Path>) -> io::Result<Option<PathBuf>> {
    let d = FileDialog::new(Kind::Folder, title, &[], "", initial)?;
    Ok(d.show(owner)?.into_iter().next())
}

/// Una ventana como duena de un dialogo que se muestra desde otro hilo.
#[derive(Clone, Copy, Debug)]
pub struct DialogOwner(usize);

impl DialogOwner {
    pub fn of(w: &Window) -> DialogOwner {
        DialogOwner(w.hwnd() as usize)
    }
}

/// El dialogo de abrir para una pagina (archivos, o una carpeta con `folder`), pensado para su
/// propio hilo: no vuelve hasta que se cierra. Vacio si se cancela. Sin `remember` (incognito),
/// lo elegido no queda en los recientes de Windows.
pub fn choose(owner: DialogOwner, title: &str, filters: &[FileFilter], multiple: bool, folder: bool, remember: bool) -> io::Result<Vec<PathBuf>> {
    let kind = if folder { Kind::Folder } else { Kind::Open { multiple } };
    let d = FileDialog::new(kind, title, filters, "", None)?;
    if !remember {
        let options = d.options()? | FOS_DONTADDTORECENT;
        // SAFETY: firma de IFileDialog::SetOptions.
        check_hr(unsafe { d.dlg.method::<HrU32>(SET_OPTIONS)(d.dlg.0, options) })?;
    }
    d.show_over(owner.0 as HWND)
}

/// Nombre de archivo sin separadores ni caracteres que Windows no admite.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()).collect()
}

// ---------- IFileDialog ----------

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
/// HRESULT_FROM_WIN32(ERROR_CANCELLED): el usuario cerro el dialogo.
const HR_CANCELLED: HRESULT = 0x8007_04C7_u32 as i32;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

const FOS_OVERWRITEPROMPT: u32 = 0x2;
const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const FOS_DONTADDTORECENT: u32 = 0x0200_0000;

/// Elementos maximos que se leen de una seleccion multiple.
const MAX_SELECTED: u32 = 10_000;
/// Unidades UTF-16 maximas de una ruta devuelta por el shell.
const MAX_PATH_UNITS: usize = 32_768;

// Posiciones en las tablas de metodos (IUnknown, IModalWindow, IFileDialog, IFileOpenDialog).
const RELEASE: usize = 2;
const SHOW: usize = 3;
const SET_FILE_TYPES: usize = 4;
const SET_FILE_TYPE_INDEX: usize = 5;
#[cfg(test)]
const GET_FILE_TYPE_INDEX: usize = 6;
const SET_OPTIONS: usize = 9;
const GET_OPTIONS: usize = 10;
const SET_FOLDER: usize = 12;
#[cfg(test)]
const GET_FOLDER: usize = 13;
const SET_FILE_NAME: usize = 15;
#[cfg(test)]
const GET_FILE_NAME: usize = 16;
const SET_TITLE: usize = 17;
const GET_RESULT: usize = 20;
const GET_RESULTS: usize = 27;
// IShellItem e IShellItemArray.
const ITEM_GET_DISPLAY_NAME: usize = 5;
const ARRAY_GET_COUNT: usize = 7;
const ARRAY_GET_ITEM_AT: usize = 8;

const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> GUID {
    GUID { data1, data2, data3, data4 }
}

const CLSID_FILE_OPEN_DIALOG: GUID = guid(0xDC1C_5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
const CLSID_FILE_SAVE_DIALOG: GUID = guid(0xC0B4_E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
const IID_IFILE_OPEN_DIALOG: GUID = guid(0xD57C_7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
const IID_IFILE_SAVE_DIALOG: GUID = guid(0x84BC_CD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
const IID_ISHELL_ITEM: GUID = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);

#[repr(C)]
/// COMDLG_FILTERSPEC.
struct FilterSpec {
    name: *const u16,
    spec: *const u16,
}

/// Puntero a una interfaz COM propio: se libera al soltarlo.
struct ComPtr(*mut c_void);

impl ComPtr {
    /// Metodo `index` de la tabla de la interfaz.
    ///
    /// # Safety
    /// `F` debe ser exactamente la firma de ese metodo, con el puntero a la interfaz primero.
    unsafe fn method<F: Copy>(&self, index: usize) -> F {
        debug_assert_eq!(size_of::<F>(), size_of::<usize>());
        // SAFETY: `self.0` es una interfaz viva; su primer campo apunta a la tabla de
        // metodos, que tiene al menos `index + 1` entradas segun su declaracion.
        unsafe {
            let table = *(self.0 as *const *const usize);
            std::mem::transmute_copy::<usize, F>(&*table.add(index))
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: `Release` es el tercer metodo de toda interfaz COM; se llama una vez.
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = self.method(RELEASE);
            release(self.0);
        }
    }
}

/// COM iniciado en este hilo; se cierra al soltarlo si lo inicio esta llamada.
struct ComInit {
    owned: bool,
}

impl ComInit {
    fn new() -> io::Result<ComInit> {
        let ole = Ole32::get()?;
        // SAFETY: reservado nulo y banderas documentadas.
        let hr = unsafe { (ole.CoInitializeEx)(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        match hr {
            // S_OK o S_FALSE: hay que equilibrar con CoUninitialize.
            0.. => Ok(ComInit { owned: true }),
            // Ya iniciado en otro modo: se usa tal cual.
            RPC_E_CHANGED_MODE => Ok(ComInit { owned: false }),
            e => Err(io::Error::from_raw_os_error(e)),
        }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.owned
            && let Ok(ole) = Ole32::get()
        {
            // SAFETY: equilibra el CoInitializeEx correcto de este mismo hilo.
            unsafe { (ole.CoUninitialize)() };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Open { multiple: bool },
    Save,
    Folder,
}

/// Dialogo preparado; se muestra con [`FileDialog::show`].
struct FileDialog {
    // Orden de los campos: la interfaz se suelta antes de cerrar COM.
    dlg: ComPtr,
    kind: Kind,
    _com: ComInit,
}

type HrU32 = unsafe extern "system" fn(*mut c_void, u32) -> HRESULT;
type HrOutU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT;
type HrStr = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
#[cfg(test)]
type HrOutStr = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT;
type HrPtr = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
type HrOutPtr = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;

impl FileDialog {
    fn new(kind: Kind, title: &str, filters: &[FileFilter], file_name: &str, folder: Option<&Path>) -> io::Result<FileDialog> {
        let com = ComInit::new()?;
        let ole = Ole32::get()?;
        let (clsid, iid) = match kind {
            Kind::Save => (&CLSID_FILE_SAVE_DIALOG, &IID_IFILE_SAVE_DIALOG),
            _ => (&CLSID_FILE_OPEN_DIALOG, &IID_IFILE_OPEN_DIALOG),
        };
        let mut p: *mut c_void = std::ptr::null_mut();
        // SAFETY: GUID constantes validos y `p` recibe la interfaz pedida.
        check_hr(unsafe { (ole.CoCreateInstance)(clsid, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid, &mut p) })?;
        if p.is_null() {
            return Err(io::Error::other("CoCreateInstance sin interfaz"));
        }
        let d = FileDialog { dlg: ComPtr(p), kind, _com: com };
        let mut opts = d.options()?;
        opts |= FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST;
        opts |= match kind {
            Kind::Open { multiple } => FOS_FILEMUSTEXIST | if multiple { FOS_ALLOWMULTISELECT } else { 0 },
            Kind::Save => FOS_OVERWRITEPROMPT,
            Kind::Folder => FOS_PICKFOLDERS,
        };
        // SAFETY: firma de IFileDialog::SetOptions.
        check_hr(unsafe { d.dlg.method::<HrU32>(SET_OPTIONS)(d.dlg.0, opts) })?;
        if !title.is_empty() {
            let t = zstr(title);
            // SAFETY: firma de IFileDialog::SetTitle; la cadena vive durante la llamada.
            check_hr(unsafe { d.dlg.method::<HrStr>(SET_TITLE)(d.dlg.0, t.as_ptr()) })?;
        }
        if kind != Kind::Folder && !filters.is_empty() {
            let texts: Vec<(Vec<u16>, Vec<u16>)> = filters.iter().map(|f| (zstr(&f.name), zstr(&f.patterns))).collect();
            let specs: Vec<FilterSpec> = texts.iter().map(|(n, p)| FilterSpec { name: n.as_ptr(), spec: p.as_ptr() }).collect();
            let set: unsafe extern "system" fn(*mut c_void, u32, *const FilterSpec) -> HRESULT;
            // SAFETY: firmas de SetFileTypes y SetFileTypeIndex; el dialogo copia las cadenas.
            unsafe {
                set = d.dlg.method(SET_FILE_TYPES);
                check_hr(set(d.dlg.0, specs.len() as u32, specs.as_ptr()))?;
                check_hr(d.dlg.method::<HrU32>(SET_FILE_TYPE_INDEX)(d.dlg.0, 1))?;
            }
        }
        if !file_name.is_empty() {
            let n = zstr(file_name);
            // SAFETY: firma de IFileDialog::SetFileName; la cadena vive durante la llamada.
            check_hr(unsafe { d.dlg.method::<HrStr>(SET_FILE_NAME)(d.dlg.0, n.as_ptr()) })?;
        }
        // Una carpeta que no existe se ignora: el dialogo abre la ultima usada.
        if let Some(item) = folder.and_then(|f| shell_item(f).ok()) {
            // SAFETY: firma de IFileDialog::SetFolder con un IShellItem vivo.
            let _ = unsafe { d.dlg.method::<HrPtr>(SET_FOLDER)(d.dlg.0, item.0) };
        }
        Ok(d)
    }

    fn options(&self) -> io::Result<u32> {
        let mut o = 0u32;
        // SAFETY: firma de IFileDialog::GetOptions.
        check_hr(unsafe { self.dlg.method::<HrOutU32>(GET_OPTIONS)(self.dlg.0, &mut o) })?;
        Ok(o)
    }

    /// Muestra el dialogo (modal) y devuelve lo elegido; vacio si se cancela.
    fn show(&self, owner: Option<&Window>) -> io::Result<Vec<PathBuf>> {
        self.show_over(owner.map_or(std::ptr::null_mut(), |w| w.hwnd()))
    }

    fn show_over(&self, hwnd: HWND) -> io::Result<Vec<PathBuf>> {
        // SAFETY: firma de IModalWindow::Show.
        let hr = unsafe { self.dlg.method::<HrPtr>(SHOW)(self.dlg.0, hwnd) };
        if hr == HR_CANCELLED {
            return Ok(Vec::new());
        }
        check_hr(hr)?;
        if self.kind == (Kind::Open { multiple: true }) {
            let array = self.out_ptr(GET_RESULTS)?;
            let mut n = 0u32;
            // SAFETY: firma de IShellItemArray::GetCount.
            check_hr(unsafe { array.method::<HrOutU32>(ARRAY_GET_COUNT)(array.0, &mut n) })?;
            let mut out = Vec::new();
            for i in 0..n.min(MAX_SELECTED) {
                let mut p: *mut c_void = std::ptr::null_mut();
                let get: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT;
                // SAFETY: firma de IShellItemArray::GetItemAt; `p` recibe una referencia propia.
                let hr = unsafe {
                    get = array.method(ARRAY_GET_ITEM_AT);
                    get(array.0, i, &mut p)
                };
                check_hr(hr)?;
                out.push(item_path(&ComPtr(p))?);
            }
            return Ok(out);
        }
        Ok(vec![item_path(&self.out_ptr(GET_RESULT)?)?])
    }

    /// Llama a un metodo que devuelve una interfaz nueva.
    fn out_ptr(&self, index: usize) -> io::Result<ComPtr> {
        let mut p: *mut c_void = std::ptr::null_mut();
        // SAFETY: `index` es GetResult, GetResults o GetFolder, todos con esta firma.
        check_hr(unsafe { self.dlg.method::<HrOutPtr>(index)(self.dlg.0, &mut p) })?;
        if p.is_null() {
            return Err(io::Error::other("el dialogo no devolvio resultado"));
        }
        Ok(ComPtr(p))
    }
}

/// IShellItem de una ruta del sistema de archivos.
fn shell_item(path: &Path) -> io::Result<ComPtr> {
    let shell = Shell32::get()?;
    let w = wide(path.as_os_str())?;
    let mut p: *mut c_void = std::ptr::null_mut();
    // SAFETY: cadena terminada en NUL y GUID constante; `p` recibe la interfaz.
    check_hr(unsafe { (shell.SHCreateItemFromParsingName)(w.as_ptr(), std::ptr::null_mut(), &IID_ISHELL_ITEM, &mut p) })?;
    if p.is_null() {
        return Err(io::Error::other("SHCreateItemFromParsingName sin interfaz"));
    }
    Ok(ComPtr(p))
}

/// Ruta de un IShellItem del sistema de archivos.
fn item_path(item: &ComPtr) -> io::Result<PathBuf> {
    let ole = Ole32::get()?;
    let mut p: *mut u16 = std::ptr::null_mut();
    let get: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> HRESULT;
    // SAFETY: firma de IShellItem::GetDisplayName; `p` recibe memoria de CoTaskMemAlloc.
    let hr = unsafe {
        get = item.method(ITEM_GET_DISPLAY_NAME);
        get(item.0, SIGDN_FILESYSPATH, &mut p)
    };
    check_hr(hr)?;
    take_co_string(ole, p).map(PathBuf::from)
}

/// Copia y libera una cadena reservada por el shell.
fn take_co_string(ole: &Ole32, p: *mut u16) -> io::Result<OsString> {
    if p.is_null() {
        return Err(io::Error::other("cadena nula"));
    }
    let mut n = 0usize;
    // SAFETY: el sistema devuelve una cadena terminada en NUL; se recorre hasta el NUL o el limite.
    while n < MAX_PATH_UNITS && unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    // SAFETY: `n` unidades validas leidas arriba.
    let s = OsString::from_wide(unsafe { std::slice::from_raw_parts(p, n) });
    // SAFETY: memoria reservada por el shell para el llamante; se libera una vez.
    unsafe { (ole.CoTaskMemFree)(p.cast()) };
    Ok(s)
}

#[cfg(test)]
impl FileDialog {
    fn file_name(&self) -> io::Result<OsString> {
        let mut p: *mut u16 = std::ptr::null_mut();
        // SAFETY: firma de IFileDialog::GetFileName.
        check_hr(unsafe { self.dlg.method::<HrOutStr>(GET_FILE_NAME)(self.dlg.0, &mut p) })?;
        take_co_string(Ole32::get()?, p)
    }

    fn folder(&self) -> io::Result<PathBuf> {
        item_path(&self.out_ptr(GET_FOLDER)?)
    }

    fn file_type_index(&self) -> io::Result<u32> {
        let mut i = 0u32;
        // SAFETY: firma de IFileDialog::GetFileTypeIndex.
        check_hr(unsafe { self.dlg.method::<HrOutU32>(GET_FILE_TYPE_INDEX)(self.dlg.0, &mut i) })?;
        Ok(i)
    }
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
        assert_eq!(clean_name("a/b:c?.txt"), "abc.txt");
    }

    /// Prepara los dialogos modernos sin mostrarlos (mostrarlos esperaria al usuario) y
    /// comprueba lo que se les dio leyendolo de vuelta.
    #[test]
    fn modern_dialogs_are_configured() {
        let dir = std::env::temp_dir();
        let same = |a: &Path, b: &Path| {
            // La misma carpeta puede llegar con nombre corto (8.3) o largo.
            let n = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            n(a) == n(b)
        };
        let filters = [FileFilter { name: "Texto".into(), patterns: "*.txt".into() }, FileFilter { name: "Todo".into(), patterns: "*.*".into() }];

        let d = FileDialog::new(Kind::Save, "Guardar", &filters, "informe.txt", Some(&dir)).unwrap();
        let o = d.options().unwrap();
        assert_eq!(o & (FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR), FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR);
        assert_eq!(d.file_name().unwrap(), "informe.txt");
        assert_eq!(d.file_type_index().unwrap(), 1);
        let f = d.folder().unwrap();
        assert!(same(&f, &dir), "{f:?} {dir:?}");

        let d = FileDialog::new(Kind::Open { multiple: true }, "Abrir", &filters, "", None).unwrap();
        let o = d.options().unwrap();
        assert_eq!(o & (FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST), FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST);
        assert_eq!(o & FOS_PICKFOLDERS, 0);

        let d = FileDialog::new(Kind::Folder, "Carpeta", &[], "", Some(&dir)).unwrap();
        assert_ne!(d.options().unwrap() & FOS_PICKFOLDERS, 0);
        assert!(same(&d.folder().unwrap(), &dir));
        // Una carpeta inexistente no impide preparar el dialogo.
        assert!(FileDialog::new(Kind::Folder, "", &[], "", Some(Path::new("Z:\\no\\existe\\rsm"))).is_ok());
    }
}
