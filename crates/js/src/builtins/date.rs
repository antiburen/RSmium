//! Date. Sin acceso a la zona horaria del sistema: la hora local es UTC mas
//! el desplazamiento fijo que configure el anfitrion.

use super::*;

const MS_DAY: f64 = 86_400_000.0;
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Dias desde 1970-01-01 de una fecha civil (algoritmo de dias proleptico gregoriano).
pub(crate) fn days_from_civil(y: f64, m: f64, d: f64) -> f64 {
    let y = if m <= 2.0 { y - 1.0 } else { y };
    let era = (y / 400.0).floor();
    let yoe = y - era * 400.0;
    let doy = ((153.0 * (m + if m > 2.0 { -3.0 } else { 9.0 }) + 2.0) / 5.0).floor() + d - 1.0;
    let doe = yoe * 365.0 + (yoe / 4.0).floor() - (yoe / 100.0).floor() + doy;
    era * 146_097.0 + doe - 719_468.0
}
/// (anio, mes 0..11, dia 1..31) de un numero de dias desde la epoca.
fn civil_from_days(z: f64) -> (f64, u32, u32) {
    let z = z + 719_468.0;
    let era = (z / 146_097.0).floor();
    let doe = z - era * 146_097.0;
    let yoe = ((doe - (doe / 1460.0).floor() + (doe / 36_524.0).floor() - (doe / 146_096.0).floor()) / 365.0).floor();
    let y = yoe + era * 400.0;
    let doy = doe - (365.0 * yoe + (yoe / 4.0).floor() - (yoe / 100.0).floor());
    let mp = ((5.0 * doy + 2.0) / 153.0).floor();
    let d = doy - ((153.0 * mp + 2.0) / 5.0).floor() + 1.0;
    let m = if mp < 10.0 { mp + 3.0 } else { mp - 9.0 };
    (if m <= 2.0 { y + 1.0 } else { y }, m as u32 - 1, d as u32)
}
fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let (y, m, dt) = (year.trunc(), month.trunc(), date.trunc());
    let ym = y + (m / 12.0).floor();
    if ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    let mn = m.rem_euclid(12.0);
    days_from_civil(ym, mn + 1.0, 1.0) + dt - 1.0
}
fn make_time(h: f64, m: f64, s: f64, ms: f64) -> f64 {
    if !h.is_finite() || !m.is_finite() || !s.is_finite() || !ms.is_finite() {
        return f64::NAN;
    }
    h.trunc() * 3_600_000.0 + m.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc()
}
fn make_date(day: f64, time: f64) -> f64 {
    if !day.is_finite() || !time.is_finite() {
        return f64::NAN;
    }
    let t = day * MS_DAY + time;
    if t.is_finite() { t } else { f64::NAN }
}
pub(crate) fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 { f64::NAN } else { t.trunc() + 0.0 }
}

/// Campos de un instante: anio, mes, dia, hora, minuto, segundo, ms, dia de la semana.
pub(crate) fn fields(t: f64) -> [f64; 8] {
    let day = (t / MS_DAY).floor();
    let tod = t - day * MS_DAY;
    let (y, m, d) = civil_from_days(day);
    [
        y,
        m as f64,
        d as f64,
        (tod / 3_600_000.0).floor(),
        (tod / 60_000.0).floor() % 60.0,
        (tod / 1000.0).floor() % 60.0,
        tod % 1000.0,
        (day + 4.0).rem_euclid(7.0),
    ]
}

impl Runtime {
    /// Desplazamiento local, en minutos al este de UTC, en el instante UTC `t`.
    pub(crate) fn tz_min_at(&self, t: f64) -> i32 {
        if self.tz_table.is_empty() || t.is_nan() {
            return self.tz_offset_min;
        }
        let i = self.tz_table.partition_point(|c| (c.0 as f64) <= t);
        self.tz_table[i.saturating_sub(1)].1
    }
    /// Desplazamiento en ms en el instante UTC `t`.
    fn tz_at(&self, t: f64) -> f64 {
        self.tz_min_at(t) as f64 * 60_000.0
    }
    /// Desplazamiento en ms que corresponde a la hora local `local` (ms desde 1970 en hora
    /// local). En una hora repetida o inexistente por el cambio de hora vale el anterior al cambio.
    fn tz_at_local(&self, local: f64) -> f64 {
        let guess = self.tz_at(local);
        let before = self.tz_at(local - guess - 86_400_000.0);
        if self.tz_at(local - before) == before { before } else { self.tz_at(local - guess) }
    }
    pub(crate) fn this_time(&mut self, v: Value) -> Res<(ObjId, f64)> {
        if let Some(o) = v.as_obj()
            && let Kind::Date(t) = self.heap.obj(o).kind
        {
            return Ok((o, t));
        }
        Err(self.type_err("this is not a Date object."))
    }
    pub(crate) fn now_ms(&self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
    }
}

fn parse_iso(s: &[u8], tz: f64) -> Option<f64> {
    let mut i = 0;
    let num = |i: &mut usize, n: usize| -> Option<f64> {
        let part = s.get(*i..*i + n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += n;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let year = match s.first()? {
        b'+' | b'-' => {
            let neg = s[0] == b'-';
            i = 1;
            let y = num(&mut i, 6)?;
            if neg && y == 0.0 {
                return None;
            }
            if neg { -y } else { y }
        }
        _ => num(&mut i, 4)?,
    };
    let (mut month, mut day) = (1.0, 1.0);
    if s.get(i) == Some(&b'-') {
        i += 1;
        month = num(&mut i, 2)?;
        if s.get(i) == Some(&b'-') {
            i += 1;
            day = num(&mut i, 2)?;
        }
    }
    let (mut h, mut mi, mut sec, mut ms) = (0.0, 0.0, 0.0, 0.0);
    let mut local = false;
    if matches!(s.get(i), Some(b'T' | b't' | b' ')) {
        i += 1;
        h = num(&mut i, 2)?;
        if s.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        mi = num(&mut i, 2)?;
        if s.get(i) == Some(&b':') {
            i += 1;
            sec = num(&mut i, 2)?;
            if matches!(s.get(i), Some(b'.' | b',')) {
                i += 1;
                let st = i;
                while s.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if i == st {
                    return None;
                }
                let frac = std::str::from_utf8(&s[st..i.min(st + 9)]).ok()?;
                ms = (format!("0.{frac}").parse::<f64>().ok()? * 1000.0).floor();
            }
        }
        local = true;
    }
    let mut offset = 0.0;
    match s.get(i) {
        Some(b'Z' | b'z') => {
            i += 1;
            local = false;
        }
        Some(&c @ (b'+' | b'-')) => {
            i += 1;
            let oh = num(&mut i, 2)?;
            if s.get(i) == Some(&b':') {
                i += 1;
            }
            let om = num(&mut i, 2)?;
            offset = (oh * 60.0 + om) * 60_000.0 * if c == b'-' { -1.0 } else { 1.0 };
            local = false;
        }
        _ => {}
    }
    if i != s.len() {
        return None;
    }
    if !(1.0..=12.0).contains(&month) || !(1.0..=31.0).contains(&day) || h > 24.0 || mi > 59.0 || sec > 59.0 {
        return None;
    }
    if h == 24.0 && (mi != 0.0 || sec != 0.0 || ms != 0.0) {
        return None;
    }
    let (_, _, last) = civil_from_days(days_from_civil(year, month + 1.0, 1.0) - 1.0);
    if day > last as f64 {
        return None;
    }
    let t = make_date(make_day(year, month - 1.0, day), make_time(h, mi, sec, ms)) - offset;
    Some(if local { t - tz } else { t })
}

/// Formatos heredados: "Tue Dec 15 2026 10:00:00 GMT+0100", "15 Dec 2026", "12/15/2026 10:00 PM"...
fn parse_legacy(s: &[u8], tz: f64) -> Option<f64> {
    let (mut year, mut month, mut day): (Option<f64>, Option<f64>, Option<f64>) = (None, None, None);
    let mut time: Vec<f64> = Vec::new();
    let mut nums: Vec<f64> = Vec::new();
    let mut offset: Option<f64> = None;
    let mut pm: Option<bool> = None;
    let mut i = 0;
    let mut depth = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'(' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == b')' {
            depth -= 1;
            i += 1;
            continue;
        }
        if depth > 0 || c == b' ' || c == b',' || c == b'\t' {
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() {
            let st = i;
            while i < s.len() && s[i].is_ascii_alphabetic() {
                i += 1;
            }
            let w = s[st..i].to_ascii_lowercase();
            if w.len() >= 3
                && let Some(m) = MONTHS.iter().position(|m| m.to_ascii_lowercase().as_bytes() == &w[..3])
            {
                month = Some(m as f64);
            } else if w == b"am" || w == b"pm" {
                pm = Some(w == b"pm");
            } else if w == b"gmt" || w == b"utc" || w == b"ut" || w == b"z" {
                offset = Some(offset.unwrap_or(0.0));
            } else if !(w.len() >= 3 && DAYS.iter().any(|d| d.to_ascii_lowercase().as_bytes() == &w[..3])) && (w != b"t" || !time.is_empty()) {
                return None;
            }
            continue;
        }
        if (c == b'+' || c == b'-') && (!time.is_empty() || offset.is_some()) {
            let sign = if c == b'-' { -1.0 } else { 1.0 };
            i += 1;
            let st = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            let d = &s[st..i];
            let v: f64 = std::str::from_utf8(d).ok()?.parse().ok()?;
            let mut mins = if d.len() <= 2 { v * 60.0 } else { (v / 100.0).floor() * 60.0 + v % 100.0 };
            if s.get(i) == Some(&b':') {
                i += 1;
                let st = i;
                while i < s.len() && s[i].is_ascii_digit() {
                    i += 1;
                }
                mins += std::str::from_utf8(&s[st..i]).ok()?.parse::<f64>().ok()?;
            }
            offset = Some(sign * mins * 60_000.0);
            continue;
        }
        if c.is_ascii_digit() {
            let st = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            let v: f64 = std::str::from_utf8(&s[st..i]).ok()?.parse().ok()?;
            if s.get(i) == Some(&b':') || (!time.is_empty() && time.len() < 3 && s.get(st.wrapping_sub(1)) == Some(&b':')) {
                time.push(v);
                if s.get(i) == Some(&b':') {
                    i += 1;
                }
                if s.get(i) == Some(&b'.') && time.len() == 3 {
                    i += 1;
                    let st = i;
                    while i < s.len() && s[i].is_ascii_digit() {
                        i += 1;
                    }
                    let frac = std::str::from_utf8(&s[st..i.min(st + 3)]).ok()?;
                    time.push(format!("0.{frac}").parse::<f64>().ok()? * 1000.0);
                }
            } else {
                if i - st >= 3 && year.is_none() {
                    year = Some(v);
                } else {
                    nums.push(v);
                }
                if matches!(s.get(i), Some(b'/' | b'-' | b'.')) {
                    i += 1;
                }
            }
            continue;
        }
        if c == b'-' || c == b'/' || c == b'.' {
            i += 1;
            continue;
        }
        return None;
    }
    // Reparto de los numeros sueltos: mes/dia/anio o dia y anio si el mes va con nombre.
    let mut it = nums.into_iter();
    if month.is_none() {
        month = Some(it.next()? - 1.0);
    }
    // Sin dia ("12/2026", "2026/12", "Dec 2026") vale el primero del mes, como en los demas
    // navegadores. Sin año escrito con cuatro cifras, el dia tiene que estar.
    if day.is_none() {
        day = Some(if year.is_some() { it.next().unwrap_or(1.0) } else { it.next()? });
    }
    if year.is_none() {
        let y = it.next()?;
        year = Some(if y < 50.0 {
            y + 2000.0
        } else if y < 100.0 {
            y + 1900.0
        } else {
            y
        });
    }
    if it.next().is_some() {
        return None;
    }
    let (y, m, d) = (year?, month?, day?);
    if !(0.0..12.0).contains(&m) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    let mut h = time.first().copied().unwrap_or(0.0);
    if let Some(p) = pm {
        if !(1.0..=12.0).contains(&h) {
            return None;
        }
        h = h % 12.0 + if p { 12.0 } else { 0.0 };
    }
    let mi = time.get(1).copied().unwrap_or(0.0);
    let sec = time.get(2).copied().unwrap_or(0.0);
    let ms = time.get(3).copied().unwrap_or(0.0);
    if h > 24.0 || mi > 59.0 || sec > 59.0 {
        return None;
    }
    let t = make_date(make_day(y, m, d), make_time(h, mi, sec, ms));
    Some(t - offset.unwrap_or(tz))
}

fn parse_date(rt: &mut Runtime, s: &Str) -> f64 {
    let t = crate::strings::trim(s, true, true);
    let View::L1(b) = t.view() else { return f64::NAN };
    if b.len() > 256 {
        return f64::NAN;
    }
    // Con forma AAAA-MM-DD solo vale el formato ISO: una fecha imposible es invalida.
    let d = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let iso_like = [0, 1, 2, 3, 5, 6, 8, 9].into_iter().all(d) && b.get(4) == Some(&b'-') && b.get(7) == Some(&b'-') && !d(10);
    let signed = matches!(b.first(), Some(b'+' | b'-'));
    // "2026-12-17 10:00:00 GMT+0100": fecha ISO con hora y zona a la antigua. Se admite si el
    // dia existe en ese mes.
    let iso_date_legacy_time = iso_like && b.get(10) == Some(&b' ') && {
        let n = |r: std::ops::Range<usize>| std::str::from_utf8(&b[r]).ok().and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        let (y, m, dd) = (n(0..4), n(5..7), n(8..10));
        let (_, _, last) = civil_from_days(days_from_civil(y, m + 1.0, 1.0) - 1.0);
        (1.0..=12.0).contains(&m) && dd >= 1.0 && dd <= last as f64
    };
    let parse = |tz: f64| {
        let legacy = || if (iso_like && !iso_date_legacy_time) || signed { None } else { parse_legacy(b, tz) };
        parse_iso(b, tz).or_else(legacy).unwrap_or(f64::NAN)
    };
    // Si el resultado depende de la zona, el texto daba una hora local.
    let (t, moved) = (parse(0.0), parse(60_000.0));
    time_clip(if t != moved { t - rt.tz_at_local(t) } else { t })
}

fn two(n: f64) -> String {
    format!("{:02}", n as i64)
}
fn fmt_year(y: f64) -> String {
    if y < 0.0 { format!("-{:04}", -y as i64) } else { format!("{:04}", y as i64) }
}
fn fmt_date(f: &[f64; 8]) -> String {
    format!("{} {} {} {}", DAYS[f[7] as usize % 7], MONTHS[f[1] as usize % 12], two(f[2]), fmt_year(f[0]))
}
fn fmt_tz(off_min: i32) -> String {
    let a = off_min.abs();
    format!("GMT{}{:02}{:02}", if off_min < 0 { '-' } else { '+' }, a / 60, a % 60)
}

fn date_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        let now = rt.now_ms();
        let f = fields(now + rt.tz_at(now));
        let zone = crate::intl::datetime::local_zone_label(rt, now);
        let s = format!("{} {}:{}:{} {} ({zone})", fmt_date(&f), two(f[3]), two(f[4]), two(f[5]), fmt_tz(rt.tz_min_at(now)));
        return Ok(rt.str(&s));
    }
    let t = match a.argc {
        0 => rt.now_ms(),
        1 => {
            let v = rt.arg(&a, 0);
            if let Some(o) = v.as_obj()
                && let Kind::Date(t) = rt.heap.obj(o).kind
            {
                t
            } else {
                let p = rt.to_primitive(v, 0)?;
                match p.as_str() {
                    Some(s) => {
                        let st = rt.s(s);
                        parse_date(rt, &st)
                    }
                    None => time_clip(rt.to_number(p)?),
                }
            }
        }
        _ => {
            let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
            for (i, slot) in n.iter_mut().enumerate().take((a.argc as usize).min(7)) {
                *slot = rt.to_number(rt.arg(&a, i))?;
            }
            if n[0].is_finite() && (0.0..=99.0).contains(&n[0].trunc()) {
                n[0] = 1900.0 + n[0].trunc();
            }
            let t = make_date(make_day(n[0], n[1], n[2]), make_time(n[3], n[4], n[5], n[6]));
            time_clip(t - rt.tz_at_local(t))
        }
    };
    let proto = rt.proto_from_ctor(a.new_target, P::Date)?;
    Ok(Value::obj(rt.new_obj_proto(proto, Kind::Date(t))))
}
fn date_now(rt: &mut Runtime, _: Args) -> Res<Value> {
    Ok(Value::number(rt.now_ms()))
}
fn date_parse(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    Ok(Value::number(parse_date(rt, &s)))
}
fn date_utc(rt: &mut Runtime, a: Args) -> Res<Value> {
    let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, slot) in n.iter_mut().enumerate().take((a.argc as usize).min(7)) {
        *slot = rt.to_number(rt.arg(&a, i))?;
    }
    if n[0].is_finite() && (0.0..=99.0).contains(&n[0].trunc()) {
        n[0] = 1900.0 + n[0].trunc();
    }
    Ok(Value::number(time_clip(make_date(make_day(n[0], n[1], n[2]), make_time(n[3], n[4], n[5], n[6])))))
}

/// Getters: selector = campo (0..7) | 8 si es UTC. 16: getTime/valueOf, 17: getTimezoneOffset, 18: getYear.
fn getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (_, t) = rt.this_time(a.this)?;
    if which == 16 {
        return Ok(Value::number(t));
    }
    if t.is_nan() {
        return Ok(Value::number(f64::NAN));
    }
    if which == 17 {
        return Ok(Value::number(-(rt.tz_min_at(t) as f64) + 0.0));
    }
    let local = t + if which & 8 != 0 { 0.0 } else { rt.tz_at(t) };
    let f = fields(local);
    if which == 18 {
        return Ok(Value::number(f[0] - 1900.0));
    }
    Ok(Value::number(f[(which & 7) as usize]))
}
/// Setters: selector = primer campo (0 anio, 1 mes, 2 dia, 3 hora, 4 min, 5 seg, 6 ms) | 8 si UTC.
/// 16: setTime, 18: setYear.
fn setter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, t) = rt.this_time(a.this)?;
    let mut args = Vec::with_capacity(a.argc as usize);
    for i in 0..(a.argc as usize).min(4) {
        args.push(rt.to_number(rt.arg(&a, i))?);
    }
    let store = |rt: &mut Runtime, v: f64| {
        if let Kind::Date(t) = &mut rt.heap.obj_mut(o).kind {
            *t = v;
        }
        Ok(Value::number(v))
    };
    if which == 16 {
        return store(rt, time_clip(args.first().copied().unwrap_or(f64::NAN)));
    }
    let utc = which & 8 != 0;
    let tz = if utc { 0.0 } else { rt.tz_at(t) };
    let first = if which == 18 { 0 } else { (which & 7) as usize };
    // Cuantos campos consecutivos admite cada setter.
    let max = match first {
        0 => 3,
        1 => 2,
        2 => 1,
        3 => 4,
        4 => 3,
        5 => 2,
        _ => 1,
    };
    if args.is_empty() {
        return store(rt, f64::NAN);
    }
    let mut f = if t.is_nan() {
        if first != 0 {
            return Ok(Value::number(f64::NAN));
        }
        fields(0.0)
    } else {
        fields(t + tz)
    };
    for (i, &v) in args.iter().take(max).enumerate() {
        f[first + i] = v;
    }
    if which == 18 && f[0].is_finite() && (0.0..=99.0).contains(&f[0].trunc()) {
        f[0] = 1900.0 + f[0].trunc();
    }
    let v = make_date(make_day(f[0], f[1], f[2]), make_time(f[3], f[4], f[5], f[6]));
    store(rt, time_clip(if utc { v } else { v - rt.tz_at_local(v) }))
}

/// toString (0), toDateString (1), toTimeString (2), toISOString (3), toUTCString (4),
/// toLocaleString (5), toLocaleDateString (6), toLocaleTimeString (7).
fn to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (_, t) = rt.this_time(a.this)?;
    if t.is_nan() {
        if which == 3 {
            return Err(rt.range_err("Invalid time value"));
        }
        return Ok(rt.str("Invalid Date"));
    }
    if which >= 5 {
        return crate::intl::datetime::to_locale_string(rt, t, rt.arg(&a, 0), rt.arg(&a, 1), [2, 0, 1][(which - 5) as usize % 3]);
    }
    let s = match which {
        3 => {
            let f = fields(t);
            let y = if (0.0..=9999.0).contains(&f[0]) {
                format!("{:04}", f[0] as i64)
            } else {
                format!("{}{:06}", if f[0] < 0.0 { '-' } else { '+' }, f[0].abs() as i64)
            };
            format!("{y}-{}-{}T{}:{}:{}.{:03}Z", two(f[1] + 1.0), two(f[2]), two(f[3]), two(f[4]), two(f[5]), f[6] as i64)
        }
        4 => {
            let f = fields(t);
            format!(
                "{}, {} {} {} {}:{}:{} GMT",
                DAYS[f[7] as usize % 7],
                two(f[2]),
                MONTHS[f[1] as usize % 12],
                fmt_year(f[0]),
                two(f[3]),
                two(f[4]),
                two(f[5])
            )
        }
        _ => {
            let f = fields(t + rt.tz_at(t));
            let date = fmt_date(&f);
            let mut time = format!("{}:{}:{} {}", two(f[3]), two(f[4]), two(f[5]), fmt_tz(rt.tz_min_at(t)));
            if which != 1 {
                // Como Chrome: el nombre de la zona en el idioma de la interfaz.
                time = format!("{time} ({})", crate::intl::datetime::local_zone_label(rt, t));
            }
            match which {
                1 => date,
                2 => time,
                _ => format!("{date} {time}"),
            }
        }
    };
    Ok(rt.str(&s))
}
fn to_json(rt: &mut Runtime, a: Args) -> Res<Value> {
    let o = rt.to_object(a.this)?;
    let tv = rt.to_primitive(Value::obj(o), 1)?;
    if tv.as_number().is_some_and(|n| !n.is_finite()) {
        return Ok(Value::NULL);
    }
    let k = rt.key("toISOString");
    let f = rt.get_o(o, k)?;
    rt.call(f, Value::obj(o), &[])
}
fn to_primitive(rt: &mut Runtime, a: Args) -> Res<Value> {
    let Some(o) = a.this.as_obj() else { return Err(rt.type_err("Date.prototype[Symbol.toPrimitive] called on non-object")) };
    let hint = rt.arg(&a, 0);
    let h = match hint.as_str() {
        Some(s) => rt.s(s).to_string(),
        None => String::new(),
    };
    let order = match h.as_str() {
        "string" | "default" => [atom::TO_STRING, atom::VALUE_OF],
        "number" => [atom::VALUE_OF, atom::TO_STRING],
        _ => return Err(rt.type_err("Invalid hint")),
    };
    for k in order {
        let f = rt.get_o(o, k)?;
        if rt.is_callable(f) {
            let r = rt.call(f, a.this, &[])?;
            if !r.is_object() {
                return Ok(r);
            }
        }
    }
    Err(rt.type_err("Cannot convert object to primitive value"))
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::Date);
    let c = rt.make_ctor("Date", 7, date_ctor, p);
    rt.method(c, "now", 0, date_now);
    rt.method(c, "parse", 1, date_parse);
    rt.method(c, "UTC", 7, date_utc);
    for (i, n) in ["FullYear", "Month", "Date", "Hours", "Minutes", "Seconds", "Milliseconds", "Day"].into_iter().enumerate() {
        rt.method_magic(p, &format!("get{n}"), 0, getter, i as i32);
        rt.method_magic(p, &format!("getUTC{n}"), 0, getter, i as i32 | 8);
        if i < 7 {
            let arity = [3, 2, 1, 4, 3, 2, 1][i];
            rt.method_magic(p, &format!("set{n}"), arity, setter, i as i32);
            rt.method_magic(p, &format!("setUTC{n}"), arity, setter, i as i32 | 8);
        }
    }
    rt.method_magic(p, "getTime", 0, getter, 16);
    rt.method_magic(p, "valueOf", 0, getter, 16);
    rt.method_magic(p, "getTimezoneOffset", 0, getter, 17);
    rt.method_magic(p, "getYear", 0, getter, 18);
    rt.method_magic(p, "setTime", 1, setter, 16);
    rt.method_magic(p, "setYear", 1, setter, 18);
    for (i, n) in ["toString", "toDateString", "toTimeString", "toISOString", "toUTCString", "toLocaleString", "toLocaleDateString", "toLocaleTimeString"]
        .into_iter()
        .enumerate()
    {
        let f = rt.method_magic(p, n, 0, to_string, i as i32);
        if i == 4 {
            let k = rt.key("toGMTString");
            rt.def(p, k, Value::obj(f), A_WC);
        }
    }
    rt.method(p, "toJSON", 1, to_json);
    let f = rt.native_fn("[Symbol.toPrimitive]", 1, to_primitive);
    rt.def(p, sym::TO_PRIMITIVE, Value::obj(f), A_C);
}
