//! `preconnect` y `dns-prefetch` que pide un documento, con `<link>` o con la cabecera `Link`: se
//! prepara la conexion con las reglas de una peticion suya (particion, red local, HSTS, contenido
//! mixto) y con tope por documento. El navegador no se adelanta a ningun origen por su cuenta.
//!
//! Como en Chrome, la `Content-Security-Policy` no los limita: no piden nada.

use super::{DocContext, broker};
use rsm_net::{Client, Preconnect, ResponseHead};
use rsm_protocol as p;
use rsm_url::Url;
use std::collections::HashSet;

/// Origenes distintos a los que un documento puede abrir conexion, y resolver.
const MAX_PRECONNECTS: usize = 8;
const MAX_DNS_PREFETCHES: usize = 16;

/// Lo ya preparado para el documento actual de una pagina. Al soltarlo (otro documento, o la pagina
/// se cierra) se corta lo que siga en curso.
#[derive(Default)]
pub(crate) struct Hints {
    connect: HashSet<String>,
    resolve: HashSet<String>,
    running: Vec<Preconnect>,
}

impl Hints {
    /// Prepara la conexion con el origen de `url` para el documento de `ctx`, si es nuevo y cabe.
    pub(crate) fn prepare(&mut self, client: &Client, ctx: &DocContext, url: &str, dns_only: bool) {
        let Ok(url) = Url::parse(url) else { return };
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        let origin = url.origin().serialize();
        let (set, max) = if dns_only { (&mut self.resolve, MAX_DNS_PREFETCHES) } else { (&mut self.connect, MAX_PRECONNECTS) };
        if set.len() >= max || !set.insert(origin.clone()) {
            return;
        }
        let Ok(request) = broker::build_request(
            ctx,
            &format!("{origin}/"),
            "GET",
            &[],
            None,
            p::Destination::Empty,
            p::RequestMode::NoCors,
            p::Credentials::Include,
            p::CacheMode::Default,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        ) else {
            return;
        };
        // No se espera: la peticion de verdad usara la conexion si ya esta.
        self.running.retain(|p| !p.is_done());
        self.running.push(client.preconnect(request, dns_only));
    }

    /// Lo que piden las cabeceras `Link` de la respuesta del documento, sin esperar a que el
    /// renderer lo lea.
    pub(crate) fn prepare_from_headers(&mut self, client: &Client, ctx: &DocContext, head: &ResponseHead) {
        for value in head.headers.get_all("link") {
            for (target, rel) in links(value) {
                let has = |w: &str| rel.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case(w));
                let dns_only = !has("preconnect");
                if (!dns_only || has("dns-prefetch"))
                    && let Ok(url) = ctx.url.join(target)
                {
                    self.prepare(client, ctx, url.as_str(), dns_only);
                }
            }
        }
    }
}

/// Destino y `rel` de cada valor de una cabecera `Link` (RFC 8288). Lo que no se entiende se salta.
fn links(mut value: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        loop {
            let (target, rest) = value.split_once('<')?.1.split_once('>')?;
            // Los parametros llegan hasta la coma que no va entre comillas.
            let mut quoted = false;
            let end = rest.find(|c| {
                quoted ^= c == '"';
                c == ',' && !quoted
            });
            let (params, next) = rest.split_at(end.unwrap_or(rest.len()));
            value = next;
            let rel = params.split(';').find_map(|param| {
                let (name, v) = param.split_once('=')?;
                name.trim().eq_ignore_ascii_case("rel").then(|| v.trim().trim_matches('"'))
            });
            if let Some(rel) = rel {
                return Some((target.trim(), rel));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn link_header_values() {
        let got: Vec<_> = super::links(r#"<https://a.test>; rel=preconnect, </x,y.css>; title="a, b"; rel="preload dns-prefetch",<b>,<c>; REL=next"#).collect();
        assert_eq!(got, [("https://a.test", "preconnect"), ("/x,y.css", "preload dns-prefetch"), ("c", "next")]);
        assert_eq!(super::links("basura; rel=preconnect").count(), 0);
        assert_eq!(super::links("<sin cierre; rel=preconnect").count(), 0);
    }
}
