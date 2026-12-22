//! Fechas civiles, en UTC y en la hora local de Windows.

use crate::strings as s;

/// Fecha civil (UTC) de un instante Unix: (ano, mes, dia, hora, minuto).
pub fn civil(ts: i64) -> (i64, u32, u32, u32, u32) {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (secs / 3600) as u32, ((secs % 3600) / 60) as u32)
}

/// Segundos que se suman a un instante UTC para tener la hora local, con el horario de
/// verano que corresponda a ese instante. Se recuerdan por cuartos de hora durante un minuto:
/// una pagina consulta muchos instantes seguidos.
pub fn local_offset(ts: i64) -> i64 {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<(Option<std::time::Instant>, HashMap<i64, i64>)> = RefCell::new((None, HashMap::new()));
    }
    let key = ts.div_euclid(900);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.0.is_none_or(|t| t.elapsed().as_secs() >= 60) || c.1.len() >= 4096 {
            *c = (Some(std::time::Instant::now()), HashMap::new());
        }
        *c.1.entry(key).or_insert_with(|| rsm_sys::time::offsets_at(ts.saturating_mul(1000)).map_or(0, |o| i64::from(o.total_minutes) * 60))
    })
}

/// Fecha civil en la hora local de Windows: (ano, mes, dia, hora, minuto).
pub fn local_civil(ts: i64) -> (i64, u32, u32, u32, u32) {
    civil(ts.saturating_add(local_offset(ts)))
}

/// Dia local de un instante, contado desde 1970-01-01.
pub fn local_day(ts: i64) -> i64 {
    ts.saturating_add(local_offset(ts)).div_euclid(86_400)
}

pub fn date_label(ts: i64) -> String {
    let today = local_day(crate::profile::now());
    let day = local_day(ts);
    let (y, m, d, _, _) = local_civil(ts);
    match today - day {
        0 => s::TODAY.into(),
        1 => s::YESTERDAY.into(),
        _ => format!("{d:02}/{m:02}/{y}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn civil_dates() {
        assert_eq!(super::civil(0), (1970, 1, 1, 0, 0));
        assert_eq!(super::civil(1_797_379_200 + 3600 * 13 + 60 * 5), (2026, 12, 16, 13, 5));
        assert_eq!(super::civil(951_782_400), (2000, 2, 29, 0, 0));
    }

    #[test]
    fn local_dates_follow_windows() {
        for ts in [0, 951_782_400, 1_797_379_200, 1_782_900_000] {
            let o = rsm_sys::time::offsets_at(ts * 1000).unwrap();
            let off = i64::from(o.total_minutes) * 60;
            assert_eq!(super::local_offset(ts), off);
            assert_eq!(super::local_civil(ts), super::civil(ts + off));
            assert_eq!(super::local_day(ts), (ts + off).div_euclid(86_400));
        }
    }
}
