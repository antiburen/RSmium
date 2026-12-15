//! Utilidades: hash rapido y serializacion basica de CSSOM.

use std::collections::HashMap;
use std::fmt::Write;
use std::hash::{BuildHasherDefault, Hasher};

/// Hash rapido para claves que la pagina no elige libremente (ids de nodo, punteros, indices).
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl FastHasher {
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b));
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.add(v.into());
    }
    fn write_u16(&mut self, v: u16) {
        self.add(v.into());
    }
    fn write_u32(&mut self, v: u32) {
        self.add(v.into());
    }
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// FNV-1a sobre el texto en minusculas ASCII: sirve igual en modo normal y en quirks.
pub fn name_hash(s: &str) -> u32 {
    s.bytes()
        .fold(0x811c_9dc5, |h, b| (h ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193))
}

/// Numero con un maximo de seis cifras significativas, sin ceros sobrantes.
pub fn write_number(v: f32, out: &mut String) {
    if !v.is_finite() {
        out.push_str(if v.is_nan() {
            "NaN"
        } else if v > 0.0 {
            "infinity"
        } else {
            "-infinity"
        });
        return;
    }
    if v == v.trunc() {
        // `+ 0.0` convierte -0 en 0.
        let _ = write!(out, "{}", v + 0.0);
        return;
    }
    let int_digits = if v.abs() < 1.0 { 0 } else { v.abs().log10().floor() as usize + 1 };
    let start = out.len();
    let _ = write!(out, "{:.*}", 6usize.saturating_sub(int_digits), v);
    if out[start..].contains('.') {
        while out.ends_with('0') {
            out.pop();
        }
        if out.ends_with('.') {
            out.pop();
        }
    }
    if &out[start..] == "-0" {
        out.truncate(start);
        out.push('0');
    }
}

pub fn write_unit(v: f32, unit: &str, out: &mut String) {
    write_number(v, out);
    out.push_str(unit);
}

/// Serializa un identificador con los escapes de CSSOM.
pub fn write_ident(s: &str, out: &mut String) {
    let mut chars = s.chars().enumerate().peekable();
    let starts_dash = s.starts_with('-');
    while let Some((i, c)) = chars.next() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\x01'..='\x1f' | '\x7f' => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            '0'..='9' if i == 0 || (i == 1 && starts_dash) => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            '-' if i == 0 && chars.peek().is_none() => out.push_str("\\-"),
            c if !c.is_ascii() || c.is_ascii_alphanumeric() || c == '-' || c == '_' => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
}

/// Serializa una cadena entre comillas dobles.
pub fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\x01'..='\x1f' | '\x7f' => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Minusculas ASCII sin reservar memoria si ya lo esta.
pub fn lower(s: &str) -> std::borrow::Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) { s.to_ascii_lowercase().into() } else { s.into() }
}
