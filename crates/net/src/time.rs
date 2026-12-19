//! Fechas HTTP (RFC 9110, seccion 5.6.7) y de cookies (RFC 6265bis, seccion 5.1.1).

use std::time::{SystemTime, UNIX_EPOCH};

/// Segundos Unix actuales.
pub fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(_) => 0,
    }
}

/// Dias desde 1970-01-01 para una fecha civil (algoritmo de Howard Hinnant).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn to_unix(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<i64> {
    if !(1..=12).contains(&mo) || d == 0 || d > days_in_month(y, mo) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h as i64 * 3600 + mi as i64 * 60 + s.min(59) as i64)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

fn month(s: &str) -> Option<u32> {
    const M: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let l = s.get(..3)?.to_ascii_lowercase();
    M.iter().position(|m| *m == l).map(|i| i as u32 + 1)
}

/// Formato IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT`.
pub fn format_http_date(t: i64) -> String {
    const D: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{}, {:02} {} {} {:02}:{:02}:{:02} GMT", D[days.rem_euclid(7) as usize], d, M[(m - 1) as usize], y, secs / 3600, (secs / 60) % 60, secs % 60)
}

/// Analiza una fecha HTTP en los tres formatos admitidos (IMF-fixdate, RFC 850, asctime).
pub fn parse_http_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() > 64 {
        return None;
    }
    let parts: Vec<&str> = s.split([' ', ',']).filter(|p| !p.is_empty()).collect();
    let hms = |t: &str| -> Option<(u32, u32, u32)> {
        let mut it = t.split(':');
        let h = it.next()?.parse().ok()?;
        let m = it.next()?.parse().ok()?;
        let s = it.next()?.parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        Some((h, m, s))
    };
    match parts.as_slice() {
        // Sun, 06 Nov 1994 08:49:37 GMT
        [_, d, mo, y, t, "GMT"] if y.len() == 4 => {
            let (h, mi, se) = hms(t)?;
            to_unix(y.parse().ok()?, month(mo)?, d.parse().ok()?, h, mi, se)
        }
        // Sunday, 06-Nov-94 08:49:37 GMT
        [_, dmy, t, "GMT"] => {
            let mut it = dmy.split('-');
            let d: u32 = it.next()?.parse().ok()?;
            let mo = month(it.next()?)?;
            let y: i64 = it.next()?.parse().ok()?;
            let y = if y < 70 {
                2000 + y
            } else if y < 100 {
                1900 + y
            } else {
                y
            };
            let (h, mi, se) = hms(t)?;
            to_unix(y, mo, d, h, mi, se)
        }
        // Sun Nov  6 08:49:37 1994
        [_, mo, d, t, y] => {
            let (h, mi, se) = hms(t)?;
            to_unix(y.parse().ok()?, month(mo)?, d.parse().ok()?, h, mi, se)
        }
        _ => None,
    }
}

/// Algoritmo de fechas de cookies (RFC 6265bis, seccion 5.1.1).
pub fn parse_cookie_date(s: &str) -> Option<i64> {
    if s.len() > 1024 {
        return None;
    }
    let is_delim = |c: char| {
        let b = c as u32;
        b == 0x09 || (0x20..=0x2f).contains(&b) || (0x3b..=0x40).contains(&b) || (0x5b..=0x60).contains(&b) || (0x7b..=0x7e).contains(&b)
    };
    let mut time = None;
    let mut day = None;
    let mut mon = None;
    let mut year: Option<i64> = None;
    for tok in s.split(is_delim).filter(|t| !t.is_empty()) {
        if time.is_none()
            && let Some(t) = parse_cookie_time(tok)
        {
            time = Some(t);
            continue;
        }
        if day.is_none() {
            let digits: String = tok.chars().take_while(|c| c.is_ascii_digit()).collect();
            if (1..=2).contains(&digits.len()) {
                day = digits.parse::<u32>().ok();
                continue;
            }
        }
        if mon.is_none()
            && let Some(m) = month(tok)
        {
            mon = Some(m);
            continue;
        }
        if year.is_none() {
            let digits: String = tok.chars().take_while(|c| c.is_ascii_digit()).collect();
            if (2..=4).contains(&digits.len()) {
                year = digits.parse().ok();
                continue;
            }
        }
    }
    let mut y = year?;
    if (70..=99).contains(&y) {
        y += 1900;
    } else if (0..=69).contains(&y) {
        y += 2000;
    }
    let (h, mi, se) = time?;
    let d = day?;
    if y < 1601 || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    to_unix(y, mon?, d, h, mi, se)
}

fn parse_cookie_time(tok: &str) -> Option<(u32, u32, u32)> {
    let mut parts = tok.splitn(3, ':');
    let num = |p: &str, trailing: bool| -> Option<u32> {
        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || digits.len() > 2 || (!trailing && digits.len() != p.len()) {
            return None;
        }
        digits.parse().ok()
    };
    let h = num(parts.next()?, false)?;
    let m = num(parts.next()?, false)?;
    let s = num(parts.next()?, true)?;
    Some((h, m, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_dates() {
        let t = 784_111_777;
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(t));
        assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(t));
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(t));
        assert_eq!(format_http_date(t), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(parse_http_date("garbage"), None);
        assert_eq!(parse_http_date("Sun, 31 Feb 1994 08:49:37 GMT"), None);
        assert_eq!(format_http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn cookie_dates() {
        assert_eq!(parse_cookie_date("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(parse_cookie_date("21-Oct-15 07:28:00"), Some(1_445_412_480));
        assert_eq!(parse_cookie_date("Oct 21 2015 7:28:00"), Some(1_445_412_480));
        assert_eq!(parse_cookie_date("Wed, 21 Oct 1500 07:28:00 GMT"), None);
        assert_eq!(parse_cookie_date("nonsense"), None);
    }
}
