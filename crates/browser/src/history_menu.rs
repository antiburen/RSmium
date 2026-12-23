//! Menu de atras y adelante (pulsacion larga, arrastre hacia abajo o boton derecho), como el de
//! Chrome: las doce entradas mas cercanas y, si hay mas, donde cambia el sitio. Salen tambien
//! las que los botones se saltan.

use crate::app::tab::{Entry, Internal};
use crate::commands::{Cmd, MenuItem};
use crate::strings as s;
use crate::ui::Icon;
use rsm_url::Url;

const MAX_ITEMS: usize = 12;
const MAX_CHAPTER_STOPS: usize = 5;

/// Lo que ensena el menu estando en la entrada `at`; vacio si no hay ninguna hacia ese lado.
pub(crate) fn items(entries: &[Entry], at: usize, forward: bool) -> Vec<MenuItem> {
    let near: Vec<usize> = if forward { (at + 1..entries.len()).take(MAX_ITEMS).collect() } else { (0..at.min(entries.len())).rev().take(MAX_ITEMS).collect() };
    let Some(&far) = near.last() else { return Vec::new() };
    let entry = |j: usize| {
        let e = &entries[j];
        let label = if e.title.is_empty() { e.url.as_str() } else { &e.title };
        MenuItem::new(label, "", Cmd::GoToEntry(j, e.state.key.clone())).icon(Icon::Globe)
    };
    let mut out: Vec<MenuItem> = near.iter().map(|&j| entry(j)).collect();
    if near.len() == MAX_ITEMS {
        let stops: Vec<usize> = std::iter::successors(next_stop(entries, far, forward), |&j| next_stop(entries, j, forward)).take(MAX_CHAPTER_STOPS).collect();
        if !stops.is_empty() {
            out.push(MenuItem::sep());
            out.extend(stops.into_iter().map(entry));
        }
    }
    out.push(MenuItem::sep());
    out.push(MenuItem::new(s::SHOW_FULL_HISTORY, "", Cmd::Show(Internal::History)).icon(Icon::History));
    out
}

/// La siguiente entrada tras `from` en la que acaba un tramo de un mismo sitio. Hacia delante,
/// la ultima del tramo que empieza tras `from` (la ultima de todas cuenta siempre); hacia atras,
/// la primera anterior a `from` que es de otro sitio.
fn next_stop(entries: &[Entry], from: usize, forward: bool) -> Option<usize> {
    if forward {
        let start = from + 1;
        let url = &entries.get(start)?.url;
        Some((start + 1..entries.len()).find(|&i| !same_site(url, &entries[i].url)).map_or(entries.len() - 1, |i| i - 1))
    } else {
        let url = &entries.get(from)?.url;
        (0..from).rev().find(|&i| !same_site(url, &entries[i].url))
    }
}

/// Mismo anfitrion o mismo dominio registrable.
fn same_site(a: &Url, b: &Url) -> bool {
    let site = rsm_url::psl::registrable_domain;
    match (a.host_str(), b.host_str()) {
        (Some(x), Some(y)) => x == y || site(x).is_some_and(|d| site(y) == Some(d)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(urls: &[String]) -> Vec<Entry> {
        urls.iter()
            .enumerate()
            .map(|(i, u)| {
                let mut e = Entry { url: Url::parse(u).unwrap(), title: format!("t{i}"), favicon: None, post: false, doc: None, state: Default::default() };
                e.state.skip = i % 2 == 1;
                e
            })
            .collect()
    }

    fn shown(items: &[MenuItem]) -> Vec<String> {
        items.iter().map(|i| if i.separator { "-".into() } else { i.label.clone() }).collect()
    }

    #[test]
    fn lists_the_nearest_first_with_skipped_ones_and_the_full_history() {
        let e = entries(&(0..4).map(|i| format!("https://a.example/{i}")).collect::<Vec<_>>());
        assert_eq!(shown(&items(&e, 2, false)), ["t1", "t0", "-", s::SHOW_FULL_HISTORY.get()]);
        assert_eq!(shown(&items(&e, 2, true)), ["t3", "-", s::SHOW_FULL_HISTORY.get()]);
        assert!(items(&e, 0, false).is_empty() && items(&e, 3, true).is_empty());
    }

    #[test]
    fn beyond_twelve_come_the_site_changes() {
        // Tramos: 0-1 de uno, 2-3 de otro (y un subdominio suyo), 4-19 del tercero.
        let urls: Vec<String> = (0..20)
            .map(|i| match i {
                0 | 1 => format!("https://uno.com/{i}"),
                2 => format!("https://dos.com/{i}"),
                3 => format!("https://www.dos.com/{i}"),
                _ => format!("https://tres.com/{i}"),
            })
            .collect();
        let e = entries(&urls);
        let back = shown(&items(&e, 19, false));
        assert_eq!(back[..12], (7..19).rev().map(|i| format!("t{i}")).collect::<Vec<_>>());
        assert_eq!(back[12..], ["-".to_string(), "t3".into(), "t1".into(), "-".into(), s::SHOW_FULL_HISTORY.get().to_string()]);
        let forward = shown(&items(&e, 0, true));
        assert_eq!(forward[11..], ["t12".to_string(), "-".into(), "t19".into(), "-".into(), s::SHOW_FULL_HISTORY.get().to_string()]);
    }
}
