//! `xinput1_4.dll`.

use super::{Pad, Pads, SLOTS};
use crate::w32::dll_api;

#[repr(C)]
#[derive(Default)]
struct Gamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
}

#[repr(C)]
#[derive(Default)]
struct State {
    packet: u32,
    gamepad: Gamepad,
}

#[repr(C)]
struct Vibration {
    left_motor: u16,
    right_motor: u16,
}

dll_api! { struct Dll from "xinput1_4.dll" {
    fn XInputGetState(user: u32, state: *mut State) -> u32;
    fn XInputSetState(user: u32, vibration: *mut Vibration) -> u32;
}}

#[derive(Debug)]
pub(super) struct XInput;

impl XInput {
    pub(super) fn load() -> Option<XInput> {
        Dll::get().ok().map(|_| XInput)
    }
}

impl Pads for XInput {
    fn read(&self, slot: usize) -> Option<Pad> {
        let api = Dll::get().ok()?;
        let user = u32::try_from(slot).ok().filter(|&u| (u as usize) < SLOTS)?;
        let mut state = State::default();
        // SAFETY: `state` es un XINPUT_STATE escribible.
        (unsafe { (api.XInputGetState)(user, &mut state) } == 0).then(|| {
            let g = state.gamepad;
            Pad {
                buttons: g.buttons,
                left_trigger: g.left_trigger,
                right_trigger: g.right_trigger,
                left_x: g.left_x,
                left_y: g.left_y,
                right_x: g.right_x,
                right_y: g.right_y,
            }
        })
    }

    fn rumble(&self, slot: usize, strong: u16, weak: u16) {
        let Ok(api) = Dll::get() else { return };
        let Some(user) = u32::try_from(slot).ok().filter(|&u| (u as usize) < SLOTS) else { return };
        let mut vibration = Vibration { left_motor: strong, right_motor: weak };
        // SAFETY: `vibration` es un XINPUT_VIBRATION.
        unsafe { (api.XInputSetState)(user, &mut vibration) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_matches_xinput() {
        assert_eq!((std::mem::size_of::<Gamepad>(), std::mem::size_of::<State>(), std::mem::size_of::<Vibration>()), (12, 16, 4));
    }
}
