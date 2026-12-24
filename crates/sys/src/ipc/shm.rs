use crate::w32::{self, k32};
use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Tamano maximo de una region compartida.
pub const MAX_SHARED_BYTES: usize = 1 << 30;

/// Permisos con los que se entrega una region a otro proceso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedAccess {
    ReadOnly,
    ReadWrite,
}

/// Valor de un handle valido dentro de otro proceso concreto. Se envia por IPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedHandle(pub u64);

/// Region de memoria compartida mapeada en este proceso.
///
/// Otro proceso puede modificarla en cualquier momento, asi que la API no presta nunca
/// `&[u8]`: solo copia ([`read`](Self::read), [`write`](Self::write)) o accesos atomicos
/// alineados. El contenido leido debe validarse como hostil (puede estar a medio escribir).
pub struct SharedMemory {
    handle: OwnedHandle,
    ptr: NonNull<u8>,
    len: usize,
    access: SharedAccess,
}

// SAFETY: la region solo se toca con copias y atomicos; el puntero es valido mientras vive
// el valor y no hay estado interno no sincronizado.
unsafe impl Send for SharedMemory {}
// SAFETY: igual que `Send`: todos los accesos son copias o atomicos.
unsafe impl Sync for SharedMemory {}

fn map(handle: &OwnedHandle, access: SharedAccess) -> io::Result<(NonNull<u8>, usize)> {
    let flags = match access {
        SharedAccess::ReadOnly => k32::FILE_MAP_READ,
        SharedAccess::ReadWrite => k32::FILE_MAP_READ | k32::FILE_MAP_WRITE,
    };
    // SAFETY: `handle` es un handle valido; tamano 0 mapea la seccion completa.
    let p = unsafe { k32::MapViewOfFile(handle.as_raw_handle(), flags, 0, 0, 0) };
    let p = NonNull::new(p.cast::<u8>()).ok_or_else(io::Error::last_os_error)?;
    let mut info = std::mem::MaybeUninit::<k32::MEMORY_BASIC_INFORMATION>::zeroed();
    // SAFETY: `p` es una vista recien mapeada; `info` es escribible.
    let n = unsafe { k32::VirtualQuery(p.as_ptr().cast(), info.as_mut_ptr(), size_of::<k32::MEMORY_BASIC_INFORMATION>()) };
    if n == 0 {
        let e = io::Error::last_os_error();
        // SAFETY: `p` es la base de una vista mapeada arriba.
        unsafe { k32::UnmapViewOfFile(p.as_ptr().cast()) };
        return Err(e);
    }
    // SAFETY: VirtualQuery relleno la estructura.
    let region = unsafe { info.assume_init() }.RegionSize;
    Ok((p, region))
}

impl SharedMemory {
    /// Crea una region anonima de `len` bytes (a cero) con acceso de lectura y escritura.
    pub fn create(len: usize) -> io::Result<SharedMemory> {
        if len == 0 || len > MAX_SHARED_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "tamano de memoria compartida fuera de limites"));
        }
        let len64 = len as u64;
        // SAFETY: seccion anonima respaldada por el archivo de paginacion, sin nombre ni herencia.
        let h = unsafe {
            k32::CreateFileMappingW(
                w32::INVALID_HANDLE_VALUE,
                std::ptr::null(),
                k32::PAGE_READWRITE | k32::SEC_COMMIT,
                (len64 >> 32) as u32,
                len64 as u32,
                std::ptr::null(),
            )
        };
        let handle = w32::owned_or_null(h)?;
        let (ptr, region) = map(&handle, SharedAccess::ReadWrite)?;
        debug_assert!(region >= len);
        Ok(SharedMemory { handle, ptr, len, access: SharedAccess::ReadWrite })
    }

    /// Mapea un archivo entero en solo lectura. Sus paginas son de la cache del sistema: solo
    /// ocupan memoria las que se tocan, y las comparten todos los procesos que lo mapeen.
    pub fn from_file(file: &std::fs::File) -> io::Result<SharedMemory> {
        let len = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
        if len == 0 || len > MAX_SHARED_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "tamano de archivo fuera de limites"));
        }
        // SAFETY: `file` es un archivo abierto; tamano 0 abarca el archivo entero, sin nombre.
        let h = unsafe { k32::CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), k32::PAGE_READONLY, 0, 0, std::ptr::null()) };
        let handle = w32::owned_or_null(h)?;
        let (ptr, region) = map(&handle, SharedAccess::ReadOnly)?;
        if region < len {
            // SAFETY: `ptr` es la base de la vista recien mapeada.
            unsafe { k32::UnmapViewOfFile(ptr.as_ptr().cast()) };
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(SharedMemory { handle, ptr, len, access: SharedAccess::ReadOnly })
    }

    /// Toma un handle recibido de otro proceso (que lo duplico aqui con [`share_with`]).
    /// Si `value` no es una seccion mapeable con `access` o es menor que `len`, no se toma
    /// posesion del handle y se devuelve error.
    ///
    /// [`share_with`]: Self::share_with
    pub fn open_received(value: SharedHandle, len: usize, access: SharedAccess) -> io::Result<SharedMemory> {
        if len == 0 || len > MAX_SHARED_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "tamano de memoria compartida fuera de limites"));
        }
        let raw = usize::try_from(value.0).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))? as w32::HANDLE;
        if raw.is_null() || raw == w32::INVALID_HANDLE_VALUE {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        // SAFETY: se construye temporalmente para mapear; si falla se olvida sin cerrar, de modo
        // que un valor ajeno nunca se cierra por error.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        match map(&handle, access) {
            Ok((ptr, region)) if region >= len => Ok(SharedMemory { handle, ptr, len, access }),
            Ok((ptr, _)) => {
                // SAFETY: `ptr` es la base de la vista recien mapeada.
                unsafe { k32::UnmapViewOfFile(ptr.as_ptr().cast()) };
                std::mem::forget(handle);
                Err(io::Error::new(io::ErrorKind::InvalidData, "la seccion es menor que lo anunciado"))
            }
            Err(e) => {
                std::mem::forget(handle);
                Err(e)
            }
        }
    }

    /// Duplica el handle en `process` (que debe tener PROCESS_DUP_HANDLE) con solo los
    /// derechos de `access`. El valor devuelto es valido unicamente en ese proceso.
    pub fn share_with(&self, process: BorrowedHandle<'_>, access: SharedAccess) -> io::Result<SharedHandle> {
        if access == SharedAccess::ReadWrite && self.access != SharedAccess::ReadWrite {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "no se puede ampliar el acceso"));
        }
        let rights = match access {
            SharedAccess::ReadOnly => k32::FILE_MAP_READ,
            SharedAccess::ReadWrite => k32::FILE_MAP_READ | k32::FILE_MAP_WRITE,
        };
        let mut out: w32::HANDLE = std::ptr::null_mut();
        // SAFETY: handles validos; el destino recibe un handle no heredable con `rights`.
        w32::check(unsafe { k32::DuplicateHandle(k32::GetCurrentProcess(), self.handle.as_raw_handle(), process.as_raw_handle(), &mut out, rights, 0, 0) })?;
        Ok(SharedHandle(out as usize as u64))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn access(&self) -> SharedAccess {
        self.access
    }

    /// Inicio de la vista para quien copia directamente de ella (la GPU sube texturas desde
    /// aqui). Solo dentro de este crate y con el rango comprobado con [`Self::check_range`].
    pub(crate) fn base_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    pub(crate) fn check_range(&self, offset: usize, n: usize) -> io::Result<()> {
        self.range(offset, n)
    }

    fn range(&self, offset: usize, n: usize) -> io::Result<()> {
        match offset.checked_add(n) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "fuera de la region compartida")),
        }
    }

    /// Copia `dst.len()` bytes desde `offset`.
    pub fn read(&self, offset: usize, dst: &mut [u8]) -> io::Result<()> {
        self.range(offset, dst.len())?;
        // SAFETY: el rango esta dentro de la vista mapeada (comprobado) y `dst` no la solapa.
        // Otro proceso puede escribir a la vez: el resultado puede estar mezclado, pero la
        // memoria es siempre legible mientras la vista exista.
        unsafe { copiar_desde(self.ptr.as_ptr().add(offset), dst) };
        Ok(())
    }

    /// Copia `src` a partir de `offset`. Falla si la region es de solo lectura.
    pub fn write(&self, offset: usize, src: &[u8]) -> io::Result<()> {
        if self.access != SharedAccess::ReadWrite {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "region de solo lectura"));
        }
        self.range(offset, src.len())?;
        // SAFETY: rango comprobado, vista escribible y `src` no la solapa.
        unsafe { copiar_hacia(src, self.ptr.as_ptr().add(offset)) };
        Ok(())
    }

    /// Lectura atomica de un `u32` alineado.
    pub fn load_u32(&self, offset: usize) -> io::Result<u32> {
        Ok(self.atomic32(offset)?.load(Ordering::Acquire))
    }

    /// Lectura atomica de un `u64` alineado.
    pub fn load_u64(&self, offset: usize) -> io::Result<u64> {
        Ok(self.atomic64(offset)?.load(Ordering::Acquire))
    }

    /// Atomico `u32` alineado dentro de una region escribible.
    pub fn atomic_u32(&self, offset: usize) -> io::Result<&AtomicU32> {
        if self.access != SharedAccess::ReadWrite {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "region de solo lectura"));
        }
        self.atomic32(offset)
    }

    /// Atomico `u64` alineado dentro de una region escribible.
    pub fn atomic_u64(&self, offset: usize) -> io::Result<&AtomicU64> {
        if self.access != SharedAccess::ReadWrite {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "region de solo lectura"));
        }
        self.atomic64(offset)
    }

    fn atomic32(&self, offset: usize) -> io::Result<&AtomicU32> {
        self.range(offset, 4)?;
        if !offset.is_multiple_of(4) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "desplazamiento no alineado"));
        }
        // SAFETY: dentro de rango, alineado a 4 (la vista esta alineada a pagina) y vivo mientras
        // `self`. Los atomicos son la forma correcta de acceder a memoria modificada por otro.
        Ok(unsafe { AtomicU32::from_ptr(self.ptr.as_ptr().add(offset).cast()) })
    }

    fn atomic64(&self, offset: usize) -> io::Result<&AtomicU64> {
        self.range(offset, 8)?;
        if !offset.is_multiple_of(8) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "desplazamiento no alineado"));
        }
        // SAFETY: como en `atomic32`, con alineacion a 8.
        Ok(unsafe { AtomicU64::from_ptr(self.ptr.as_ptr().add(offset).cast()) })
    }
}

/// Copia `dst.len()` bytes desde `src` con lecturas volatiles: la memoria es de otro proceso y
/// puede cambiar durante la copia, y el compilador no debe suponer que no cambia (ni releer,
/// ni fusionar, ni deducir nada de lo leido). Palabras alineadas de 8 bytes y bytes en los bordes.
///
/// # Safety
/// `src..src + dst.len()` ha de ser legible durante toda la copia y no solapar `dst`.
unsafe fn copiar_desde(src: *const u8, dst: &mut [u8]) {
    let n = dst.len();
    let cabeza = src.align_offset(8).min(n);
    let mut i = 0;
    while i < cabeza {
        // SAFETY: `i < n`, dentro del rango legible.
        dst[i] = unsafe { src.add(i).read_volatile() };
        i += 1;
    }
    while i + 8 <= n {
        // SAFETY: `src + i` esta alineado a 8 (tras la cabeza) y los 8 bytes estan en el rango.
        let w = unsafe { src.add(i).cast::<u64>().read_volatile() };
        dst[i..i + 8].copy_from_slice(&w.to_ne_bytes());
        i += 8;
    }
    while i < n {
        // SAFETY: `i < n`, dentro del rango legible.
        dst[i] = unsafe { src.add(i).read_volatile() };
        i += 1;
    }
}

/// Como [`copiar_desde`], pero escribiendo `src` en `dst` con escrituras volatiles.
///
/// # Safety
/// `dst..dst + src.len()` ha de ser escribible durante toda la copia y no solapar `src`.
unsafe fn copiar_hacia(src: &[u8], dst: *mut u8) {
    let n = src.len();
    let cabeza = dst.align_offset(8).min(n);
    let mut i = 0;
    while i < cabeza {
        // SAFETY: `i < n`, dentro del rango escribible.
        unsafe { dst.add(i).write_volatile(src[i]) };
        i += 1;
    }
    while i + 8 <= n {
        let mut w = [0u8; 8];
        w.copy_from_slice(&src[i..i + 8]);
        // SAFETY: `dst + i` alineado a 8 y los 8 bytes dentro del rango.
        unsafe { dst.add(i).cast::<u64>().write_volatile(u64::from_ne_bytes(w)) };
        i += 8;
    }
    while i < n {
        // SAFETY: `i < n`, dentro del rango escribible.
        unsafe { dst.add(i).write_volatile(src[i]) };
        i += 1;
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: `ptr` es la base de la vista mapeada por este valor; ningun prestamo la
        // sobrevive porque todos estan ligados a `&self`.
        unsafe { k32::UnmapViewOfFile(self.ptr.as_ptr().cast()) };
    }
}

impl std::fmt::Debug for SharedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedMemory").field("len", &self.len).field("access", &self.access).finish()
    }
}

/// Archivo de solo lectura cuyo contenido no cambia mientras vive el valor, accesible sin copiarlo.
///
/// Con [`FrozenMemory::open_file`] el archivo se abre sin compartir la escritura
/// (`FILE_SHARE_READ`), asi que la apertura falla si alguien lo tiene abierto para escribir (o
/// tiene una seccion escribible suya), y nadie puede abrirlo para escribir, ni borrarlo ni
/// renombrarlo, mientras el handle siga abierto; el handle vive con el valor.
///
/// Con [`FrozenMemory::from_broker`] quien mantiene ese handle es el proceso broker. Ninguna
/// otra region recibida puede ser `FrozenMemory`: quien la envia podria tener una vista
/// escribible de la misma seccion; se lee con [`SharedMemory::read`].
pub struct FrozenMemory {
    m: SharedMemory,
    /// El handle que impide los cambios; `None`: lo tiene el broker.
    _file: Option<std::fs::File>,
}

impl FrozenMemory {
    /// Abre y mapea `path` entero en solo lectura, impidiendo que se modifique mientras viva.
    pub fn open_file(path: &std::path::Path) -> io::Result<FrozenMemory> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new().read(true).share_mode(k32::FILE_SHARE_READ).open(path)?;
        let m = SharedMemory::from_file(&file)?;
        Ok(FrozenMemory { m, _file: Some(file) })
    }

    /// La seccion de un archivo que el broker abrio con [`FrozenMemory::open_file`], compartio
    /// con [`FrozenMemory::share_with`] y mantiene abierto mientras este proceso viva.
    ///
    /// **Solo para eso, y nada lo puede comprobar desde aqui**: que el contenido no cambie es
    /// promesa de quien envia. Vale para el broker porque es quien lanzo este proceso y ya puede
    /// escribir en su memoria; no vale para secciones de nadie mas.
    pub fn from_broker(value: SharedHandle, len: usize) -> io::Result<FrozenMemory> {
        let m = SharedMemory::open_received(value, len, SharedAccess::ReadOnly)?;
        Ok(FrozenMemory { m, _file: None })
    }

    pub fn len(&self) -> usize {
        self.m.len
    }

    pub fn is_empty(&self) -> bool {
        self.m.len == 0
    }

    /// Comparte la seccion con `process` en solo lectura (alli se lee con copias).
    pub fn share_with(&self, process: BorrowedHandle<'_>) -> io::Result<SharedHandle> {
        self.m.share_with(process, SharedAccess::ReadOnly)
    }
}

impl AsRef<[u8]> for FrozenMemory {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: vista legible de al menos `len` bytes que vive con `self`. Nadie la modifica:
        // aqui es de solo lectura y el archivo esta abierto sin compartir la escritura mientras
        // viva `self`, por este proceso o por el broker (ver el tipo y `from_broker`).
        unsafe { std::slice::from_raw_parts(self.m.ptr.as_ptr(), self.m.len) }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsHandle;

    #[test]
    fn create_rw_and_bounds() {
        let m = SharedMemory::create(10_000).unwrap();
        m.write(9_990, &[1; 10]).unwrap();
        assert!(m.write(9_991, &[1; 10]).is_err());
        assert!(m.read(usize::MAX, &mut [0; 1]).is_err());
        let mut b = [0u8; 10];
        m.read(9_990, &mut b).unwrap();
        assert_eq!(b, [1; 10]);
        m.atomic_u32(0).unwrap().store(5, Ordering::Release);
        assert_eq!(m.load_u32(0).unwrap(), 5);
        assert!(m.atomic_u32(2).is_err());
        assert!(SharedMemory::create(0).is_err());
        assert!(SharedMemory::create(MAX_SHARED_BYTES + 1).is_err());
    }

    #[test]
    fn files_are_mapped_read_only() {
        let path = std::env::temp_dir().join(format!("rsm-mapa-{}", std::process::id()));
        std::fs::write(&path, b"contenido").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let m = SharedMemory::from_file(&file).unwrap();
        let h = m.share_with(crate::process::current_process().as_handle(), SharedAccess::ReadOnly).unwrap();
        assert!(m.share_with(crate::process::current_process().as_handle(), SharedAccess::ReadWrite).is_err());
        let copy = SharedMemory::open_received(h, 9, SharedAccess::ReadOnly).unwrap();
        drop((m, file));
        let mut b = [0u8; 9];
        copy.read(0, &mut b).unwrap();
        assert_eq!(&b, b"contenido");
        drop(copy);
        std::fs::write(&path, b"").unwrap();
        assert!(SharedMemory::from_file(&std::fs::File::open(&path).unwrap()).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    /// La revision lo mostro con una vista escribible de la misma seccion: un `&[u8]` vivo
    /// cambiaba debajo. `FrozenMemory` solo existe si nadie puede escribir el archivo.
    #[test]
    fn frozen_only_while_nobody_can_write() {
        let path = std::env::temp_dir().join(format!("rsm-congelado-{}", std::process::id()));
        std::fs::write(&path, b"fijo").unwrap();
        // Abierto para escribir por otro: no se congela.
        let w = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(FrozenMemory::open_file(&path).is_err());
        drop(w);
        // Una seccion escribible del archivo (sin su handle de archivo) tampoco lo deja.
        let rw = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        // SAFETY: handle de archivo valido; seccion sin nombre de lectura y escritura.
        let h = unsafe { k32::CreateFileMappingW(rw.as_raw_handle(), std::ptr::null(), k32::PAGE_READWRITE, 0, 0, std::ptr::null()) };
        let seccion = w32::owned_or_null(h).unwrap();
        drop(rw);
        assert!(FrozenMemory::open_file(&path).is_err());
        drop(seccion);
        // Congelado: nadie lo abre para escribir, ni lo borra, mientras viva.
        let f = FrozenMemory::open_file(&path).unwrap();
        assert_eq!(f.as_ref(), b"fijo");
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        let h = f.share_with(crate::process::current_process().as_handle()).unwrap();
        let ro = SharedMemory::open_received(h, 4, SharedAccess::ReadOnly).unwrap();
        assert!(ro.write(0, b"x").is_err());
        drop((f, ro));
        std::fs::write(&path, b"otro").unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    /// Lo que recibe quien no tiene el archivo: se presta mientras el otro lo mantiene congelado.
    #[test]
    fn a_broker_section_is_borrowed() {
        let path = std::env::temp_dir().join(format!("rsm-recibido-{}", std::process::id()));
        std::fs::write(&path, b"fuente").unwrap();
        let mine = FrozenMemory::open_file(&path).unwrap();
        let h = mine.share_with(crate::process::current_process().as_handle()).unwrap();
        let theirs = FrozenMemory::from_broker(h, 6).unwrap();
        assert_eq!(theirs.as_ref(), b"fuente");
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        let h = mine.share_with(crate::process::current_process().as_handle()).unwrap();
        assert!(FrozenMemory::from_broker(h, 1 << 20).is_err(), "mas de lo que hay");
        drop((theirs, mine));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn copies_at_every_alignment() {
        let m = SharedMemory::create(64).unwrap();
        let src: Vec<u8> = (1..=64).collect();
        for off in 0..9 {
            for n in [0, 1, 7, 8, 9, 17, 64 - off] {
                m.write(0, &[0; 64]).unwrap();
                m.write(off, &src[..n]).unwrap();
                let mut b = vec![0u8; n];
                m.read(off, &mut b).unwrap();
                assert_eq!(b, &src[..n], "{off} {n}");
                let mut todo = [0u8; 64];
                m.read(0, &mut todo).unwrap();
                assert!(todo[..off].iter().chain(&todo[off + n..]).all(|&x| x == 0));
            }
        }
    }

    #[test]
    fn share_into_self_readonly() {
        // Compartir con el propio proceso ejercita DuplicateHandle con derechos minimos.
        let m = SharedMemory::create(4096).unwrap();
        m.write(0, b"abc").unwrap();
        let proc_handle = crate::process::current_process();
        let h = m.share_with(proc_handle.as_handle(), SharedAccess::ReadOnly).unwrap();
        let ro = SharedMemory::open_received(h, 4096, SharedAccess::ReadOnly).unwrap();
        let mut b = [0u8; 3];
        ro.read(0, &mut b).unwrap();
        assert_eq!(&b, b"abc");
        assert!(ro.write(0, b"x").is_err());
        assert!(ro.atomic_u32(0).is_err());
        drop(ro);
        // Un handle de solo lectura no puede abrirse para escritura.
        let h2 = m.share_with(proc_handle.as_handle(), SharedAccess::ReadOnly).unwrap();
        assert!(SharedMemory::open_received(h2, 4096, SharedAccess::ReadWrite).is_err());
        // Anunciar mas tamano del real falla.
        let h3 = m.share_with(proc_handle.as_handle(), SharedAccess::ReadOnly).unwrap();
        assert!(SharedMemory::open_received(h3, 1 << 20, SharedAccess::ReadOnly).is_err());
    }
}
