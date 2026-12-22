//! Contestar «no se encontro el modulo» a una carga que el sistema va a rechazar igual.
//!
//! En un proceso que solo admite binarios de Microsoft, el controlador de la GPU puede pedir
//! otra DLL suya que no lo es (un gancho de captura). El sistema la rechaza, pero tarda en
//! hacerlo: de decimas de segundo a minutos, con el dispositivo de Direct3D a medio crear, y
//! cada vez que se pide (medido en `docs/GPU.md`). Aqui se desvian las entradas `LoadLibrary*`
//! de la tabla de importaciones de ese modulo, y solo para esa ruta completa se contesta lo que
//! acabaria pasando: la DLL no entra. No se relaja nada del aislamiento.
//!
//! No se guarda ningun puntero al modulo desviado: si se descarga, no queda nada colgando, y si
//! vuelve a cargarse se desvia otra vez. Ante cualquier cosa inesperada se deja todo como esta
//! (se pierde el atajo, no otra cosa) y se anota una vez.

use crate::w32::{self, HANDLE, HMODULE, k32};
use std::ffi::c_void;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Los nombres que se desvian, en el orden de [`hooks`] y de [`ORIGINAL`].
const NAMES: [&[u8]; 4] = [b"LoadLibraryExW", b"LoadLibraryW", b"LoadLibraryExA", b"LoadLibraryA"];

/// Topes del analisis de una tabla de importaciones: mucho mas de lo que tiene ninguna imagen.
const MAX_DESCRIPTORS: usize = 4096;
const MAX_THUNKS: usize = 65_536;

struct Rule {
    /// Nombre del modulo que pide, en minusculas.
    importer: String,
    /// Ruta completa que se le niega, en minusculas (ASCII).
    path: Vec<u8>,
}

static RULE: OnceLock<Rule> = OnceLock::new();
/// La funcion del sistema que habia en cada entrada desviada (0: ninguna todavia).
static ORIGINAL: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static LOGGED: AtomicBool = AtomicBool::new(false);
static WATCHING: Mutex<bool> = Mutex::new(false);

/// En este proceso, cuando el modulo `importer` (nombre de archivo de una DLL, cargada ya o
/// despues) pida con `LoadLibrary*` exactamente `<System32>\<library>`, se le contesta
/// `ERROR_MOD_NOT_FOUND`. Cualquier otra carga, suya o de otro, sigue igual.
///
/// Una sola regla por proceso (repetirla no hace nada; otra distinta es un error). Hay que
/// llamarla antes de que `importer` haga su primera peticion y sin otros hilos usandolo.
///
/// Si no se puede aplicar (el modulo no importa esas funciones como se espera), no cambia nada y
/// se anota una vez en la salida de depuracion: la carga la rechaza el sistema, como sin esto.
pub fn refuse_library_load(importer: &str, library: &str) -> io::Result<()> {
    let plain = |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !plain(importer) || !plain(library) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nombre de biblioteca invalido"));
    }
    let mut path = crate::system::system_directory()?.into_os_string().into_string().unwrap_or_default();
    if path.is_empty() || !path.is_ascii() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "carpeta del sistema inesperada"));
    }
    path.push('\\');
    path.push_str(library);
    path.make_ascii_lowercase();
    let rule = RULE.get_or_init(|| Rule { importer: importer.to_ascii_lowercase(), path: path.clone().into_bytes() });
    if !rule.importer.eq_ignore_ascii_case(importer) || rule.path != path.as_bytes() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "ya hay otra carga negada"));
    }
    watch()?;
    let name = w32::wide(&rule.importer)?;
    // SAFETY: cadena terminada en NUL que vive durante la llamada; no cuenta referencias.
    let loaded = unsafe { k32::GetModuleHandleW(name.as_ptr()) };
    if !loaded.is_null() {
        let mut info = k32::MODULEINFO::default();
        // SAFETY: `loaded` es un modulo cargado e `info` es escribible con su tamano.
        let ok = unsafe { k32::K32GetModuleInformation(k32::GetCurrentProcess(), loaded, &mut info, size_of::<k32::MODULEINFO>() as u32) };
        if ok != 0 {
            patch(loaded.cast(), info.SizeOfImage as usize);
        }
    }
    Ok(())
}

/// Pide al cargador que avise de cada modulo que entre, una sola vez.
fn watch() -> io::Result<()> {
    let mut done = WATCHING.lock().unwrap_or_else(|p| p.into_inner());
    if *done {
        return Ok(());
    }
    let ntdll = w32::wide("ntdll.dll")?;
    // SAFETY: cadena terminada en NUL; ntdll esta siempre cargada y no se descarga.
    let ntdll = unsafe { k32::GetModuleHandleW(ntdll.as_ptr()) };
    let register = w32::proc_address(ntdll, "LdrRegisterDllNotification\0")?;
    // SAFETY: es la firma documentada de `LdrRegisterDllNotification`.
    let register: unsafe extern "system" fn(u32, unsafe extern "system" fn(u32, *const Loaded, *mut c_void), *mut c_void, *mut *mut c_void) -> i32 =
        unsafe { std::mem::transmute(register) };
    let mut cookie = std::ptr::null_mut();
    // SAFETY: `loaded_notice` es una funcion de este ejecutable (vive lo que el proceso, asi que
    // no hace falta darse de baja), no usa contexto y `cookie` es escribible.
    let status = unsafe { register(0, loaded_notice, std::ptr::null_mut(), &mut cookie) };
    if status < 0 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("sin avisos del cargador (0x{status:08x})")));
    }
    *done = true;
    Ok(())
}

/// `UNICODE_STRING`.
#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum: u16,
    buffer: *const u16,
}

/// `LDR_DLL_LOADED_NOTIFICATION_DATA`.
#[repr(C)]
struct Loaded {
    flags: u32,
    full_name: *const UnicodeString,
    base_name: *const UnicodeString,
    base: *mut u8,
    size: u32,
}

/// Aviso del cargador: el modulo esta mapeado y con sus importaciones resueltas, y aun no ha
/// ejecutado nada.
unsafe extern "system" fn loaded_notice(reason: u32, data: *const Loaded, _context: *mut c_void) {
    const LOADED: u32 = 1;
    let Some(rule) = RULE.get() else { return };
    if reason != LOADED || data.is_null() {
        return;
    }
    // SAFETY: el cargador pasa una estructura valida mientras dura el aviso, con `base_name`
    // apuntando a una `UNICODE_STRING` de `length` bytes.
    let (name, base, size) = unsafe {
        let d = &*data;
        // El cargador no pasa nulos, pero un trozo sobre un puntero nulo seria comportamiento
        // indefinido incluso con longitud cero.
        let Some(n) = d.base_name.as_ref() else { return };
        if n.buffer.is_null() {
            return;
        }
        (std::slice::from_raw_parts(n.buffer, usize::from(n.length) / 2), d.base, d.size as usize)
    };
    if name.len() == rule.importer.len() && name.iter().zip(rule.importer.bytes()).all(|(&c, w)| c < 128 && (c as u8).eq_ignore_ascii_case(&w)) {
        patch(base, size);
    }
}

/// Anota, una vez por proceso, que no se ha podido aplicar.
fn log(why: &str) {
    if !LOGGED.swap(true, Ordering::AcqRel) {
        let text = format!("rsmium: no se desvia la carga negada: {why}");
        // Sin `eprintln!`: entraria en panico si no se puede escribir, y aqui se llega desde el
        // aviso del cargador.
        let _ = writeln!(io::stderr(), "{text}");
        if let Ok(w) = w32::wide(&text) {
            // SAFETY: cadena terminada en NUL que vive durante la llamada.
            unsafe { k32::OutputDebugStringW(w.as_ptr()) };
        }
    }
}

/// Si las paginas de `[at, at + len)` estan reservadas con memoria y su proteccion esta en
/// `allowed`.
fn pages_are(at: *const u8, len: usize, allowed: u32) -> bool {
    let mut done = 0;
    while done < len {
        let mut info = k32::MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `VirtualQuery` admite cualquier direccion; `info` es escribible con su tamano.
        let n = unsafe { k32::VirtualQuery(at.wrapping_add(done).cast(), &mut info, size_of::<k32::MEMORY_BASIC_INFORMATION>()) };
        if n == 0 || info.State != k32::MEM_COMMIT || info.Protect & allowed == 0 || info.Protect & k32::PAGE_GUARD != 0 {
            return false;
        }
        let end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        let next = end.saturating_sub(at as usize);
        if next <= done {
            return false;
        }
        done = next;
    }
    true
}

/// Desvia las entradas del modulo cargado en `base`, de `size` bytes.
fn patch(base: *mut u8, size: usize) {
    const READABLE: u32 =
        k32::PAGE_READONLY | k32::PAGE_READWRITE | k32::PAGE_WRITECOPY | k32::PAGE_EXECUTE_READ | k32::PAGE_EXECUTE_READWRITE | k32::PAGE_EXECUTE_WRITECOPY;
    if base.is_null() || size == 0 || !pages_are(base, size, READABLE) {
        return log("imagen no legible");
    }
    // SAFETY: `base` es una imagen cargada de `size` bytes, con todas sus paginas reservadas y
    // legibles (comprobado arriba), que nadie descarga mientras se le avisa de su carga o la
    // tiene cargada quien llama a `refuse_library_load`. La vista compartida de la imagen acaba
    // antes de la primera escritura: `import_slots` devuelve desplazamientos, sin prestamos de ella.
    let image = unsafe { std::slice::from_raw_parts(base, size) };
    let slots = match import_slots(image) {
        Ok(s) if s.is_empty() => return log("el modulo no importa LoadLibrary"),
        Ok(s) => s,
        Err(why) => return log(why),
    };
    for slot in slots {
        // SAFETY: `import_slots` devuelve solo desplazamientos con sitio para un puntero dentro de
        // la imagen y alineados a el.
        let at = unsafe { base.add(slot.offset) };
        // SAFETY: `at` es una entrada de la tabla de importaciones de un modulo cargado.
        unsafe { divert(at.cast(), slot.name, slot.delayed) };
    }
}

/// Escribe en la entrada `slot` la funcion propia para `NAMES[name]`, y deja la pagina como
/// estaba.
///
/// # Safety
/// `slot` es una entrada (alineada) de la tabla de importaciones de `NAMES[name]` de un modulo
/// cargado.
unsafe fn divert(slot: *mut usize, name: usize, delayed: bool) {
    // Solo datos: con la proteccion de codigo dinamico (ACG), una pagina ejecutable que se hace
    // escribible no vuelve a ser ejecutable.
    const DATA: u32 = k32::PAGE_READONLY | k32::PAGE_READWRITE | k32::PAGE_WRITECOPY;
    if !pages_are(slot.cast(), size_of::<usize>(), DATA) {
        return log("la tabla de importaciones no esta en una pagina de datos");
    }
    // SAFETY: entrada legible y alineada (contrato); se lee y escribe entera de una vez.
    let entry = unsafe { AtomicUsize::from_ptr(slot) };
    let hook = hooks()[name];
    let current = entry.load(Ordering::Acquire);
    if current == hook {
        return;
    }
    let exported = |dll: &str| -> usize {
        let Ok(w) = w32::wide(dll) else { return 0 };
        // SAFETY: cadena terminada en NUL; estas dos DLL no se descargan nunca.
        let m: HMODULE = unsafe { k32::GetModuleHandleW(w.as_ptr()) };
        let Ok(symbol) = std::str::from_utf8(NAMES[name]) else { return 0 };
        w32::proc_address(m, &format!("{symbol}\0")).map_or(0, |p| p as usize)
    };
    let (in_kernel32, in_kernelbase) = (exported("kernel32.dll"), exported("kernelbase.dll"));
    // Lo que se llamara para las cargas que no son la negada. En una importacion normal tiene que
    // ser ya la funcion del sistema (si no, alguien mas la ha desviado y no se toca); en una
    // diferida aun es su resolvedor, que sobrescribiria la entrada: se usa la del sistema.
    let target = if delayed { in_kernel32 } else { current };
    if target == 0 || (target != in_kernel32 && target != in_kernelbase) {
        return log("la entrada no apunta a la funcion del sistema");
    }
    // Todas las candidatas son la misma funcion del sistema (la de kernel32 salta a la de
    // kernelbase): vale la primera que se guardo.
    let _ = ORIGINAL[name].compare_exchange(0, target, Ordering::AcqRel, Ordering::Acquire);
    let mut old = 0;
    // SAFETY: la pagina de la entrada es de datos (comprobado) y `old` es escribible.
    if unsafe { k32::VirtualProtect(slot.cast(), size_of::<usize>(), k32::PAGE_READWRITE, &mut old) } == 0 {
        return log("no se puede escribir la entrada");
    }
    entry.store(hook, Ordering::Release);
    let mut ignored = 0;
    // SAFETY: misma pagina, con la proteccion que tenia.
    if unsafe { k32::VirtualProtect(slot.cast(), size_of::<usize>(), old, &mut ignored) } == 0 {
        log("la pagina de la entrada se ha quedado escribible");
    }
}

/// Direcciones de las funciones propias, en el orden de [`NAMES`].
fn hooks() -> [usize; 4] {
    [load_ex_w as *const () as usize, load_w as *const () as usize, load_ex_a as *const () as usize, load_a as *const () as usize]
}

/// Si la cadena ancha o estrecha que empieza en `name` es la ruta negada (sin distinguir
/// mayusculas). No llama al sistema: el ultimo error del hilo queda como estaba.
///
/// # Safety
/// `name` es nulo o una cadena terminada en cero.
unsafe fn refused<C: Copy + Into<u32>>(name: *const C) -> bool {
    let Some(rule) = RULE.get() else { return false };
    if name.is_null() {
        return false;
    }
    for (i, &want) in rule.path.iter().enumerate() {
        // SAFETY: las anteriores no eran el cero final (ningun byte de la ruta lo es), asi que la
        // cadena llega al menos hasta aqui.
        let c: u32 = unsafe { *name.add(i) }.into();
        if c >= 128 || (c as u8).to_ascii_lowercase() != want {
            return false;
        }
    }
    // SAFETY: como arriba.
    unsafe { *name.add(rule.path.len()) }.into() == 0
}

fn not_found() -> HMODULE {
    k32::SetLastError(k32::ERROR_MOD_NOT_FOUND);
    std::ptr::null_mut()
}

/// # Safety
/// El contrato de `LoadLibraryExW`.
unsafe extern "system" fn load_ex_w(name: *const u16, file: HANDLE, flags: u32) -> HMODULE {
    // SAFETY: `name` es nulo o una cadena terminada en cero (contrato de la funcion).
    if unsafe { refused(name) } {
        return not_found();
    }
    // SAFETY: antes de escribir esta funcion en una entrada se guardo en `ORIGINAL[0]` la
    // `LoadLibraryExW` del sistema, con esta firma.
    let f: unsafe extern "system" fn(*const u16, HANDLE, u32) -> HMODULE = unsafe { std::mem::transmute(ORIGINAL[0].load(Ordering::Acquire)) };
    // SAFETY: los mismos argumentos que se recibieron.
    unsafe { f(name, file, flags) }
}

/// # Safety
/// El contrato de `LoadLibraryW`.
unsafe extern "system" fn load_w(name: *const u16) -> HMODULE {
    // SAFETY: como en [`load_ex_w`].
    if unsafe { refused(name) } {
        return not_found();
    }
    // SAFETY: `ORIGINAL[1]` es la `LoadLibraryW` del sistema.
    let f: unsafe extern "system" fn(*const u16) -> HMODULE = unsafe { std::mem::transmute(ORIGINAL[1].load(Ordering::Acquire)) };
    // SAFETY: el mismo argumento.
    unsafe { f(name) }
}

/// # Safety
/// El contrato de `LoadLibraryExA`.
unsafe extern "system" fn load_ex_a(name: *const u8, file: HANDLE, flags: u32) -> HMODULE {
    // SAFETY: como en [`load_ex_w`].
    if unsafe { refused(name) } {
        return not_found();
    }
    // SAFETY: `ORIGINAL[2]` es la `LoadLibraryExA` del sistema.
    let f: unsafe extern "system" fn(*const u8, HANDLE, u32) -> HMODULE = unsafe { std::mem::transmute(ORIGINAL[2].load(Ordering::Acquire)) };
    // SAFETY: los mismos argumentos.
    unsafe { f(name, file, flags) }
}

/// # Safety
/// El contrato de `LoadLibraryA`.
unsafe extern "system" fn load_a(name: *const u8) -> HMODULE {
    // SAFETY: como en [`load_ex_w`].
    if unsafe { refused(name) } {
        return not_found();
    }
    // SAFETY: `ORIGINAL[3]` es la `LoadLibraryA` del sistema.
    let f: unsafe extern "system" fn(*const u8) -> HMODULE = unsafe { std::mem::transmute(ORIGINAL[3].load(Ordering::Acquire)) };
    // SAFETY: el mismo argumento.
    unsafe { f(name) }
}

/// Una entrada que desviar: donde esta, cual de [`NAMES`] es y si es de una importacion diferida.
#[derive(Debug, PartialEq, Eq)]
struct Slot {
    offset: usize,
    name: usize,
    delayed: bool,
}

fn bytes<const N: usize>(image: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    at.checked_add(N).and_then(|end| image.get(at..end)).and_then(|s| s.try_into().ok()).ok_or("cabeceras cortadas")
}

fn u16_at(image: &[u8], at: usize) -> Result<u16, &'static str> {
    bytes(image, at).map(u16::from_le_bytes)
}

fn u32_at(image: &[u8], at: usize) -> Result<usize, &'static str> {
    bytes(image, at).map(|b| u32::from_le_bytes(b) as usize)
}

fn u64_at(image: &[u8], at: usize) -> Result<u64, &'static str> {
    bytes(image, at).map(u64::from_le_bytes)
}

/// Las entradas de [`NAMES`] en las tablas de importacion (normales y diferidas) de una imagen
/// PE de 64 bits tal como esta en memoria (desplazamientos = direcciones relativas). Todo lo que
/// se lee se comprueba contra el tamano de la imagen.
fn import_slots(image: &[u8]) -> Result<Vec<Slot>, &'static str> {
    if bytes(image, 0)? != *b"MZ" {
        return Err("no es una imagen");
    }
    let pe = u32_at(image, 0x3c)?;
    if bytes(image, pe)? != *b"PE\0\0" {
        return Err("sin cabecera PE");
    }
    let optional = pe + 24;
    if u16_at(image, optional)? != 0x20b {
        return Err("no es de 64 bits");
    }
    let directories = u32_at(image, optional + 108)?;
    let directory = |i: usize| -> Result<usize, &'static str> { if i < directories { u32_at(image, optional + 112 + 8 * i) } else { Ok(0) } };
    let mut found = Vec::new();

    let mut walk = |names_at: usize, table_at: usize, delayed: bool| -> Result<(), &'static str> {
        for i in 0..MAX_THUNKS {
            let thunk = u64_at(image, names_at + 8 * i)?;
            if thunk == 0 {
                return Ok(());
            }
            if thunk >> 63 != 0 {
                continue;
            }
            // Dos bytes de indicio y el nombre terminado en cero.
            let text = usize::try_from(thunk & 0x7fff_ffff).map_err(|_| "nombre fuera de la imagen")? + 2;
            let rest = image.get(text..).ok_or("nombre fuera de la imagen")?;
            let Some(name) = NAMES.iter().position(|n| rest.starts_with(n) && rest.get(n.len()) == Some(&0)) else { continue };
            let offset = table_at + 8 * i;
            if !offset.is_multiple_of(8) || offset + 8 > image.len() {
                return Err("entrada fuera de la imagen");
            }
            found.push(Slot { offset, name, delayed });
        }
        Err("tabla de importaciones sin fin")
    };

    let imports = directory(1)?;
    if imports != 0 {
        let mut ended = false;
        for d in 0..MAX_DESCRIPTORS {
            let at = imports + 20 * d;
            let (names_at, module, table_at) = (u32_at(image, at)?, u32_at(image, at + 12)?, u32_at(image, at + 16)?);
            if module == 0 {
                ended = true;
                break;
            }
            // Sin tabla de nombres aparte, los nombres ya no estan: el cargador los sobrescribio.
            if names_at != 0 {
                walk(names_at, table_at, false)?;
            }
        }
        if !ended {
            return Err("lista de importaciones sin fin");
        }
    }

    let delayed = directory(13)?;
    if delayed != 0 {
        let mut ended = false;
        for d in 0..MAX_DESCRIPTORS {
            let at = delayed + 32 * d;
            let (attributes, module) = (u32_at(image, at)?, u32_at(image, at + 4)?);
            if module == 0 {
                ended = true;
                break;
            }
            if attributes & 1 == 0 {
                return Err("importaciones diferidas con direcciones absolutas");
            }
            walk(u32_at(image, at + 16)?, u32_at(image, at + 12)?, true)?;
        }
        if !ended {
            return Err("lista de importaciones diferidas sin fin");
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(image: &mut [u8], at: usize, v: &[u8]) {
        image[at..at + v.len()].copy_from_slice(v);
    }

    /// Una imagen minima con una importacion normal (`LoadLibraryExW`, una ajena y una por
    /// numero) y una diferida (`LoadLibraryA`).
    fn image() -> Vec<u8> {
        let mut i = vec![0u8; 0x600];
        put(&mut i, 0, b"MZ");
        put(&mut i, 0x3c, &0x40u32.to_le_bytes());
        put(&mut i, 0x40, b"PE\0\0");
        let optional = 0x40 + 24;
        put(&mut i, optional, &0x20bu16.to_le_bytes());
        put(&mut i, optional + 108, &16u32.to_le_bytes());
        put(&mut i, optional + 112 + 8, &0x200u32.to_le_bytes());
        put(&mut i, optional + 112 + 8 * 13, &0x280u32.to_le_bytes());
        // Importacion normal: nombres en 0x300, direcciones en 0x340.
        put(&mut i, 0x200, &0x300u32.to_le_bytes());
        put(&mut i, 0x200 + 12, &0x500u32.to_le_bytes());
        put(&mut i, 0x200 + 16, &0x340u32.to_le_bytes());
        put(&mut i, 0x300, &0x400u64.to_le_bytes());
        put(&mut i, 0x308, &0x420u64.to_le_bytes());
        put(&mut i, 0x310, &(1u64 << 63 | 7).to_le_bytes());
        // Diferida: nombres en 0x380, direcciones en 0x3c0.
        put(&mut i, 0x280, &1u32.to_le_bytes());
        put(&mut i, 0x280 + 4, &0x500u32.to_le_bytes());
        put(&mut i, 0x280 + 12, &0x3c0u32.to_le_bytes());
        put(&mut i, 0x280 + 16, &0x380u32.to_le_bytes());
        put(&mut i, 0x380, &0x440u64.to_le_bytes());
        put(&mut i, 0x402, b"LoadLibraryExW\0");
        put(&mut i, 0x422, b"LoadLibraryExWXX\0");
        put(&mut i, 0x442, b"LoadLibraryA\0");
        i
    }

    #[test]
    fn finds_the_load_entries_by_name_in_both_tables() {
        let slots = import_slots(&image()).unwrap();
        assert_eq!(slots, [Slot { offset: 0x340, name: 0, delayed: false }, Slot { offset: 0x3c0, name: 3, delayed: true }]);
        // Sin directorio de importaciones no hay nada que desviar.
        let mut none = image();
        put(&mut none, 0x40 + 24 + 108, &0u32.to_le_bytes());
        assert_eq!(import_slots(&none), Ok(Vec::new()));
    }

    /// Cabeceras cortadas en cualquier punto o con cualquier valor: error o entradas dentro de la
    /// imagen, nunca una lectura fuera (que aqui seria un panico).
    #[test]
    fn hostile_headers_never_read_or_point_outside_the_image() {
        let whole = image();
        let check = |i: &[u8]| {
            if let Ok(slots) = import_slots(i) {
                assert!(slots.iter().all(|s| s.offset.is_multiple_of(8) && s.offset + 8 <= i.len()), "{slots:?} en {}", i.len());
            }
        };
        for len in 0..whole.len() {
            check(&whole[..len]);
        }
        for at in 0..whole.len() - 4 {
            for v in [0u32, 1, 7, 0x5f9, 0x600, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
                let mut i = whole.clone();
                put(&mut i, at, &v.to_le_bytes());
                check(&i);
            }
        }
    }

    fn module(name: &str) -> HMODULE {
        let w = w32::wide(name).unwrap();
        // SAFETY: cadena terminada en NUL.
        unsafe { k32::GetModuleHandleW(w.as_ptr()) }
    }

    /// Entradas de `module` desviadas aqui y cuantas tiene, y que sus paginas no quedan
    /// escribibles.
    fn diverted(module: HMODULE) -> (usize, usize) {
        let mut info = k32::MODULEINFO::default();
        // SAFETY: modulo cargado; `info` escribible con su tamano.
        assert_ne!(unsafe { k32::K32GetModuleInformation(k32::GetCurrentProcess(), module, &mut info, size_of::<k32::MODULEINFO>() as u32) }, 0);
        // SAFETY: imagen cargada de `SizeOfImage` bytes.
        let image = unsafe { std::slice::from_raw_parts(module.cast::<u8>(), info.SizeOfImage as usize) };
        let slots = import_slots(image).unwrap();
        let mine = slots
            .iter()
            .filter(|s| {
                let at = image[s.offset..].as_ptr();
                assert!(!pages_are(at, 8, k32::PAGE_EXECUTE_READ | k32::PAGE_EXECUTE_READWRITE | k32::PAGE_READWRITE), "entrada escribible o ejecutable");
                usize::from_le_bytes(image[s.offset..s.offset + 8].try_into().unwrap()) == hooks()[s.name]
            })
            .count();
        (mine, slots.len())
    }

    /// El modulo que pide puede cargarse despues de poner la regla, descargarse y volver: cada vez
    /// se desvia al entrar, y desviarlo otra vez no hace nada.
    #[test]
    fn a_module_loaded_later_is_diverted_each_time_it_comes_in() {
        const IMPORTER: &str = "credui.dll";
        assert!(module(IMPORTER).is_null(), "{IMPORTER} ya estaba cargada: la prueba necesita otra");
        refuse_library_load(IMPORTER, "fontsub.dll").unwrap();
        refuse_library_load(IMPORTER, "fontsub.dll").unwrap();
        assert_eq!(refuse_library_load(IMPORTER, "msimg32.dll").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(refuse_library_load("a\\b.dll", "fontsub.dll").unwrap_err().kind(), io::ErrorKind::InvalidInput);
        for _ in 0..2 {
            let m = w32::load_system_library(IMPORTER).unwrap();
            let (mine, all) = diverted(m);
            assert!(all > 0 && mine == all, "{mine} de {all}");
            refuse_library_load(IMPORTER, "fontsub.dll").unwrap();
            assert_eq!(diverted(m), (all, all));
            // SAFETY: cargado arriba por esta prueba y sin usar.
            unsafe { k32::FreeLibrary(m) };
            assert!(module(IMPORTER).is_null(), "sigue cargada");
        }
    }
}
