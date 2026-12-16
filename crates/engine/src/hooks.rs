//! Puntos de enganche para los scripts. Los implementara el puente con `rsm-webapi`; sin el,
//! la pagina se comporta como con JavaScript desactivado.
//!
//! Correspondencia prevista con `rsm_webapi::Window`:
//! - [`Scripting::parser_script`]: `parser_script`, `blocking_script_ready`, `run_blocking_script`.
//! - [`Scripting::dispatch`]: `dispatch_event`, antes de la accion por defecto.
//! - [`Scripting::run`] y [`Scripting::next_wakeup`]: `run_tasks`, `run_animation_frame`, `next_wakeup`.
//! - [`Scripting::stage`]: `finish_parsing`, `fire_load`, `set_hidden`, `unload`.
//! - [`Scripting::take_mutations`]: los avisos de mutacion de su trait `Host`, en orden.
//!
//! La geometria, los estilos y el desplazamiento que pide ese `Host` los responde
//! [`crate::view::View`] sin necesitar mas que el documento.

use rsm_dom::{Document, NodeId};
use std::time::Instant;

/// Evento que se ofrece a los scripts antes de la accion por defecto.
#[derive(Clone, Debug, PartialEq)]
pub enum DomEvent {
    /// `mousedown`, `mouseup`, `click`, `dblclick`, `auxclick` o `contextmenu`, en px CSS.
    Mouse { kind: &'static str, x: f32, y: f32, button: u8, clicks: u8 },
    /// `wheel`, con el desplazamiento en px CSS.
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    /// `keydown` o `keyup`.
    Key { kind: &'static str, key: crate::host::Key, mods: crate::host::Modifiers },
    /// `beforeinput` con el texto que se va a insertar.
    BeforeInput(String),
    /// Eventos sin datos: `input`, `change`, `submit`, `reset`, `focus`, `blur`, `scroll`,
    /// `load`, `error`, `transitionend`, `animationend`...
    Simple(&'static str),
}

/// Que debe hacer el parser tras un `<script>`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScriptOutcome {
    /// Ejecutado, aplazado o descartado: el analisis sigue.
    Continue,
    /// El analisis se detiene hasta que [`Scripting::blocked`] deje de ser cierto.
    Block,
}

/// Momentos de la vida del documento.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    /// El arbol esta completo (`DOMContentLoaded`).
    Parsed,
    /// Han terminado los recursos (`load`).
    Loaded,
    Hidden,
    Visible,
    Unload,
}

/// Cambio del DOM hecho por un script, ya aplicado.
#[derive(Clone, Debug, PartialEq)]
pub enum Mutation {
    Inserted(NodeId),
    Removed { parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId> },
    Attribute { node: NodeId, name: String, old: Option<String> },
    /// Cambio el texto de un hijo de `parent`.
    Text { parent: NodeId },
}

pub trait Scripting {
    fn parser_script(&mut self, doc: &mut Document, node: NodeId) -> ScriptOutcome;
    fn blocked(&self) -> bool {
        false
    }
    /// `false` si se cancelo la accion por defecto.
    fn dispatch(&mut self, doc: &mut Document, target: NodeId, event: &DomEvent) -> bool;
    fn stage(&mut self, _doc: &mut Document, _stage: Stage) {}
    /// Temporizadores, tareas y `requestAnimationFrame`.
    fn run(&mut self, _doc: &mut Document, _now: Instant) {}
    fn next_wakeup(&self) -> Option<Instant> {
        None
    }
    fn take_mutations(&mut self) -> Vec<Mutation> {
        Vec::new()
    }
}
