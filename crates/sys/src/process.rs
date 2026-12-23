//! Procesos: memoria por proceso, apertura de otros procesos y prioridad en segundo plano.

use crate::w32::{self, k32};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::Duration;

/// Handle (pseudo-handle) del proceso actual; no hace falta cerrarlo.
pub fn current_process() -> BorrowedHandle<'static> {
    // SAFETY: el pseudo-handle del proceso actual es valido durante toda la vida del proceso y
    // `BorrowedHandle` admite explicitamente el valor -1.
    unsafe { BorrowedHandle::borrow_raw(k32::GetCurrentProcess()) }
}

pub fn current_pid() -> u32 {
    k32::GetCurrentProcessId()
}

/// Identificador del hilo actual.
pub fn current_tid() -> u32 {
    k32::GetCurrentThreadId()
}

/// Memoria de un proceso en bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// Memoria privada comprometida (no compartible con otros procesos).
    pub private_bytes: u64,
    /// Paginas residentes en RAM (incluye las compartidas).
    pub working_set: u64,
    pub peak_working_set: u64,
}

/// Memoria de `process` (requiere PROCESS_QUERY_LIMITED_INFORMATION).
pub fn memory_usage(process: BorrowedHandle<'_>) -> io::Result<MemoryUsage> {
    let mut c = k32::PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<k32::PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `c` es escribible y su tamano va en `cb`.
    w32::check(unsafe { k32::K32GetProcessMemoryInfo(process.as_raw_handle(), &mut c, c.cb) })?;
    Ok(MemoryUsage { private_bytes: c.PrivateUsage as u64, working_set: c.WorkingSetSize as u64, peak_working_set: c.PeakWorkingSetSize as u64 })
}

pub fn current_memory_usage() -> io::Result<MemoryUsage> {
    memory_usage(current_process())
}

pub fn current_cpu_time() -> io::Result<std::time::Duration> {
    cpu_time(current_process())
}

/// Derechos con los que abrir otro proceso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessAccess {
    /// Consultar memoria y estado.
    QueryLimited,
    /// Consultar y leer su memoria.
    QueryAndRead,
    /// Consultar, cambiar prioridad y terminar.
    Manage,
}

/// Otro proceso abierto por PID.
#[derive(Debug)]
pub struct Process {
    handle: OwnedHandle,
    pid: u32,
}

impl Process {
    pub fn open(pid: u32, access: ProcessAccess) -> io::Result<Process> {
        let rights = match access {
            ProcessAccess::QueryLimited => k32::PROCESS_QUERY_LIMITED_INFORMATION,
            ProcessAccess::QueryAndRead => k32::PROCESS_QUERY_INFORMATION | k32::PROCESS_VM_READ,
            ProcessAccess::Manage => k32::PROCESS_QUERY_LIMITED_INFORMATION | k32::PROCESS_SET_INFORMATION | k32::PROCESS_TERMINATE | k32::SYNCHRONIZE,
        };
        // SAFETY: sin herencia; un PID invalido solo produce error.
        let h = unsafe { k32::OpenProcess(rights, 0, pid) };
        Ok(Process { handle: w32::owned_or_null(h)?, pid })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn memory_usage(&self) -> io::Result<MemoryUsage> {
        memory_usage(self.handle.as_handle())
    }

    pub fn set_background(&self, background: bool) -> io::Result<()> {
        set_background(self.handle.as_handle(), background)
    }

    /// El ejecutable que corre.
    pub fn image_path(&self) -> io::Result<PathBuf> {
        let mut name = vec![0u16; 32 * 1024];
        let mut len = name.len() as u32;
        // SAFETY: `name` tiene `len` unidades escribibles.
        w32::check(unsafe { k32::QueryFullProcessImageNameW(self.handle.as_raw_handle(), 0, name.as_mut_ptr(), &mut len) })?;
        Ok(PathBuf::from(OsString::from_wide(&name[..(len as usize).min(name.len())])))
    }

    /// Lo termina y espera como mucho `wait` a que acabe (requiere [`ProcessAccess::Manage`]).
    pub fn terminate(&self, wait: Duration) -> io::Result<()> {
        let h = self.handle.as_raw_handle();
        // SAFETY: handle propio de un proceso.
        w32::check(unsafe { k32::TerminateProcess(h, 1) })?;
        let ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: igual; con SYNCHRONIZE se puede esperar.
        if unsafe { k32::WaitForSingleObject(h, ms) } != k32::WAIT_OBJECT_0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "el proceso no ha terminado"));
        }
        Ok(())
    }
}

impl AsHandle for Process {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.handle.as_handle()
    }
}

/// Pasa un proceso a segundo plano (prioridad baja y EcoQoS) o lo devuelve a primer plano.
/// Requiere PROCESS_SET_INFORMATION.
pub fn set_background(process: BorrowedHandle<'_>, background: bool) -> io::Result<()> {
    let h = process.as_raw_handle();
    let class = if background { k32::IDLE_PRIORITY_CLASS } else { k32::NORMAL_PRIORITY_CLASS };
    // SAFETY: `h` es un handle de proceso valido.
    w32::check(unsafe { k32::SetPriorityClass(h, class) })?;
    let state = k32::PROCESS_POWER_THROTTLING_STATE {
        Version: k32::PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: k32::PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if background { k32::PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    // SAFETY: estructura valida con su tamano exacto.
    w32::check(unsafe {
        k32::SetProcessInformation(h, k32::ProcessPowerThrottling, (&raw const state).cast(), size_of::<k32::PROCESS_POWER_THROTTLING_STATE>() as u32)
    })
}

/// Da a un proceso prioridad algo mayor que la normal: para el que decodifica en tiempo real,
/// que gasta poco pero no puede esperar turno. No es la clase alta ni la de tiempo real, con
/// las que un proceso descontrolado dejaria al equipo sin responder.
pub fn set_realtime_media(process: BorrowedHandle<'_>) -> io::Result<()> {
    const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x8000;
    // SAFETY: `process` es un handle valido.
    w32::check(unsafe { k32::SetPriorityClass(process.as_raw_handle(), ABOVE_NORMAL_PRIORITY_CLASS) })
}

/// Sube al maximo, dentro de su proceso, la prioridad del hilo actual: solo para hilos que
/// trabajan un instante cada pocos milisegundos, como el que alimenta el audio.
pub fn raise_current_thread() -> io::Result<()> {
    const THREAD_PRIORITY_HIGHEST: i32 = 2;
    // SAFETY: pseudo-handle del hilo actual, siempre valido.
    w32::check(unsafe { k32::SetThreadPriority(k32::GetCurrentThread(), THREAD_PRIORITY_HIGHEST) })
}

/// Prepara el hilo actual para alimentar el audio: la prioridad mas alta dentro de su proceso,
/// fuera de EcoQoS aunque el proceso pase a segundo plano y, si el sistema lo admite, en la tarea
/// "Audio" de MMCSS (el planificador multimedia; se sale solo al acabar el hilo). Devuelve si
/// entro en MMCSS; el error es el de la prioridad o el de EcoQoS.
pub fn set_audio_thread() -> io::Result<bool> {
    raise_current_thread()?;
    let state = k32::THREAD_POWER_THROTTLING_STATE {
        Version: k32::THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: k32::THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: pseudo-handle del hilo actual y estructura valida con su tamano exacto.
    w32::check(unsafe {
        k32::SetThreadInformation(
            k32::GetCurrentThread(),
            k32::ThreadPowerThrottling,
            (&raw const state).cast(),
            size_of::<k32::THREAD_POWER_THROTTLING_STATE>() as u32,
        )
    })?;
    let task: [u16; 6] = [b'A' as u16, b'u' as u16, b'd' as u16, b'i' as u16, b'o' as u16, 0];
    let mut index = 0u32;
    // SAFETY: cadena UTF-16 terminada en cero y salida escribible; el handle devuelto no se cierra
    // (el registro dura lo que el hilo).
    let registered = unsafe { k32::AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) };
    Ok(!registered.is_null())
}

/// Baja un nivel, dentro de su proceso, la prioridad del hilo actual: para trabajo de fondo que
/// no debe quitarle tiempo al hilo principal.
pub fn lower_current_thread() -> io::Result<()> {
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
    // SAFETY: pseudo-handle del hilo actual, siempre valido.
    w32::check(unsafe { k32::SetThreadPriority(k32::GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) })
}

fn filetime(f: &k32::FILETIME) -> std::time::Duration {
    std::time::Duration::from_nanos(((u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)).saturating_mul(100))
}

/// Tiempo de CPU (usuario mas nucleo) que lleva gastado `process`, con todos sus hilos.
pub fn cpu_time(process: BorrowedHandle<'_>) -> io::Result<std::time::Duration> {
    let mut t = [k32::FILETIME::default(); 4];
    let [c, e, k, u] = &mut t;
    // SAFETY: `process` es un handle valido y las cuatro salidas son escribibles.
    w32::check(unsafe { k32::GetProcessTimes(process.as_raw_handle(), c, e, k, u) })?;
    Ok(filetime(&t[2]) + filetime(&t[3]))
}

/// Ciclos de procesador que llevan gastados todos los hilos de `process`. A diferencia de
/// [`cpu_time`], que se reparte por ticks de reloj (15,6 ms), es exacto: sirve para medir
/// trabajos cortos.
pub fn cpu_cycles(process: BorrowedHandle<'_>) -> io::Result<u64> {
    let mut c = 0u64;
    // SAFETY: `process` es valido y `c` escribible.
    w32::check(unsafe { k32::QueryProcessCycleTime(process.as_raw_handle(), &mut c) })?;
    Ok(c)
}

/// Ciclos por segundo del contador de [`cpu_cycles`], estimados girando unos milisegundos.
pub fn cycles_per_second() -> io::Result<f64> {
    let mut best = 0.0f64;
    for _ in 0..5 {
        let (mut a, mut b) = (0u64, 0u64);
        let t = std::time::Instant::now();
        // SAFETY: pseudo-handle del hilo actual; salida escribible.
        w32::check(unsafe { k32::QueryThreadCycleTime(k32::GetCurrentThread(), &mut a) })?;
        while t.elapsed() < std::time::Duration::from_millis(20) {
            std::hint::spin_loop();
        }
        let e = t.elapsed();
        // SAFETY: igual que arriba.
        w32::check(unsafe { k32::QueryThreadCycleTime(k32::GetCurrentThread(), &mut b) })?;
        // Si el hilo pierde el procesador salen menos ciclos: vale la mayor estimacion.
        best = best.max(b.saturating_sub(a) as f64 / e.as_secs_f64());
    }
    Ok(best)
}

/// Tiempo de CPU ocupado de todo el sistema (todos los procesadores, sin el tiempo ocioso):
/// incluye lo que gastan por nosotros otros procesos, como el compositor de ventanas.
pub fn system_busy_time() -> io::Result<std::time::Duration> {
    let mut t = [k32::FILETIME::default(); 3];
    let [i, k, u] = &mut t;
    // SAFETY: tres salidas escribibles.
    w32::check(unsafe { k32::GetSystemTimes(i, k, u) })?;
    // El tiempo de nucleo incluye el ocioso.
    Ok((filetime(&t[1]) + filetime(&t[2])).saturating_sub(filetime(&t[0])))
}

/// Tiempo de CPU que lleva gastado el hilo actual.
pub fn current_thread_cpu_time() -> io::Result<std::time::Duration> {
    let mut t = [k32::FILETIME::default(); 4];
    let [c, e, k, u] = &mut t;
    // SAFETY: pseudo-handle del hilo actual, siempre valido; salidas escribibles.
    w32::check(unsafe { k32::GetThreadTimes(k32::GetCurrentThread(), c, e, k, u) })?;
    Ok(filetime(&t[2]) + filetime(&t[3]))
}

/// Si el proceso actual esta en segundo plano (prioridad ociosa, ver [`set_background`]).
pub fn current_is_background() -> io::Result<bool> {
    // SAFETY: pseudo-handle del proceso actual, siempre valido.
    let c = unsafe { k32::GetPriorityClass(k32::GetCurrentProcess()) };
    if c == 0 { Err(io::Error::last_os_error()) } else { Ok(c == k32::IDLE_PRIORITY_CLASS) }
}

/// Clase de prioridad actual (valor Win32, p. ej. 0x40 = idle, 0x20 = normal).
pub fn priority_class(process: BorrowedHandle<'_>) -> io::Result<u32> {
    // SAFETY: `process` es un handle valido.
    let c = unsafe { k32::GetPriorityClass(process.as_raw_handle()) };
    if c == 0 { Err(io::Error::last_os_error()) } else { Ok(c) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_thread_setup() {
        std::thread::spawn(|| set_audio_thread().unwrap()).join().unwrap();
    }

    #[test]
    fn own_memory() {
        let m = current_memory_usage().unwrap();
        assert!(m.working_set > 0 && m.private_bytes > 0);
        // Se gasta CPU hasta que el contador lo diga (avanza a saltos, y en un equipo cargado 30 ms
        // de reloj pueden no dar ni uno); el plazo solo protege de un contador parado.
        let spin = std::time::Instant::now();
        while current_cpu_time().unwrap().is_zero() && spin.elapsed() < std::time::Duration::from_secs(60) {}
        assert!(current_cpu_time().unwrap() > std::time::Duration::ZERO);
        let p = Process::open(current_pid(), ProcessAccess::QueryLimited).unwrap();
        assert!(p.memory_usage().unwrap().working_set > 0);
        assert!(Process::open(0xFFFF_FFF0, ProcessAccess::QueryLimited).is_err());
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // en pruebas no hay renderers en creacion
    fn background_child() {
        // Proceso propio y efimero: se lanza, se pasa a segundo plano y se termina.
        let sys = crate::system::system_directory().unwrap();
        let mut child = std::process::Command::new(sys.join("PING.EXE")).args(["-n", "3", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let p = Process::open(child.id(), ProcessAccess::Manage).unwrap();
        p.set_background(true).unwrap();
        assert_eq!(priority_class(p.as_handle()).unwrap(), k32::IDLE_PRIORITY_CLASS);
        p.set_background(false).unwrap();
        assert_eq!(priority_class(p.as_handle()).unwrap(), k32::NORMAL_PRIORITY_CLASS);
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn current_process_is_not_background() {
        assert!(!current_is_background().unwrap());
    }
}
