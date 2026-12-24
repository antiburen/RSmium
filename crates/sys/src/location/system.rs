//! `Geolocator` de Windows. Cada suscripcion tiene su hilo: pide la posicion actual, se apunta a
//! `PositionChanged` y espera a que la suelten.

use super::{Failure, Fix, Provider, Report, Subscription};
use crate::media::com::{ComPtr, GUID, com_call, guid, hr_check};
use crate::w32::HRESULT;
use crate::winrt;
use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

const CLASS: &str = "Windows.Devices.Geolocation.Geolocator";
const IID_GEOLOCATOR: GUID = guid(0xa9c3bf62, 0x4524, 0x4989, [0x8a, 0xa9, 0xde, 0x01, 0x9d, 0x2e, 0x55, 0x1f]);
/// `TypedEventHandler<Geolocator, PositionChangedEventArgs>`.
const IID_ON_POSITION: GUID = guid(0xdf3c6164, 0x4e7b, 0x5e8e, [0x9a, 0x7e, 0x13, 0xda, 0x05, 0x9d, 0xec, 0x1e]);

/// Posiciones en las tablas virtuales (`IInspectable` ocupa las seis primeras). La prueba
/// `the_layout_matches_the_sdk` las contrasta con las cabeceras.
mod slot {
    // IGeolocator
    pub const PUT_ACCURACY: usize = 7;
    pub const GET_POSITION: usize = 13;
    pub const ADD_CHANGED: usize = 15;
    // IPositionChangedEventArgs
    pub const GET_POSITION_ARG: usize = 6;
    // IGeoposition
    pub const GET_COORDINATE: usize = 6;
    // IGeocoordinate
    pub const LATITUDE: usize = 6;
    pub const LONGITUDE: usize = 7;
    pub const ALTITUDE: usize = 8;
    pub const ACCURACY: usize = 9;
    pub const ALTITUDE_ACCURACY: usize = 10;
    pub const HEADING: usize = 11;
    pub const SPEED: usize = 12;
    pub const TIMESTAMP: usize = 13;
}

const ACCURACY_DEFAULT: i32 = 0;
const ACCURACY_HIGH: i32 = 1;
const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
/// `DateTime` de WinRT (centenas de nanosegundos desde 1601) al empezar 1970.
const EPOCH_1970: i64 = 116_444_736_000_000_000;

#[derive(Debug)]
pub(super) struct Windows;

/// Soltarla cierra el canal y el hilo acaba.
struct Watching(#[allow(dead_code)] Sender<()>);

impl Subscription for Watching {}

impl Provider for Windows {
    fn watch(&self, high_accuracy: bool, report: Report) -> Box<dyn Subscription> {
        let (stop, stopped) = channel();
        let report: Arc<Report> = Arc::new(report);
        let failed = report.clone();
        if std::thread::Builder::new().name("rsm-ubicacion".into()).spawn(move || run(high_accuracy, &report, &stopped)).is_err() {
            failed(Err(Failure::Unavailable));
        }
        Box::new(Watching(stop))
    }
}

fn failure(e: &io::Error) -> Failure {
    if e.raw_os_error() == Some(E_ACCESSDENIED) { Failure::Denied } else { Failure::Unavailable }
}

/// La posicion de un `IGeoposition`.
fn fix(position: &ComPtr) -> io::Result<Fix> {
    let c = winrt::object(position, slot::GET_COORDINATE)?.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    let finite = |v: f64| if v.is_finite() { Ok(v) } else { Err(io::Error::from(io::ErrorKind::InvalidData)) };
    let optional = |slot: usize| winrt::optional_f64(&c, slot).filter(|v| v.is_finite());
    let ticks = winrt::get_i64(&c, slot::TIMESTAMP)?;
    Ok(Fix {
        latitude: finite(winrt::get_f64(&c, slot::LATITUDE)?)?,
        longitude: finite(winrt::get_f64(&c, slot::LONGITUDE)?)?,
        accuracy: finite(winrt::get_f64(&c, slot::ACCURACY)?)?,
        altitude: optional(slot::ALTITUDE),
        altitude_accuracy: optional(slot::ALTITUDE_ACCURACY),
        heading: optional(slot::HEADING),
        speed: optional(slot::SPEED),
        timestamp_ms: u64::try_from((ticks - EPOCH_1970) / 10_000).unwrap_or(0),
    })
}

fn run(high_accuracy: bool, report: &Arc<Report>, stopped: &Receiver<()>) {
    if let Err(e) = locate(high_accuracy, report, stopped)
        && e.kind() != io::ErrorKind::Interrupted
    {
        report(Err(failure(&e)));
    }
}

fn locate(high_accuracy: bool, report: &Arc<Report>, stopped: &Receiver<()>) -> io::Result<()> {
    winrt::init_thread()?;
    let locator = winrt::activate(CLASS)?.query(&IID_GEOLOCATOR)?;
    let accuracy = if high_accuracy { ACCURACY_HIGH } else { ACCURACY_DEFAULT };
    // SAFETY: `put_DesiredAccuracy` recibe un enumerado.
    hr_check(unsafe { com_call!(locator.as_ptr(), slot::PUT_ACCURACY, fn(i32) -> HRESULT, accuracy) })?;
    let mut out = std::ptr::null_mut();
    // SAFETY: `GetGeopositionAsync` entrega una operacion con una referencia.
    let op = unsafe {
        let hr = com_call!(locator.as_ptr(), slot::GET_POSITION, fn(*mut *mut c_void) -> HRESULT, &mut out);
        ComPtr::from_out(hr, out)?
    };
    let mut alive = || matches!(stopped.try_recv(), Err(TryRecvError::Empty));
    match winrt::wait(&op, &mut alive).and_then(|p| fix(&p)) {
        Ok(f) => report(Ok(f)),
        // Sin permiso del sistema no habra cambios que esperar.
        Err(e) if e.kind() == io::ErrorKind::Interrupted || failure(&e) == Failure::Denied => return Err(e),
        Err(e) => report(Err(failure(&e))),
    }
    let on = report.clone();
    let _changes = winrt::subscribe(&locator, slot::ADD_CHANGED, IID_ON_POSITION, move |args| {
        // SAFETY: `args` es un IPositionChangedEventArgs vivo mientras dura el suceso; se toma una
        // referencia propia para envolverlo.
        let args = unsafe {
            com_call!(args, 1, fn() -> u32,);
            ComPtr::from_raw(args)
        };
        let position = args.and_then(|a| winrt::object(&a, slot::GET_POSITION_ARG).ok().flatten());
        if let Some(f) = position.and_then(|p| fix(&p).ok()) {
            on(Ok(f));
        }
    })?;
    // Hasta que la suelten.
    let _ = stopped.recv();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winrt::sdk;

    /// Solo lee las cabeceras: no toca el proveedor de ubicacion.
    #[test]
    fn the_layout_matches_the_sdk() {
        let Some(h) = sdk::header("winrt\\windows.devices.geolocation.h") else {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "OMITIDA the_layout_matches_the_sdk: no hay SDK de Windows");
            return;
        };
        sdk::check(
            &h,
            "IGeolocator",
            Some(&IID_GEOLOCATOR),
            6,
            &[("put_DesiredAccuracy", slot::PUT_ACCURACY), ("GetGeopositionAsync", slot::GET_POSITION), ("add_PositionChanged", slot::ADD_CHANGED)],
        );
        sdk::check(&h, "IPositionChangedEventArgs", None, 6, &[("get_Position", slot::GET_POSITION_ARG)]);
        sdk::check(&h, "IGeoposition", None, 6, &[("get_Coordinate", slot::GET_COORDINATE)]);
        sdk::check(
            &h,
            "IGeocoordinate",
            None,
            6,
            &[
                ("get_Latitude", slot::LATITUDE),
                ("get_Longitude", slot::LONGITUDE),
                ("get_Altitude", slot::ALTITUDE),
                ("get_Accuracy", slot::ACCURACY),
                ("get_AltitudeAccuracy", slot::ALTITUDE_ACCURACY),
                ("get_Heading", slot::HEADING),
                ("get_Speed", slot::SPEED),
                ("get_Timestamp", slot::TIMESTAMP),
            ],
        );
        let handler = format!("uuid(\"{}\")", sdk::text(&IID_ON_POSITION));
        assert!(h.contains(&handler), "{handler}");
    }
}
