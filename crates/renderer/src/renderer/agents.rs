//! Los agentes: las paginas de este proceso cuyos documentos comparten el runtime de
//! JavaScript porque el navegador dice que son de la misma pestana, origen y aislamiento.
//!
//! El numero de agente lo pone el navegador y aqui solo se le cree a medias: un documento cuyo
//! origen o aislamiento no coincida con el del agente no entra, aunque lo traiga.
//!
//! El runtime lo guarda el grupo. Para atender cualquier cosa de una de sus paginas se le presta
//! a ella, y a las demas, su propio arbol y su vista, porque el codigo que corra puede leerlos y
//! cambiarlos; al devolverlos, cada una dice cuando hay que atender lo que le quedo pendiente.
//! Un agente de una sola pagina no tiene nada que prestar: su runtime sigue dentro de ella.

use super::Process;
use rsm_protocol::PageId;
use rsm_url::{Origin, Url};
use std::time::Instant;

pub(super) struct Group {
    /// El numero que puso el navegador.
    id: u64,
    origin: Origin,
    isolated: bool,
    members: Vec<PageId>,
    /// Desde que hay un segundo documento: el runtime comun.
    agent: Option<rsm_webapi::Agent>,
}

/// El agente del documento de una pagina. Se conserva mientras esta congelada fuera de el.
#[derive(Clone)]
pub(super) struct Membership {
    id: u64,
    origin: Origin,
    isolated: bool,
}

/// Lo que el navegador dijo del documento que una pagina va a cargar.
#[derive(Default)]
pub(super) struct Claim {
    /// (documento, agente, aislado).
    pub script: Option<(u64, u64, bool)>,
    /// (documento, origen) de un marco.
    pub frame: Option<(u64, String)>,
}

impl Process {
    /// Apunta el agente del documento `doc` de `url` que la pagina va a cargar, si lo tiene, y la
    /// mete en el.
    pub(super) fn join_agent(&mut self, page: PageId, doc: u64, url: &str) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        let claim = std::mem::take(&mut p.claim);
        let Some((_, id, isolated)) = claim.script.filter(|c| c.0 == doc && c.1 != 0) else { return };
        // El origen de un marco lo fija el navegador (puede ser opaco o el de quien lo
        // contiene); el de la pagina superior es el de su URL.
        let from = claim.frame.filter(|f| f.0 == doc).map_or_else(|| url.to_string(), |f| f.1);
        let Some(origin) = Url::parse(&from).ok().map(|u| u.origin()).filter(|o| !o.is_opaque()) else { return };
        p.member = Some(Membership { id, origin, isolated });
        self.enter_agent(page);
    }

    /// Mete la pagina en el agente apuntado para su documento, si coincide con el.
    pub(super) fn enter_agent(&mut self, page: PageId) {
        let Some(p) = self.pages.get_mut(&page) else { return };
        let Some(m) = p.member.clone().filter(|_| p.group.is_none()) else { return };
        let at = match self.agents.iter().position(|g| g.id == m.id) {
            Some(at) => {
                let g = &mut self.agents[at];
                if !g.origin.same_origin(&m.origin) || g.isolated != m.isolated {
                    p.ctx.warn_agent();
                    p.member = None;
                    return;
                }
                // El primero tenia su runtime para el solo: desde ahora es del grupo.
                if g.agent.is_none() {
                    let Some(&first) = g.members.first() else { return };
                    g.agent = self.pages.get_mut(&first).and_then(|f| f.engine.share(first));
                    if g.agent.is_none() {
                        // No ejecuta scripts: no hay nada que compartir con el.
                        g.members.clear();
                        if let Some(f) = self.pages.get_mut(&first) {
                            f.group = None;
                        }
                    }
                }
                at
            }
            None => {
                self.agents.push(Group { id: m.id, origin: m.origin, isolated: m.isolated, members: Vec::new(), agent: None });
                self.agents.len() - 1
            }
        };
        self.agents[at].members.push(page);
        if let Some(p) = self.pages.get_mut(&page) {
            p.group = Some(m.id);
        }
    }

    /// Saca la pagina de su agente; su documento ya no tiene que estar en el.
    pub(super) fn leave_agent(&mut self, page: PageId) {
        let Some(id) = self.pages.get_mut(&page).and_then(|p| p.group.take()) else { return };
        if let Some(at) = self.agents.iter().position(|g| g.id == id) {
            self.agents[at].members.retain(|m| *m != page);
            if self.agents[at].members.is_empty() {
                self.agents.swap_remove(at);
            }
        }
    }

    fn group_of(&self, page: PageId) -> Option<usize> {
        let id = self.pages.get(&page)?.group?;
        self.agents.iter().position(|g| g.id == id && g.agent.is_some())
    }

    /// Deja la pagina lista para atender algo suyo. Lo que se presta vuelve con
    /// [`Process::give_back`].
    pub(super) fn lend(&mut self, page: PageId) {
        // El motor va a correr: lo que copio pudo cambiar fuera.
        crate::jar::next_turn();
        let Some(at) = self.group_of(page) else { return };
        for other in self.agents[at].members.iter().filter(|m| **m != page) {
            if let Some(p) = self.pages.get_mut(other) {
                p.engine.lend_peer();
            }
        }
        if let Some(p) = self.pages.get_mut(&page) {
            p.engine.lend_agent(&mut self.agents[at].agent, page);
        }
    }

    pub(super) fn give_back(&mut self, page: PageId) {
        let Some(id) = self.pages.get(&page).and_then(|p| p.group) else { return };
        let Some(at) = self.agents.iter().position(|g| g.id == id) else { return };
        let Some(p) = self.pages.get_mut(&page) else { return };
        p.engine.return_agent(&mut self.agents[at].agent);
        let now = Instant::now();
        for other in self.agents[at].members.iter().filter(|m| **m != page) {
            if let Some(p) = self.pages.get_mut(other) {
                if let Some(at) = p.engine.return_peer(&mut p.ctx, now) {
                    p.next_tick = Some(p.next_tick.map_or(at, |t| t.min(at)));
                }
                Self::flush(&self.chan, &mut self.outbox, &mut p.ctx);
            }
        }
    }

    /// El documento de la pagina se va: si comparte el runtime, sus oyentes de salida corren
    /// dentro de su agente; despues deja de ser de el.
    pub(super) fn retire_from_agent(&mut self, page: PageId) {
        if self.group_of(page).is_none() {
            self.leave_agent(page);
            if let Some(p) = self.pages.get_mut(&page) {
                p.member = None;
            }
            return;
        }
        self.lend(page);
        if let Some(p) = self.pages.get_mut(&page)
            && !p.frozen
        {
            p.engine.unload_document(&mut p.ctx);
            Self::flush(&self.chan, &mut self.outbox, &mut p.ctx);
        }
        self.give_back(page);
        self.leave_agent(page);
        if let Some(p) = self.pages.get_mut(&page) {
            p.member = None;
        }
    }
}
