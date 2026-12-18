//! Agente de usuario que anuncia el navegador: una sola fuente para la cabecera `User-Agent` de la
//! red (`rsm-net`) y para `navigator.userAgent` y `appVersion` (`rsm-webapi`), para que nunca
//! digan versiones distintas. Esta aqui porque este es el unico crate que comparten los dos sin
//! dependencias nuevas.

/// Version mayor de Chrome que se anuncia, como texto (de aqui salen las dos constantes).
macro_rules! chrome_major {
    () => {
        "143"
    };
}

/// Version mayor de Chrome que se anuncia. El resto de la cadena es fijo (UA reducido).
pub const CHROME_MAJOR: u32 = parse_u32(chrome_major!());

/// User-Agent reducido de Chrome: sin version real del sistema ni datos de la maquina.
pub const USER_AGENT: &str =
    concat!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/", chrome_major!(), ".0.0.0 Safari/537.36");

const fn parse_u32(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0u32;
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as u32;
        i += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_string_agree() {
        assert_eq!(CHROME_MAJOR, 143);
        assert!(USER_AGENT.contains(&format!(" Chrome/{CHROME_MAJOR}.0.0.0 ")), "{USER_AGENT}");
    }
}
