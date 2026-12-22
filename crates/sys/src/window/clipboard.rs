//! Portapapeles: texto, HTML (CF_HTML) e imagen (CF_DIBV5 / CF_DIB).
//!
//! El contenido del portapapeles lo escribe cualquier aplicacion: se trata como hostil
//! (tamanos acotados, cabeceras validadas, nada de panicos).

use super::Image;
use crate::w32::gui::User32;
use crate::w32::{self, HANDLE, HWND, k32};
use std::io;
use std::thread;
use std::time::Duration;

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
/// Maximo de bytes leidos del portapapeles.
pub const MAX_CLIPBOARD_BYTES: usize = 256 << 20;
/// Lado maximo de una imagen leida del portapapeles.
pub const MAX_IMAGE_SIDE: u32 = 16_384;

/// Portapapeles abierto; se cierra al soltarlo (y destruye su ventana propietaria).
struct Open {
    u: &'static User32,
    owner: HWND,
}

impl Open {
    fn new(with_owner: bool) -> io::Result<Open> {
        let u = User32::get()?;
        let mut owner: HWND = std::ptr::null_mut();
        if with_owner {
            let cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: clase del sistema; ventana solo de mensajes (HWND_MESSAGE).
            owner = unsafe {
                (u.CreateWindowExW)(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    -3isize as HWND,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if owner.is_null() {
                return Err(io::Error::last_os_error());
            }
        }
        // Otra aplicacion puede tenerlo abierto un instante: se reintenta brevemente.
        for i in 0..20 {
            // SAFETY: `owner` es nulo o nuestra ventana.
            if unsafe { (u.OpenClipboard)(owner) } != 0 {
                return Ok(Open { u, owner });
            }
            thread::sleep(Duration::from_millis(5 + i));
        }
        let e = io::Error::last_os_error();
        if !owner.is_null() {
            // SAFETY: ventana creada arriba.
            unsafe { (u.DestroyWindow)(owner) };
        }
        Err(e)
    }

    fn get(&self, fmt: u32) -> Option<Vec<u8>> {
        // SAFETY: portapapeles abierto por nosotros.
        if unsafe { (self.u.IsClipboardFormatAvailable)(fmt) } == 0 {
            return None;
        }
        // SAFETY: portapapeles abierto; el handle pertenece al portapapeles (no se libera).
        let h = unsafe { (self.u.GetClipboardData)(fmt) };
        if h.is_null() {
            return None;
        }
        // SAFETY: handle global valido mientras el portapapeles este abierto.
        let size = unsafe { k32::GlobalSize(h) };
        if size == 0 || size > MAX_CLIPBOARD_BYTES {
            return None;
        }
        // SAFETY: se bloquea, se copian `size` bytes y se desbloquea.
        unsafe {
            let p = k32::GlobalLock(h);
            if p.is_null() {
                return None;
            }
            let v = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
            k32::GlobalUnlock(h);
            Some(v)
        }
    }

    fn empty(&self) -> io::Result<()> {
        // SAFETY: portapapeles abierto con propietario.
        w32::check(unsafe { (self.u.EmptyClipboard)() })
    }

    fn set(&self, fmt: u32, data: &[u8]) -> io::Result<()> {
        // SAFETY: memoria movible nueva; se copia y, si SetClipboardData la acepta, pasa a
        // ser del sistema; si no, se libera aqui.
        unsafe {
            let h: HANDLE = k32::GlobalAlloc(k32::GMEM_MOVEABLE, data.len().max(1));
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let p = k32::GlobalLock(h);
            if p.is_null() {
                k32::GlobalFree(h);
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast::<u8>(), data.len());
            k32::GlobalUnlock(h);
            if (self.u.SetClipboardData)(fmt, h).is_null() {
                let e = io::Error::last_os_error();
                k32::GlobalFree(h);
                return Err(e);
            }
        }
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: cerramos lo que abrimos y destruimos nuestra ventana.
        unsafe {
            (self.u.CloseClipboard)();
            if !self.owner.is_null() {
                (self.u.DestroyWindow)(self.owner);
            }
        }
    }
}

fn html_format() -> io::Result<u32> {
    let u = User32::get()?;
    let n: Vec<u16> = "HTML Format\0".encode_utf16().collect();
    // SAFETY: cadena terminada en NUL.
    let f = unsafe { (u.RegisterClipboardFormatW)(n.as_ptr()) };
    if f == 0 { Err(io::Error::last_os_error()) } else { Ok(f) }
}

fn utf16_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().filter(|&c| c != 0).chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

fn text_from_bytes(b: &[u8]) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    w32::from_wide(&units)
}

/// Contador que cambia cada vez que alguien modifica el portapapeles.
pub fn sequence_number() -> io::Result<u32> {
    let u = User32::get()?;
    // SAFETY: sin argumentos.
    Ok(unsafe { (u.GetClipboardSequenceNumber)() })
}

pub fn get_text() -> io::Result<Option<String>> {
    let c = Open::new(false)?;
    Ok(c.get(CF_UNICODETEXT).map(|b| text_from_bytes(&b)))
}

pub fn set_text(text: &str) -> io::Result<()> {
    let c = Open::new(true)?;
    c.empty()?;
    c.set(CF_UNICODETEXT, &utf16_bytes(text))
}

fn registered_format(name: &str) -> io::Result<u32> {
    let u = User32::get()?;
    let n: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: cadena terminada en NUL.
    let f = unsafe { (u.RegisterClipboardFormatW)(n.as_ptr()) };
    if f == 0 { Err(io::Error::last_os_error()) } else { Ok(f) }
}

/// Texto secreto (una contrasena): se excluye del historial del portapapeles de Windows, de su
/// sincronizacion en la nube y de los monitores que lo respetan. Devuelve el contador del
/// portapapeles tras escribirlo.
pub fn set_secret_text(text: &str) -> io::Result<u32> {
    let c = Open::new(true)?;
    c.empty()?;
    c.set(CF_UNICODETEXT, &utf16_bytes(text))?;
    let zero = 0u32.to_le_bytes();
    for name in ["ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
        c.set(registered_format(name)?, &zero)?;
    }
    drop(c);
    sequence_number()
}

/// Vacia el portapapeles.
pub fn clear() -> io::Result<()> {
    Open::new(true)?.empty()
}

/// Fragmento HTML del portapapeles (entre StartFragment y EndFragment).
pub fn get_html() -> io::Result<Option<String>> {
    let fmt = html_format()?;
    let c = Open::new(false)?;
    Ok(c.get(fmt).and_then(|b| parse_cf_html(&b)))
}

/// Copia un fragmento HTML y, opcionalmente, su texto plano alternativo.
pub fn set_html(fragment: &str, alt_text: Option<&str>) -> io::Result<()> {
    let fmt = html_format()?;
    let data = build_cf_html(fragment);
    let c = Open::new(true)?;
    c.empty()?;
    c.set(fmt, &data)?;
    if let Some(t) = alt_text {
        c.set(CF_UNICODETEXT, &utf16_bytes(t))?;
    }
    Ok(())
}

pub fn get_image() -> io::Result<Option<Image>> {
    let c = Open::new(false)?;
    let data = c.get(CF_DIBV5).or_else(|| c.get(CF_DIB));
    Ok(data.and_then(|d| dib_to_image(&d)))
}

/// Copia una imagen BGRA (alfa no premultiplicado) como CF_DIBV5.
pub fn set_image(img: &Image) -> io::Result<()> {
    let data = image_to_dibv5(img).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "imagen invalida"))?;
    let c = Open::new(true)?;
    c.empty()?;
    c.set(CF_DIBV5, &data)
}

/// Lo que se escribe o se lee de una vez.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<Image>,
}

/// Lee texto, fragmento HTML y, si `image`, la imagen.
pub fn get_contents(image: bool) -> io::Result<Contents> {
    let fmt = html_format()?;
    let c = Open::new(false)?;
    let text = c.get(CF_UNICODETEXT).map(|b| text_from_bytes(&b));
    let html = c.get(fmt).and_then(|b| parse_cf_html(&b));
    let image = if image { c.get(CF_DIBV5).or_else(|| c.get(CF_DIB)).and_then(|d| dib_to_image(&d)) } else { None };
    Ok(Contents { text, html, image })
}

/// Sustituye el contenido por `contents`, todos sus formatos a la vez.
pub fn set_contents(contents: &Contents) -> io::Result<()> {
    let fmt = html_format()?;
    let dib = match &contents.image {
        Some(img) => Some(image_to_dibv5(img).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "imagen invalida"))?),
        None => None,
    };
    let c = Open::new(true)?;
    c.empty()?;
    if let Some(d) = dib {
        c.set(CF_DIBV5, &d)?;
    }
    if let Some(h) = &contents.html {
        c.set(fmt, &build_cf_html(h))?;
    }
    if let Some(t) = &contents.text {
        c.set(CF_UNICODETEXT, &utf16_bytes(t))?;
    }
    Ok(())
}

/// Construye CF_HTML (UTF-8 con cabecera de desplazamientos).
pub fn build_cf_html(fragment: &str) -> Vec<u8> {
    const HDR: &str = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let pre = "<html><body>\r\n<!--StartFragment-->";
    let post = "<!--EndFragment-->\r\n</body></html>";
    let start_html = HDR.len();
    let start_frag = start_html + pre.len();
    let end_frag = start_frag + fragment.len();
    let end_html = end_frag + post.len();
    let hdr =
        format!("Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n");
    debug_assert_eq!(hdr.len(), HDR.len());
    let mut out = Vec::with_capacity(end_html + 1);
    out.extend_from_slice(hdr.as_bytes());
    out.extend_from_slice(pre.as_bytes());
    out.extend_from_slice(fragment.as_bytes());
    out.extend_from_slice(post.as_bytes());
    out.push(0);
    out
}

/// Extrae el fragmento de un CF_HTML; `None` si la cabecera es invalida.
pub fn parse_cf_html(data: &[u8]) -> Option<String> {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    let data = &data[..end];
    let head = &data[..data.len().min(1024)];
    let head = String::from_utf8_lossy(head);
    let field = |name: &str| -> Option<usize> {
        let i = head.find(name)? + name.len();
        let digits: String = head[i..].chars().take_while(char::is_ascii_digit).take(12).collect();
        digits.parse().ok()
    };
    let (s, e) = match (field("StartFragment:"), field("EndFragment:")) {
        (Some(s), Some(e)) => (s, e),
        _ => (field("StartHTML:")?, field("EndHTML:")?),
    };
    if s > e || e > data.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&data[s..e]).into_owned())
}

fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn rd_i32(d: &[u8], o: usize) -> Option<i32> {
    rd_u32(d, o).map(|v| v as i32)
}
fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

/// Decodifica un DIB empaquetado (BITMAPINFOHEADER o V5) de 24 o 32 bpp.
pub fn dib_to_image(d: &[u8]) -> Option<Image> {
    let hsize = rd_u32(d, 0)? as usize;
    if !(40..=124).contains(&hsize) {
        return None;
    }
    let w = rd_i32(d, 4)?;
    let h = rd_i32(d, 8)?;
    let bpp = rd_u16(d, 14)?;
    let comp = rd_u32(d, 16)?;
    let colors_used = rd_u32(d, 32)?;
    if w <= 0 || h == 0 || h == i32::MIN || w as u32 > MAX_IMAGE_SIDE || h.unsigned_abs() > MAX_IMAGE_SIDE {
        return None;
    }
    let (w, top_down, hh) = (w as u32, h < 0, h.unsigned_abs());
    // Mascaras: en V4/V5 van en la cabecera; con BI_BITFIELDS y cabecera de 40, detras.
    let mut offset = hsize;
    let masks = match (bpp, comp) {
        (32, 0) => None,
        (32, 3) => {
            let m = if hsize >= 52 {
                (rd_u32(d, 40)?, rd_u32(d, 44)?, rd_u32(d, 48)?, if hsize >= 56 { rd_u32(d, 52)? } else { 0 })
            } else {
                offset += 12;
                (rd_u32(d, 40)?, rd_u32(d, 44)?, rd_u32(d, 48)?, 0)
            };
            Some(m)
        }
        (24, 0) => None,
        _ => return None,
    };
    offset += colors_used.min(256) as usize * 4;
    let stride = (w as usize * bpp as usize).div_ceil(32) * 4;
    let need = offset.checked_add(stride.checked_mul(hh as usize)?)?;
    if d.len() < need {
        return None;
    }
    let shift = |m: u32| m.trailing_zeros().min(31);
    let mut pixels = Vec::with_capacity(w as usize * hh as usize);
    let mut any_alpha = false;
    for y in 0..hh {
        let row = if top_down { y } else { hh - 1 - y } as usize;
        let base = offset + row * stride;
        for x in 0..w as usize {
            let px = match bpp {
                24 => {
                    let p = base + x * 3;
                    0xFF00_0000 | u32::from(d[p + 2]) << 16 | u32::from(d[p + 1]) << 8 | u32::from(d[p])
                }
                _ => {
                    let v = rd_u32(d, base + x * 4)?;
                    match masks {
                        None => v,
                        Some((r, g, b, a)) => {
                            let c = |m: u32| if m == 0 { 0 } else { ((v & m) >> shift(m)) & 0xFF };
                            c(a) << 24 | c(r) << 16 | c(g) << 8 | c(b)
                        }
                    }
                }
            };
            any_alpha |= px >> 24 != 0;
            pixels.push(px);
        }
    }
    if bpp == 32 && !any_alpha {
        // Muchas aplicaciones dejan el alfa a cero: se interpreta como opaco.
        for p in &mut pixels {
            *p |= 0xFF00_0000;
        }
    }
    Some(Image { width: w, height: hh, pixels })
}

/// Codifica como CF_DIBV5 descendente de 32 bpp con alfa.
pub fn image_to_dibv5(img: &Image) -> Option<Vec<u8>> {
    if img.width == 0 || img.height == 0 || img.width > MAX_IMAGE_SIDE || img.height > MAX_IMAGE_SIDE {
        return None;
    }
    if img.pixels.len() != img.width as usize * img.height as usize {
        return None;
    }
    let mut out = Vec::with_capacity(124 + img.pixels.len() * 4);
    let put = |o: &mut Vec<u8>, v: u32| o.extend_from_slice(&v.to_le_bytes());
    put(&mut out, 124);
    put(&mut out, img.width);
    put(&mut out, (-(img.height as i32)) as u32);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    put(&mut out, 3); // BI_BITFIELDS
    put(&mut out, (img.pixels.len() * 4) as u32);
    put(&mut out, 2835);
    put(&mut out, 2835);
    put(&mut out, 0);
    put(&mut out, 0);
    put(&mut out, 0x00FF_0000);
    put(&mut out, 0x0000_FF00);
    put(&mut out, 0x0000_00FF);
    put(&mut out, 0xFF00_0000);
    put(&mut out, 0x7352_4742); // LCS_sRGB
    out.resize(124, 0);
    // bV5Intent = LCS_GM_IMAGES (offset 108)
    out[108..112].copy_from_slice(&4u32.to_le_bytes());
    for p in &img.pixels {
        put(&mut out, *p);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_roundtrip() {
        let frag = "<b>hola</b> mundo \u{00f1}";
        let data = build_cf_html(frag);
        assert_eq!(parse_cf_html(&data).unwrap(), frag);
    }

    #[test]
    fn cf_html_hostile() {
        assert_eq!(parse_cf_html(b""), None);
        assert_eq!(parse_cf_html(b"StartFragment:999999999999\r\nEndFragment:5"), None);
        assert_eq!(parse_cf_html(b"StartFragment:10\r\nEndFragment:99999999"), None);
        assert_eq!(parse_cf_html(b"StartFragment:5\r\nEndFragment:3"), None);
    }

    #[test]
    fn dib_roundtrip_and_hostile() {
        let img = Image { width: 3, height: 2, pixels: vec![0x8011_2233, 0xFF44_5566, 0, 1, 2, 0xFFFF_FFFF] };
        let d = image_to_dibv5(&img).unwrap();
        assert_eq!(dib_to_image(&d).unwrap(), img);
        // Truncado, dimensiones absurdas y cabeceras raras: siempre None, nunca panico.
        assert!(dib_to_image(&d[..d.len() - 1]).is_none());
        let mut big = d.clone();
        big[4..8].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        assert!(dib_to_image(&big).is_none());
        let mut neg = d.clone();
        neg[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
        assert!(dib_to_image(&neg).is_none());
        for n in 0..d.len() {
            let _ = dib_to_image(&d[..n]);
        }
        assert!(image_to_dibv5(&Image { width: 2, height: 2, pixels: vec![0; 3] }).is_none());
    }

    #[test]
    fn dib_24bpp_bottom_up() {
        // 2x2, filas de 8 bytes (6 + relleno), de abajo arriba.
        let mut d = vec![0u8; 40];
        d[0..4].copy_from_slice(&40u32.to_le_bytes());
        d[4..8].copy_from_slice(&2i32.to_le_bytes());
        d[8..12].copy_from_slice(&2i32.to_le_bytes());
        d[12..14].copy_from_slice(&1u16.to_le_bytes());
        d[14..16].copy_from_slice(&24u16.to_le_bytes());
        d.extend_from_slice(&[1, 2, 3, 4, 5, 6, 0, 0]); // fila inferior
        d.extend_from_slice(&[7, 8, 9, 10, 11, 12, 0, 0]); // fila superior
        let img = dib_to_image(&d).unwrap();
        assert_eq!(img.pixels, vec![0xFF09_0807, 0xFF0C_0B0A, 0xFF03_0201, 0xFF06_0504]);
    }

    /// Solo lectura: no modifica el portapapeles del usuario.
    #[test]
    fn read_does_not_fail() {
        let before = sequence_number().unwrap();
        let _ = get_text();
        let _ = get_html();
        let _ = get_image();
        assert_eq!(sequence_number().unwrap(), before);
    }
}
