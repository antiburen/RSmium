//! La respuesta a quien lee `document.cookie`, y el aviso de que lo contestado ya puede ser otra
//! cosa. El renderer guarda lo que se le dice y no vuelve a preguntar hasta que se le avise: el
//! aviso se encola con el almacen de cookies aun tomado, asi que llega antes que nada de lo que
//! venga despues de ese cambio.

use super::storage_access::script_cookies;
use crate::delivery;
use crate::host::Processes;
use rsm_net::Client;
use rsm_protocol::{PageId, RequestId, ToRenderer};
use rsm_sys::ipc::AsyncChannel;
use rsm_url::Url;
use std::sync::Arc;

/// Lo que un renderer tiene apuntado en las cookies de su perfil; se quita al irse.
#[derive(Default)]
pub(crate) struct Watching(Option<(Client, u64)>);

impl Watching {
    /// El renderer `host` se entera del siguiente cambio de lo que ve un documento de `url`. Cada
    /// vez vale para un aviso, asi que no recibe mas avisos que lecturas pide.
    fn watch(&mut self, client: &Client, host: u32, url: &Url, chan: &Arc<AsyncChannel>) {
        let who = u64::from(host);
        // Sin sujetar el canal: quien lo cierra es el navegador.
        let chan = Arc::downgrade(chan);
        let tell = move || {
            if let Some(chan) = chan.upgrade() {
                let _ = delivery::post(&chan, &ToRenderer::CookiesChanged {});
            }
        };
        client.cookies().watch(url, who, Box::new(tell));
        self.0.get_or_insert_with(|| (client.clone(), who));
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        if let Some((client, who)) = self.0.take() {
            client.cookies().unwatch(who);
        }
    }
}

impl Processes {
    /// Contesta lo que el documento de `page` ve en `document.cookie`. Siempre hay respuesta, que
    /// su renderer la espera parado: vacia si la pagina o el documento ya no estan (`current`).
    pub(crate) fn send_cookies(&mut self, host: u32, page: PageId, request: RequestId, current: bool) {
        let cross = current && self.cross_site(page);
        let (mut cookies, mut until) = (None, None);
        if let Some(p) = self.pages.get(&page).filter(|p| current && !p.data_blocked)
            && let Some(c) = p.ctx.as_ref()
            && let Some(url) = c.network_url()
            && let Some(h) = self.hosts.get_mut(&host)
        {
            // Antes de leer: lo que cambie despues se avisa.
            h.watching.watch(&p.net.client, host, &url, &h.chan);
            (cookies, until) = p.net.client.cookies().cookie_header_until(&script_cookies(p, c, &url, cross));
        }
        // El reloj de las caducidades va en segundos enteros: se cuenta uno de menos.
        let fresh_for = until.map_or(u32::MAX, |t| u32::try_from((t - rsm_net::time::now() - 1).max(0)).unwrap_or(u32::MAX));
        let _ = self.send(host, ToRenderer::CookieReply { page, request, cookies: cookies.unwrap_or_default(), fresh_for });
    }
}
