//! Origenes en los textos en los que el usuario decide algo. Nunca se recortan por el final: el
//! principio de `accounts.google.com.atacante.example` engana. Se quita por la izquierda, el
//! dominio registrable se ve siempre y, si no cabe en una linea, sigue en la de debajo.

/// Donde empieza en `host` lo que no puede faltar: el dominio registrable, o el host entero si no
/// lo tiene.
pub(crate) fn kept_start(host: &str) -> usize {
    rsm_url::psl::registrable_domain(host).map_or(0, |d| host.len() - d.len())
}

/// Lo menos que se ensena de `host[:puerto]`: lo de [`kept_start`] con su puerto.
fn kept(authority: &str) -> usize {
    let host = match authority.starts_with('[') {
        true => authority,
        false => authority.split(':').next().unwrap_or(authority),
    };
    authority.len() - kept_start(host)
}

/// `origin` (un origen serializado o un host) tal cual si cabe; si no, sin esquema y recortado
/// por la izquierda lo justo. Nunca pierde el dominio registrable, que puede no caber: quien lo
/// pinta parte la linea ([`break_line`]).
pub(crate) fn elide(origin: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(origin) {
        return origin.to_string();
    }
    let authority = origin.split_once("://").map_or(origin, |o| o.1);
    if fits(authority) {
        return authority.to_string();
    }
    let max = authority.len() - kept(authority);
    if max == 0 {
        return authority.to_string();
    }
    let from = |start: usize| {
        let start = (start..=max).find(|&i| authority.is_char_boundary(i)).unwrap_or(max);
        format!("\u{2026}{}", &authority[start..])
    };
    // El corte mas a la izquierda que cabe.
    let (mut lo, mut hi) = (1, max);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if fits(&from(mid)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    from(lo)
}

/// Parte `line` por caracteres en trozos que quepan.
pub(crate) fn break_line(line: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for c in line.chars() {
        current.push(c);
        if !fits(&current) && current.chars().count() > 1 {
            current.pop();
            lines.push(std::mem::replace(&mut current, c.to_string()));
        }
    }
    lines.push(current);
    lines
}

/// Como [`elide`] para una sola linea que no se puede partir: si ni el dominio registrable cabe,
/// se ve su final.
pub(crate) fn elide_line(origin: &str, fits: impl Fn(&str) -> bool) -> String {
    let short = elide(origin, &fits);
    crate::ui::url_view::cut_start(&short, fits)
}

/// Dos hosts en una linea con `room` para los dos: el que quepa en la mitad deja lo que le
/// sobra al otro, y cada uno se recorta como en [`elide_line`].
pub(crate) fn share(hosts: [&str; 2], room: f32, width: impl Fn(&str) -> f32) -> [String; 2] {
    let half = room / 2.0;
    let wide = hosts.map(&width);
    let budget = |i: usize| half.max(room - wide[1 - i]);
    [0, 1].map(|i| elide_line(hosts[i], |h| width(h) <= budget(i)))
}

/// Las lineas de `text(origin)`: una si cabe; si ni recortandolo, el origen en las suyas, con lo
/// que la frase dice antes encima y lo de despues debajo.
pub(crate) fn lines(origin: &str, text: impl Fn(&str) -> String, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let one = text(&elide(origin, |o| fits(&text(o))));
    if fits(&one) {
        return vec![one];
    }
    let around = text("\0");
    let (before, after) = around.split_once('\0').unwrap_or((&around, ""));
    let mut lines = Vec::new();
    if !before.trim().is_empty() {
        lines.extend(break_line(before.trim(), &fits));
    }
    lines.extend(break_line(&elide(origin, &fits), &fits));
    if !after.trim().is_empty() {
        lines.push(after.trim().to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Anchura de prueba: un caracter, una unidad.
    fn width(n: usize) -> impl Fn(&str) -> bool {
        move |s| s.chars().count() <= n
    }

    #[test]
    fn the_registrable_domain_stays() {
        let spoof = "https://accounts.google.com.attacker.example";
        assert_eq!(elide(spoof, width(60)), spoof);
        assert_eq!(elide(spoof, width(36)), "accounts.google.com.attacker.example");
        let short = elide(spoof, width(21));
        assert!(short.starts_with('\u{2026}') && short.ends_with(".attacker.example") && short.chars().count() == 21, "{short}");
        // Ni el dominio cabe: se queda entero.
        assert_eq!(elide(spoof, width(5)), "\u{2026}attacker.example");
        assert_eq!(elide("https://login.bank.co.uk:8443", width(3)), "\u{2026}bank.co.uk:8443");
        // Sin dominio registrable no hay nada que quitar.
        for whole in ["192.168.100.200", "[2001:db8::1]:8080", "localhost"] {
            assert_eq!(elide(&format!("http://{whole}"), width(3)), whole);
        }
    }

    #[test]
    fn two_hosts_share_a_line() {
        let width = |s: &str| s.chars().count() as f32;
        let long = "accounts.google.com.attacker.example";
        assert_eq!(share(["a.example", long], 40.0, width), ["a.example".to_string(), "\u{2026}ts.google.com.attacker.example".to_string()]);
        assert_eq!(share([long, long], 40.0, width).map(|h| h.chars().count()), [20, 20]);
        // Ni el dominio cabe: se ve su final.
        assert_eq!(elide_line(long, |h| h.chars().count() <= 10), "\u{2026}r.example");
    }

    #[test]
    fn what_does_not_fit_takes_more_lines() {
        let wants = |o: &str| format!("{o} wants to");
        assert_eq!(lines("https://a.example", wants, width(40)), ["https://a.example wants to"]);
        assert_eq!(lines("https://accounts.google.com.attacker.example", wants, width(30)), ["\u{2026}com.attacker.example wants to"]);
        assert_eq!(lines("https://www.attacker.example", wants, width(20)), ["www.attacker.example", "wants to"]);
        assert_eq!(lines("https://www.attacker.example", wants, width(10)), ["\u{2026}attacker.", "example", "wants to"]);
        assert_eq!(lines("https://www.attacker.example", |o| o.to_string(), width(10)), ["\u{2026}attacker.", "example"]);
        let at = |o: &str| format!("Page at {o} says");
        assert_eq!(lines("https://a.example", at, width(40)), ["Page at https://a.example says"]);
        assert_eq!(lines("https://www.attacker.example", at, width(20)), ["Page at", "www.attacker.example", "says"]);
    }
}
