//! Lo que no pasa a la siguiente sesion: cookies y datos de los sitios con «borrar al cerrar».
//! Lo pide el navegador al cerrar la ultima ventana normal, al salir y al arrancar (por si la
//! sesion anterior no llego a hacerlo).

use super::{NetContext, Processes};

impl Processes {
    /// Borra del perfil de `net` lo de los sitios que se borran al cerrar, como Chrome: cookies,
    /// Client Hints, `localStorage`, IndexedDB, Cache Storage y service workers. Sus paginas recien
    /// cerradas ya no pueden volver a escribirlo. Permisos, ajustes e historial se quedan.
    pub fn clear_on_exit(&mut self, net: &NetContext) {
        if !net.client.cookies().clears_anything() {
            return;
        }
        let client = net.client.clone();
        let goes = move |origin: &str| rsm_url::Url::parse(origin).ok().is_some_and(|u| u.host_str().is_some_and(|h| client.cookies().clears_on_exit(h)));
        net.client.clear_on_exit();
        net.storage.clear_origins(&goes);
        self.closed.forget_origins(net.incognito, &goes);
        self.idb.clear(net.incognito, |_, origin, _| goes(origin));
        self.clear_service_workers(net.incognito, |_, origin| goes(origin));
        self.cache.clear(net.incognito, move |_, origin, _| goes(origin));
    }
}
