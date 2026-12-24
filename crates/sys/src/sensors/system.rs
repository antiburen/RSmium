//! `Accelerometer`, `Gyrometer` y `OrientationSensor` de Windows. Cada lectura llega por su suceso
//! `ReadingChanged`.

use super::{Kind, Reading, Report, Sensors, Subscription};
use crate::media::com::{ComPtr, GUID, com_call, guid, hr_check};
use crate::w32::HRESULT;
use crate::winrt;
use std::ffi::c_void;
use std::io;

/// Gravedad normal: Windows da la aceleracion en multiplos de ella.
const G: f64 = 9.80665;
const DEGREES: f64 = std::f64::consts::PI / 180.0;

struct Class {
    name: &'static str,
    /// Las estaticas y la posicion de su `GetDefault*`.
    statics: GUID,
    /// `TypedEventHandler<sensor, ...ReadingChangedEventArgs>`.
    handler: GUID,
}

const ACCELEROMETER: Class = Class {
    name: "Windows.Devices.Sensors.Accelerometer",
    statics: guid(0xa5e28b74, 0x5a87, 0x4a2d, [0xbe, 0xcc, 0x0f, 0x90, 0x6e, 0xa0, 0x61, 0xdd]),
    handler: guid(0xa5e83e40, 0xb597, 0x5b83, [0x92, 0xf5, 0x5b, 0xed, 0x39, 0x26, 0xca, 0x80]),
};
const GYROMETER: Class = Class {
    name: "Windows.Devices.Sensors.Gyrometer",
    statics: guid(0x83b6e7c9, 0xe49d, 0x4b39, [0x86, 0xe6, 0xcd, 0x55, 0x4b, 0xe4, 0xc5, 0xc1]),
    handler: guid(0x15171524, 0x5786, 0x59a5, [0xaf, 0x5b, 0xa0, 0x12, 0x45, 0x72, 0x6c, 0x44]),
};
const ORIENTATION: Class = Class {
    name: "Windows.Devices.Sensors.OrientationSensor",
    statics: guid(0x10ef8712, 0xfb4c, 0x428a, [0x89, 0x8b, 0x27, 0x65, 0xe4, 0x09, 0xe6, 0x69]),
    handler: guid(0x91ae0c43, 0xe1f7, 0x577d, [0xa1, 0x61, 0x8a, 0xaf, 0x27, 0x5e, 0xb9, 0x27]),
};
/// `IOrientationSensorStatics2`: la orientacion relativa.
const RELATIVE_STATICS: GUID = guid(0x59da0d0b, 0xd40a, 0x4c71, [0x92, 0x76, 0x8a, 0x27, 0x2a, 0x0a, 0x66, 0x19]);

/// Posiciones en las tablas virtuales (`IInspectable` ocupa las seis primeras).
mod slot {
    pub const GET_DEFAULT: usize = 6;
    // IAccelerometer, IGyrometer, IOrientationSensor: lo mismo en las tres.
    pub const GET_MINIMUM: usize = 7;
    pub const PUT_INTERVAL: usize = 8;
    pub const ADD_CHANGED: usize = 10;
    // I...ReadingChangedEventArgs
    pub const GET_READING: usize = 6;
    // IAccelerometerReading, IGyrometerReading
    pub const X: usize = 7;
    pub const Y: usize = 8;
    pub const Z: usize = 9;
    // IOrientationSensorReading
    pub const GET_QUATERNION: usize = 8;
    // ISensorQuaternion
    pub const W: usize = 6;
    pub const QX: usize = 7;
    pub const QY: usize = 8;
    pub const QZ: usize = 9;
}

#[derive(Debug)]
pub(super) struct Windows;

/// El sensor y su suceso: al soltarlo se quita.
struct Watching {
    _changes: winrt::Event,
}

// SAFETY: los sensores de WinRT son agiles (se llaman desde cualquier apartamento), y el unico
// uso que queda es quitar el suceso al soltarlo.
unsafe impl Send for Watching {}

impl Subscription for Watching {}

fn get_f32(p: &ComPtr, slot: usize) -> io::Result<f64> {
    let mut out = 0_f32;
    // SAFETY: las posiciones que se pasan son `get_*` de un `float`.
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(*mut f32) -> HRESULT, &mut out) })?;
    Ok(f64::from(out))
}

/// La lectura de `kind` de unos argumentos de `ReadingChanged`.
fn reading(kind: Kind, args: &ComPtr) -> io::Result<Reading> {
    let missing = || io::Error::from(io::ErrorKind::InvalidData);
    let r = winrt::object(args, slot::GET_READING)?.ok_or_else(missing)?;
    let v = |slot| winrt::get_f64(&r, slot);
    Ok(match kind {
        // Con la mesa boca arriba Windows dice -1 g en z; la web, +9,8.
        Kind::Accelerometer => Reading { x: -v(slot::X)? * G, y: -v(slot::Y)? * G, z: -v(slot::Z)? * G, w: 0.0 },
        Kind::Gyroscope => Reading { x: v(slot::X)? * DEGREES, y: v(slot::Y)? * DEGREES, z: v(slot::Z)? * DEGREES, w: 0.0 },
        Kind::AbsoluteOrientation | Kind::RelativeOrientation => {
            let q = winrt::object(&r, slot::GET_QUATERNION)?.ok_or_else(missing)?;
            Reading { x: get_f32(&q, slot::QX)?, y: get_f32(&q, slot::QY)?, z: get_f32(&q, slot::QZ)?, w: get_f32(&q, slot::W)? }
        }
    })
}

fn open(kind: Kind, interval_ms: u32, report: Report) -> io::Result<Option<Watching>> {
    winrt::init_thread()?;
    let class = match kind {
        Kind::Accelerometer => &ACCELEROMETER,
        Kind::Gyroscope => &GYROMETER,
        Kind::AbsoluteOrientation | Kind::RelativeOrientation => &ORIENTATION,
    };
    let iid = if kind == Kind::RelativeOrientation { &RELATIVE_STATICS } else { &class.statics };
    let statics = winrt::factory(class.name, iid)?;
    let Some(sensor) = winrt::object(&statics, slot::GET_DEFAULT)? else { return Ok(None) };
    let mut minimum = 0_u32;
    // SAFETY: `get_MinimumReportInterval` escribe un entero; `put_ReportInterval` recibe otro.
    unsafe {
        hr_check(com_call!(sensor.as_ptr(), slot::GET_MINIMUM, fn(*mut u32) -> HRESULT, &mut minimum))?;
        hr_check(com_call!(sensor.as_ptr(), slot::PUT_INTERVAL, fn(u32) -> HRESULT, interval_ms.max(minimum)))?;
    }
    let changes = winrt::subscribe(&sensor, slot::ADD_CHANGED, class.handler, move |args: *mut c_void| {
        // SAFETY: `args` vive mientras dura el suceso; se toma una referencia propia.
        let args = unsafe {
            com_call!(args, 1, fn() -> u32,);
            ComPtr::from_raw(args)
        };
        if let Some(r) = args.and_then(|a| reading(kind, &a).ok()) {
            report(r);
        }
    })?;
    Ok(Some(Watching { _changes: changes }))
}

impl Sensors for Windows {
    fn watch(&self, kind: Kind, interval_ms: u32, report: Report) -> Option<Box<dyn Subscription>> {
        let watching = open(kind, interval_ms, report).ok().flatten()?;
        Some(Box::new(watching))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winrt::sdk;

    /// Solo lee las cabeceras: no toca ningun sensor.
    #[test]
    fn the_layout_matches_the_sdk() {
        let Some(h) = sdk::header("winrt\\windows.devices.sensors.h") else {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "OMITIDA the_layout_matches_the_sdk: no hay SDK de Windows");
            return;
        };
        for (class, sensor) in [(&ACCELEROMETER, "Accelerometer"), (&GYROMETER, "Gyrometer"), (&ORIENTATION, "OrientationSensor")] {
            sdk::check(&h, &format!("I{sensor}Statics"), Some(&class.statics), 6, &[("GetDefault", slot::GET_DEFAULT)]);
            let slots =
                [("get_MinimumReportInterval", slot::GET_MINIMUM), ("put_ReportInterval", slot::PUT_INTERVAL), ("add_ReadingChanged", slot::ADD_CHANGED)];
            sdk::check(&h, &format!("I{sensor}"), None, 6, &slots);
            sdk::check(&h, &format!("I{sensor}ReadingChangedEventArgs"), None, 6, &[("get_Reading", slot::GET_READING)]);
            let handler = format!("uuid(\"{}\")", sdk::text(&class.handler));
            assert!(h.contains(&handler), "{handler}");
        }
        sdk::check(&h, "IOrientationSensorStatics2", Some(&RELATIVE_STATICS), 6, &[("GetDefaultForRelativeReadings", slot::GET_DEFAULT)]);
        for (name, axis) in [("IAccelerometerReading", "Acceleration"), ("IGyrometerReading", "AngularVelocity")] {
            let names = [format!("get_{axis}X"), format!("get_{axis}Y"), format!("get_{axis}Z")];
            sdk::check(&h, name, None, 6, &[(&names[0], slot::X), (&names[1], slot::Y), (&names[2], slot::Z)]);
        }
        sdk::check(&h, "IOrientationSensorReading", None, 6, &[("get_Quaternion", slot::GET_QUATERNION)]);
        sdk::check(&h, "ISensorQuaternion", None, 6, &[("get_W", slot::W), ("get_X", slot::QX), ("get_Y", slot::QY), ("get_Z", slot::QZ)]);
    }
}
