//! Opciones de socket que la biblioteca estandar no ofrece.
//!
//! Las firmas no tienen nada propio de Windows: en Linux son las mismas opciones con otros numeros.

use crate::w32::k32::CancelIoEx;
use std::io;
use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;
use std::time::Duration;

const SOL_SOCKET: i32 = 0xffff;
const SO_KEEPALIVE: i32 = 0x0008;
const IPPROTO_TCP: i32 = 6;
/// Segundos sin recibir nada antes del primer sondeo (Windows 10 1709).
const TCP_KEEPIDLE: i32 = 3;
/// Segundos entre sondeos sin respuesta (Windows 10 1709).
const TCP_KEEPINTVL: i32 = 17;
/// El keepalive dio la conexion por muerta: lo reciben las llamadas en curso.
const WSAENETRESET: i32 = 10052;

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn setsockopt(socket: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    fn getsockopt(socket: usize, level: i32, name: i32, value: *mut u8, len: *mut i32) -> i32;
    fn WSAGetLastError() -> i32;
}

/// Activa el keepalive de TCP: tras `idle` sin recibir nada se sondea al otro extremo cada
/// `interval`, y si no contesta a los sondeos del sistema (10 en Windows) la conexion se da por
/// muerta: las lecturas y escrituras fallan (ver [`is_keepalive_failure`]). Los tiempos van en
/// segundos enteros, como minimo 1.
pub fn set_keepalive(stream: &TcpStream, idle: Duration, interval: Duration) -> io::Result<()> {
    let seconds = |d: Duration| u32::try_from(d.as_secs()).unwrap_or(u32::MAX).max(1);
    set(stream, SOL_SOCKET, SO_KEEPALIVE, 1)?;
    set(stream, IPPROTO_TCP, TCP_KEEPIDLE, seconds(idle))?;
    set(stream, IPPROTO_TCP, TCP_KEEPINTVL, seconds(interval))
}

/// Espera e intervalo del keepalive de `stream`; `None` si no esta activado.
pub fn keepalive(stream: &TcpStream) -> io::Result<Option<(Duration, Duration)>> {
    if get(stream, SOL_SOCKET, SO_KEEPALIVE)? == 0 {
        return Ok(None);
    }
    let seconds = |name| get(stream, IPPROTO_TCP, name).map(|s| Duration::from_secs(u64::from(s)));
    Ok(Some((seconds(TCP_KEEPIDLE)?, seconds(TCP_KEEPINTVL)?)))
}

/// Corta `stream` y lo que otro hilo tenga a la espera en el: en Windows, `shutdown` no saca de
/// una escritura que aguarda sitio porque el otro extremo no lee.
pub fn abort(stream: &TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
    // SAFETY: el socket sigue abierto mientras dura el prestamo de `stream`; sin estructura, se
    // cancelan todas sus operaciones pendientes en este proceso, que acaban con error.
    unsafe { CancelIoEx(stream.as_raw_socket() as _, std::ptr::null_mut()) };
}

/// Si `error` es el de una conexion que el keepalive dio por muerta (la biblioteca estandar no le
/// pone clase).
pub fn is_keepalive_failure(error: &io::Error) -> bool {
    error.raw_os_error() == Some(WSAENETRESET)
}

fn set(stream: &TcpStream, level: i32, name: i32, value: u32) -> io::Result<()> {
    let socket = stream.as_raw_socket() as usize;
    // SAFETY: el socket sigue abierto mientras dura el prestamo de `stream`; `value` es un `u32`
    // vivo y la longitud que se da es la suya.
    let r = unsafe { setsockopt(socket, level, name, (&raw const value).cast(), size_of::<u32>() as i32) };
    result(r)
}

fn get(stream: &TcpStream, level: i32, name: i32) -> io::Result<u32> {
    let socket = stream.as_raw_socket() as usize;
    let mut value = 0u32;
    let mut len = size_of::<u32>() as i32;
    // SAFETY: el socket sigue abierto mientras dura el prestamo de `stream`; `value` y `len` son
    // locales vivas y `len` dice el tamano de `value`, que no se sobrepasa.
    let r = unsafe { getsockopt(socket, level, name, (&raw mut value).cast(), &raw mut len) };
    result(r).map(|()| value)
}

fn result(r: i32) -> io::Result<()> {
    if r == 0 {
        return Ok(());
    }
    // SAFETY: no recibe nada; lee el ultimo error de Winsock de este hilo.
    Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn keepalive_is_set_and_read_back() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        assert_eq!(keepalive(&stream).unwrap(), None);
        let secs = Duration::from_secs;
        set_keepalive(&stream, secs(45), secs(7)).unwrap();
        assert_eq!(keepalive(&stream).unwrap(), Some((secs(45), secs(7))));
        set_keepalive(&stream, Duration::from_millis(10), Duration::ZERO).unwrap();
        assert_eq!(keepalive(&stream).unwrap(), Some((secs(1), secs(1))));
    }

    #[test]
    fn only_the_keepalive_error_is_a_keepalive_failure() {
        let error = io::Error::from_raw_os_error(WSAENETRESET);
        assert!(is_keepalive_failure(&error));
        assert!(!matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::TimedOut));
        assert!(!is_keepalive_failure(&io::Error::from_raw_os_error(10054)));
        assert!(!is_keepalive_failure(&io::Error::other("otro")));
    }
}
