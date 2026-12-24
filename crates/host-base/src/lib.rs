//! Lo comun a la parte del navegador que lanza y atiende otros procesos: `rsm-host` y, por debajo
//! de el, los lados del navegador de la GPU y de los medios. Esperar su arranque ([`startup`]),
//! darlos por colgados ([`hang`]), mandar a un renderer ([`send`]) y la cola hacia el hilo de
//! interfaz ([`inbox`]).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod hang;
pub mod inbox;
pub mod send;
pub mod startup;
