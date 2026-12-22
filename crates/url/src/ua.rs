//! Agente de usuario que anuncia el navegador: una sola fuente para la cabecera `User-Agent` de la
//! red (`rsm-net`) y para `navigator.userAgent` y `appVersion` (`rsm-webapi`), para que nunca
//! digan versiones distintas. Esta aqui porque este es el unico crate que comparten los dos sin
//! dependencias nuevas.

/// Version mayor de Chrome que se anuncia, como texto (de aqui salen las dos constantes).
macro_rules! chrome_major {
    () => {
        "159"
    };
}

/// Version mayor de Chrome que se anuncia. El resto de la cadena es fijo (UA reducido).
pub const CHROME_MAJOR: u32 = parse_u32(chrome_major!());

/// User-Agent reducido de Chrome: sin version real del sistema ni datos de la maquina.
pub const USER_AGENT: &str =
    concat!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/", chrome_major!(), ".0.0.0 Safari/537.36");

/// `platformVersion` de las Client Hints en Windows, como Chrome: la version del contrato
/// `Windows.Foundation.UniversalApiContract` de cada compilacion (la tabla de Microsoft para
/// distinguir Windows 10 de 11: 1.0.0 a 10.0.0 son Windows 10; 13.0.0 o mas, Windows 11). Las
/// compilaciones posteriores a la ultima conocida dan la ultima; las anteriores a Windows 10, 0.0.0.
pub fn windows_platform_version(major: u32, build: u32) -> &'static str {
    const TABLE: &[(u32, &str)] = &[
        (10240, "1.0.0"),
        (10586, "2.0.0"),
        (14393, "3.0.0"),
        (15063, "4.0.0"),
        (16299, "5.0.0"),
        (17134, "6.0.0"),
        (17763, "7.0.0"),
        (18362, "8.0.0"),
        (19041, "10.0.0"),
        (22000, "14.0.0"),
        (22621, "15.0.0"),
        (26100, "19.0.0"),
    ];
    if major < 10 {
        return "0.0.0";
    }
    TABLE.iter().rev().find(|(b, _)| build >= *b).map_or("0.0.0", |(_, v)| v)
}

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
    fn platform_version_by_build() {
        assert_eq!(windows_platform_version(6, 9600), "0.0.0");
        assert_eq!(windows_platform_version(10, 10240), "1.0.0");
        assert_eq!(windows_platform_version(10, 17763), "7.0.0");
        assert_eq!(windows_platform_version(10, 19045), "10.0.0");
        assert_eq!(windows_platform_version(10, 22000), "14.0.0");
        assert_eq!(windows_platform_version(10, 22631), "15.0.0");
        assert_eq!(windows_platform_version(10, 26100), "19.0.0");
        assert_eq!(windows_platform_version(10, 26300), "19.0.0");
        assert_eq!(windows_platform_version(10, 9999), "0.0.0");
    }

    #[test]
    fn version_and_string_agree() {
        assert_eq!(CHROME_MAJOR, 159);
        assert!(USER_AGENT.contains(&format!(" Chrome/{CHROME_MAJOR}.0.0.0 ")), "{USER_AGENT}");
    }
}
