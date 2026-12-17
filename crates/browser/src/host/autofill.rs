//! Politica del autorrelleno frente al renderer.
//!
//! El renderer solo anuncia el campo con el foco y lo que se envia; nunca recibe credenciales
//! salvo en una orden de relleno que el navegador da tras un gesto del usuario en su propia
//! interfaz. Lo que se anuncia va con el origen que fijo el navegador al confirmar el documento.
//! Nada de esto vale en un documento sin origen, por HTTP (salvo loopback si la configuracion lo
//! permite, para las pruebas), ni en un marco de otro origen que la pestana.

use super::{PageEvent, Processes, USER_ACTIVATION};
use rsm_protocol::autofill::{AutofillField, FieldRole, SubmittedForm, valid_fill};
use rsm_protocol::{DocumentId, PageId, ToRenderer};
use rsm_url::{Origin, Url};

/// Origen en el que se pueden guardar y rellenar credenciales.
pub fn eligible_origin(origin: &Origin, loopback_http: bool) -> bool {
    match origin.scheme() {
        Some("https") => true,
        Some("http") => loopback_http && origin.is_potentially_trustworthy(),
        _ => false,
    }
}

impl Processes {
    /// Origen del documento actual de `page` si puede usar el autorrelleno: con origen propio,
    /// seguro y, si es un marco, del mismo origen que la pestana.
    fn autofill_origin(&self, page: PageId) -> Option<(Origin, Url)> {
        let p = self.pages.get(&page)?;
        let ctx = p.ctx.as_ref()?;
        if ctx.origin.is_opaque() || !eligible_origin(&ctx.origin, self.cfg.autofill_loopback_http) {
            return None;
        }
        let top = self.top_of(page);
        if top != page {
            let t = self.pages.get(&top)?.ctx.as_ref()?;
            if !t.origin.same_origin(&ctx.origin) {
                return None;
            }
        }
        Some((ctx.origin.clone(), ctx.url.clone()))
    }

    pub(super) fn on_autofill_focus(&mut self, page: PageId, doc: DocumentId, field: Option<AutofillField>, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        // Solo el campo de la pagina que tiene el teclado y tras una entrada reciente del usuario.
        let recent = |id: PageId| self.pages.get(&id).and_then(|p| p.last_input).is_some_and(|t| t.elapsed() < USER_ACTIVATION);
        let field = field.filter(|_| self.focus_page(top) == page && (recent(page) || recent(top)));
        let target = field.and_then(|f| Some((f, self.autofill_origin(page)?)));
        match target {
            Some((mut f, (origin, _))) => {
                (f.rect.x, f.rect.y) = self.to_top(page, f.rect.x, f.rect.y);
                out.push(PageEvent::AutofillFocus { page: top, frame: page, doc, field: Some(f), origin });
            }
            None => out.push(PageEvent::AutofillFocus { page: top, frame: page, doc, field: None, origin: Origin::new_opaque() }),
        }
    }

    pub(super) fn on_form_submitted(&mut self, page: PageId, form: SubmittedForm, out: &mut Vec<PageEvent>) {
        let Some((origin, url)) = self.autofill_origin(page) else { return };
        let top = self.top_of(page);
        let incognito = self.pages.get(&page).is_some_and(|p| p.net.incognito);
        out.push(PageEvent::FormSubmitted { page: top, origin, url, form, incognito });
    }

    /// Rellena el formulario del campo `field` del documento `doc` de `page`. Se niega si el
    /// documento ya no es ese, si su origen no es exactamente `origin` o si no admite el
    /// autorrelleno. Devuelve si la orden salio hacia el renderer.
    pub fn autofill_fill(&mut self, page: PageId, doc: DocumentId, field: u32, origin: &Origin, values: Vec<(FieldRole, String)>) -> bool {
        let Some(p) = self.pages.get(&page) else { return false };
        if p.doc != doc || !valid_fill(&values) {
            return false;
        }
        let Some((own, _)) = self.autofill_origin(page) else { return false };
        if !own.same_origin(origin) {
            return false;
        }
        let host = p.host;
        self.send(host, ToRenderer::AutofillFill { page, doc, field, values })
    }
}

#[cfg(test)]
mod tests {
    use super::eligible_origin;
    use rsm_url::Url;

    #[test]
    fn only_secure_origins() {
        let o = |u: &str| Url::parse(u).unwrap().origin();
        assert!(eligible_origin(&o("https://example.org/"), false));
        assert!(!eligible_origin(&o("http://example.org/"), false));
        assert!(!eligible_origin(&o("http://example.org/"), true));
        assert!(!eligible_origin(&o("http://127.0.0.1:8080/"), false));
        assert!(eligible_origin(&o("http://127.0.0.1:8080/"), true));
        assert!(!eligible_origin(&o("data:text/html,x"), true));
        assert!(!eligible_origin(&o("file:///C:/x.html"), true));
    }
}
