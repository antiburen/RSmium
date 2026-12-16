//! Hora local con las reglas de zona horaria de Windows, horario de verano incluido.
//!
//! Los instantes se dan en milisegundos desde 1970-01-01T00:00:00Z, como en `Date` de
//! JavaScript. Las reglas se consultan para los anos 1601 a 9999 (lo que admiten bien las
//! funciones de Windows); fuera de ese rango se usan las del extremo mas cercano.

use crate::w32::k32::{self, DYNAMIC_TIME_ZONE_INFORMATION, FILETIME, SYSTEMTIME, TIME_ZONE_INFORMATION};
use crate::w32::check;
use std::io;

const MS_PER_DAY: i64 = 86_400_000;
/// Milisegundos de 1601-01-01 a 1970-01-01.
const EPOCH_1601_MS: i64 = 11_644_473_600_000;
/// 1601-01-03 y 9999-12-30: un margen de dias para que la hora local tambien quepa.
const MIN_MS: i64 = -134_772 * MS_PER_DAY;
const MAX_MS: i64 = 2_932_895 * MS_PER_DAY;

/// Fecha y hora civil, sin zona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilTime {
    pub year: i64,
    /// 1 a 12.
    pub month: u8,
    /// 1 a 31.
    pub day: u8,
    /// 0 domingo a 6 sabado.
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millisecond: u16,
}

impl CivilTime {
    /// Fecha y hora de `ms` milisegundos desde 1970-01-01T00:00:00 (en la misma escala).
    pub fn from_ms(ms: i64) -> CivilTime {
        let days = ms.div_euclid(MS_PER_DAY);
        let rest = ms.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        CivilTime {
            year,
            month,
            day,
            weekday: (days + 4).rem_euclid(7) as u8,
            hour: (rest / 3_600_000) as u8,
            minute: (rest / 60_000 % 60) as u8,
            second: (rest / 1000 % 60) as u8,
            millisecond: (rest % 1000) as u16,
        }
    }

    /// Inversa de [`CivilTime::from_ms`] (el dia de la semana no se usa).
    pub fn to_ms(&self) -> i64 {
        let days = days_from_civil(self.year, self.month, self.day);
        days * MS_PER_DAY
            + i64::from(self.hour) * 3_600_000
            + i64::from(self.minute) * 60_000
            + i64::from(self.second) * 1000
            + i64::from(self.millisecond)
    }
}

/// Desplazamientos de la hora local respecto a UTC en un instante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOffsets {
    /// Minutos que se suman a UTC para obtener la hora local, horario de verano incluido.
    pub total_minutes: i32,
    /// Parte del total debida al horario de verano; 0 en horario estandar.
    pub dst_minutes: i32,
}

impl TimeOffsets {
    /// Desplazamiento del horario estandar de la zona en ese ano.
    pub fn standard_minutes(&self) -> i32 {
        self.total_minutes - self.dst_minutes
    }

    pub fn is_dst(&self) -> bool {
        self.dst_minutes != 0
    }
}

/// Hora local de un instante y los desplazamientos aplicados.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub time: CivilTime,
    pub offsets: TimeOffsets,
}

/// Hora local de un instante UTC segun la zona horaria actual de Windows.
pub fn utc_to_local(unix_ms: i64) -> io::Result<LocalTime> {
    let offsets = offsets_at(unix_ms)?;
    let local = unix_ms.saturating_add(i64::from(offsets.total_minutes) * 60_000);
    Ok(LocalTime { time: CivilTime::from_ms(local), offsets })
}

/// Desplazamientos de la zona horaria actual en el instante UTC `unix_ms`.
pub fn offsets_at(unix_ms: i64) -> io::Result<TimeOffsets> {
    offsets_with(&Zone::Dynamic(Box::new(current_zone()?)), unix_ms, false)
}

/// Desplazamientos que corresponden a una hora local, dada como milisegundos desde
/// 1970-01-01T00:00:00 en hora local (para construir fechas a partir de sus campos). En
/// las horas repetidas o inexistentes por el cambio de hora decide Windows.
pub fn offsets_at_local(local_ms: i64) -> io::Result<TimeOffsets> {
    offsets_with(&Zone::Dynamic(Box::new(current_zone()?)), local_ms, true)
}

/// Reglas de una zona: las del sistema, con su historia por anos, o unas fijas.
enum Zone {
    Dynamic(Box<DYNAMIC_TIME_ZONE_INFORMATION>),
    #[cfg_attr(not(test), allow(dead_code))]
    Fixed(TIME_ZONE_INFORMATION),
}

fn current_zone() -> io::Result<DYNAMIC_TIME_ZONE_INFORMATION> {
    // SAFETY: la estructura a cero es valida y el sistema la rellena entera.
    let mut tz: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `tz` es escribible y del tamano esperado.
    let r = unsafe { k32::GetDynamicTimeZoneInformation(&mut tz) };
    if r == k32::TIME_ZONE_ID_INVALID {
        return Err(io::Error::last_os_error());
    }
    Ok(tz)
}

fn to_system_time(ms: i64) -> io::Result<SYSTEMTIME> {
    let t = (ms.clamp(MIN_MS, MAX_MS) + EPOCH_1601_MS) as u64 * 10_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut st = SYSTEMTIME::default();
    // SAFETY: punteros a estructuras validas durante la llamada.
    check(unsafe { k32::FileTimeToSystemTime(&ft, &mut st) })?;
    Ok(st)
}

fn system_time_ms(st: &SYSTEMTIME) -> io::Result<i64> {
    let mut ft = FILETIME::default();
    // SAFETY: punteros a estructuras validas durante la llamada.
    check(unsafe { k32::SystemTimeToFileTime(st, &mut ft) })?;
    let t = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    Ok((t / 10_000) as i64 - EPOCH_1601_MS)
}

/// Con `local`, `ms` es hora local y se busca su UTC; si no, al reves.
fn offsets_with(zone: &Zone, ms: i64, local: bool) -> io::Result<TimeOffsets> {
    let from = to_system_time(ms)?;
    let mut to = SYSTEMTIME::default();
    // SAFETY: la zona, `from` y `to` son estructuras validas durante la llamada.
    let ok = unsafe {
        match (zone, local) {
            (Zone::Dynamic(tz), true) => k32::TzSpecificLocalTimeToSystemTimeEx(&**tz, &from, &mut to),
            (Zone::Dynamic(tz), false) => k32::SystemTimeToTzSpecificLocalTimeEx(&**tz, &from, &mut to),
            (Zone::Fixed(tz), true) => k32::TzSpecificLocalTimeToSystemTime(tz, &from, &mut to),
            (Zone::Fixed(tz), false) => k32::SystemTimeToTzSpecificLocalTime(tz, &from, &mut to),
        }
    };
    check(ok)?;
    let (from_ms, to_ms) = (system_time_ms(&from)?, system_time_ms(&to)?);
    let diff = if local { from_ms - to_ms } else { to_ms - from_ms };
    let total = (diff as f64 / 60_000.0).round() as i32;
    let local_time = if local { &from } else { &to };
    let standard = match zone {
        Zone::Fixed(tz) => -(tz.Bias + tz.StandardBias),
        Zone::Dynamic(tz) => {
            // Las reglas pueden cambiar de un ano a otro: el horario estandar es el de ese ano.
            // SAFETY: la estructura a cero es valida y el sistema la rellena.
            let mut year: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: punteros validos durante la llamada.
            if unsafe { k32::GetTimeZoneInformationForYear(local_time.wYear, &**tz, &mut year) } != 0 {
                -(year.Bias + year.StandardBias)
            } else {
                -(tz.Bias + tz.StandardBias)
            }
        }
    };
    Ok(TimeOffsets { total_minutes: total, dst_minutes: total - standard })
}

/// Dias desde 1970-01-01 de una fecha del calendario gregoriano proleptico.
fn days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let (m, d) = (i64::from(m.clamp(1, 12)), i64::from(d));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(y: i64, m: u8, d: u8, h: u8) -> i64 {
        CivilTime { year: y, month: m, day: d, weekday: 0, hour: h, minute: 0, second: 0, millisecond: 0 }.to_ms()
    }

    #[test]
    fn civil_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1601, 1, 1), -134_774);
        assert_eq!(days_from_civil(30827, 12, 31), 10_540_167);
        assert_eq!(days_from_civil(9999, 12, 30), 2_932_895);
        for t in [0, 951_782_400_000, -1, -86_400_001, 1_700_000_000_123, -62_135_596_800_000, 8_640_000_000_000_000] {
            assert_eq!(CivilTime::from_ms(t).to_ms(), t, "{t}");
        }
        let c = CivilTime::from_ms(951_782_400_000 + 3_723_004);
        assert_eq!((c.year, c.month, c.day, c.weekday), (2000, 2, 29, 2));
        assert_eq!((c.hour, c.minute, c.second, c.millisecond), (1, 2, 3, 4));
        assert_eq!(CivilTime::from_ms(-1).year, 1969);
    }

    /// Zona con reglas fijas como la de Madrid: UTC+1 y UTC+2 en verano, del ultimo
    /// domingo de marzo al ultimo de octubre.
    fn madrid() -> Zone {
        // SAFETY: estructura de datos simples; a cero es valida.
        let mut tz: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
        tz.Bias = -60;
        tz.DaylightBias = -60;
        tz.StandardDate = SYSTEMTIME { wMonth: 10, wDay: 5, wHour: 3, ..SYSTEMTIME::default() };
        tz.DaylightDate = SYSTEMTIME { wMonth: 3, wDay: 5, wHour: 2, ..SYSTEMTIME::default() };
        Zone::Fixed(tz)
    }

    #[test]
    fn daylight_saving_rules() {
        let tz = madrid();
        let winter = offsets_with(&tz, ms(2026, 1, 15, 12), false).unwrap();
        assert_eq!(winter, TimeOffsets { total_minutes: 60, dst_minutes: 0 });
        let summer = offsets_with(&tz, ms(2026, 7, 1, 12), false).unwrap();
        assert_eq!(summer, TimeOffsets { total_minutes: 120, dst_minutes: 60 });
        assert!(summer.is_dst() && summer.standard_minutes() == 60);
        // El cambio de 2026: 29 de marzo a la 01:00 UTC.
        assert_eq!(offsets_with(&tz, ms(2026, 3, 29, 0), false).unwrap().total_minutes, 60);
        assert_eq!(offsets_with(&tz, ms(2026, 3, 29, 1), false).unwrap().total_minutes, 120);
        // Desde la hora local.
        assert_eq!(offsets_with(&tz, ms(2026, 7, 1, 14), true).unwrap().total_minutes, 120);
        assert_eq!(offsets_with(&tz, ms(2026, 12, 1, 14), true).unwrap().total_minutes, 60);
    }

    #[test]
    fn current_zone_is_consistent() {
        let now = 1_765_000_000_000;
        let o = offsets_at(now).unwrap();
        assert!(o.total_minutes.abs() <= 14 * 60, "{o:?}");
        let l = utc_to_local(now).unwrap();
        assert_eq!(l.offsets, o);
        assert_eq!(l.time.to_ms(), now + i64::from(o.total_minutes) * 60_000);
        assert_eq!(offsets_at_local(l.time.to_ms()).unwrap().total_minutes, o.total_minutes);
        // Fuera del rango de Windows se usan los extremos, sin fallar.
        assert!(offsets_at(-8_640_000_000_000_000).is_ok());
        assert!(offsets_at(8_640_000_000_000_000).is_ok());
        assert_eq!(utc_to_local(8_640_000_000_000_000).unwrap().time.year, 275_760);
    }
}
