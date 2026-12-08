//! Translates host input into VIKit menu events and, while the menu is open,
//! replaces what the title reads with neutral pad and keyboard state.
//!
//! Inert unless `LARP_MENU=1` (or the legacy `VICTORY_MENU=1`): with the flag
//! unset this module returns before looking at a single key.

use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use larp_core::menu::{self, Input, Trigger};

use super::{A, B, DOWN, KeyState, LEFT, LEFT_SHOULDER, PadState, RIGHT, RIGHT_SHOULDER, UP, VIEW, Y};

/// Virtual keys the menu uses.
const VK_BACK: u8 = 0x08;
const VK_TAB: u8 = 0x09;
const VK_RETURN: u8 = 0x0D;
const VK_ESCAPE: u8 = 0x1B;
const VK_PRIOR: u8 = 0x21;
const VK_NEXT: u8 = 0x22;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;
const VK_F: u8 = 0x46;
const VK_CONTROL: u8 = 0x11;

const PAD_A: u32 = A;
const PAD_B: u32 = B;
const PAD_Y: u32 = Y;
const PAD_UP: u32 = UP;
const PAD_DOWN: u32 = DOWN;
const PAD_LEFT: u32 = LEFT;
const PAD_RIGHT: u32 = RIGHT;
const PAD_LB: u32 = LEFT_SHOULDER;
const PAD_RB: u32 = RIGHT_SHOULDER;
const PAD_VIEW: u32 = VIEW;

#[derive(Default)]
struct Previous {
    buttons: u32,
    keys: BTreeSet<u8>,
    open_condition: bool,
}

static PREVIOUS: LazyLock<Mutex<Previous>> = LazyLock::new(|| Mutex::new(Previous::default()));
static LAST_LOG: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

fn previous() -> MutexGuard<'static, Previous> {
    PREVIOUS.lock().unwrap_or_else(|e| e.into_inner())
}

fn pressed(prev: &BTreeSet<u8>, now: &BTreeSet<u8>, vk: u8) -> bool {
    now.contains(&vk) && !prev.contains(&vk)
}

/// The printable ASCII a virtual key types without modifiers. The host source
/// reports scan codes and virtual keys, not characters, so the menu derives
/// its search text here.
fn typed(vk: u8) -> Option<char> {
    match vk {
        0x30..=0x39 => Some(char::from(vk)),
        0x41..=0x5A => Some(char::from(vk + 32)),
        0x20 => Some(' '),
        _ => None,
    }
}

fn ctrl_down(keys: &BTreeSet<u8>) -> bool {
    if keys.contains(&VK_CONTROL) {
        return true;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL as WINDOWS_CONTROL};
        // SAFETY: a plain query.
        if unsafe { GetAsyncKeyState(i32::from(WINDOWS_CONTROL)) } < 0 {
            return true;
        }
    }
    false
}

fn pad_pressed(before: u32, now: u32, bit: u32) -> bool {
    now & bit != 0 && before & bit == 0
}

/// The open condition for one poll, and whether it is an alternative.
fn open_down(bindings: &menu::Bindings, keys: &BTreeSet<u8>, buttons: u32) -> bool {
    bindings.open.iter().any(|trigger| match trigger {
        Trigger::Key(list) => list.iter().any(|vk| keys.contains(vk)),
        Trigger::Pad(bits) => bits.iter().all(|bit| buttons & bit != 0),
    })
}

fn log_capture(open: bool) {
    let mut last = LAST_LOG.lock().unwrap_or_else(|e| e.into_inner());
    let due = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
    if !due {
        return;
    }
    *last = Some(Instant::now());
    if open {
        tracing::info!(
            open = true,
            pad = "neutral",
            keyboard = "neutral",
            "menu: input capture"
        );
    } else {
        tracing::info!(
            open = false,
            pad = "title",
            keyboard = "title",
            "menu: input capture"
        );
    }
}

/// Called once per input poll, after the host state was read and before it
/// becomes readings the title can see. Returns true when it neutralised the
/// source.
pub(crate) fn intercept(pads: &mut [Option<PadState>], keys: &mut Vec<KeyState>) -> bool {
    if !menu::enabled() {
        return false;
    }
    let mut prev = previous();
    let mut buttons = 0u32;
    for pad in pads.iter().flatten() {
        buttons |= pad.buttons;
    }
    let key_set: BTreeSet<u8> = keys.iter().map(|key| key.virtual_key).collect();
    let bindings = menu::bindings();

    let now_open = open_down(&bindings, &key_set, buttons);
    let toggled = now_open && !prev.open_condition;
    if toggled {
        menu::handle(Input::ToggleOpen);
    }
    prev.open_condition = now_open;
    log_capture(menu::capturing());

    // Menu keys, on their rising edge, while it is open. The poll that opens
    // or closes it is neutral too, so the open key never leaks to the title.
    let was_capturing = menu::capturing() || toggled;
    if was_capturing {
        let was = &prev.keys;
        let now = &key_set;
        let before = prev.buttons;
        let mut events = Vec::new();
        if pad_pressed(before, buttons, PAD_UP) || pressed(was, now, VK_UP) {
            events.push(Input::Up);
        }
        if pad_pressed(before, buttons, PAD_DOWN) || pressed(was, now, VK_DOWN) {
            events.push(Input::Down);
        }
        if pad_pressed(before, buttons, PAD_LEFT) || pressed(was, now, VK_LEFT) {
            events.push(Input::Left);
        }
        if pad_pressed(before, buttons, PAD_RIGHT) || pressed(was, now, VK_RIGHT) {
            events.push(Input::Right);
        }
        if pressed(was, now, VK_PRIOR) || pad_pressed(before, buttons, PAD_LB) {
            events.push(if pad_pressed(before, buttons, PAD_LB) {
                Input::PrevPage
            } else {
                Input::PageUp
            });
        }
        if pressed(was, now, VK_NEXT) || pad_pressed(before, buttons, PAD_RB) {
            events.push(if pad_pressed(before, buttons, PAD_RB) {
                Input::NextPage
            } else {
                Input::PageDown
            });
        }
        if pressed(was, now, VK_RETURN) || pad_pressed(before, buttons, PAD_A) {
            events.push(Input::Accept);
        }
        if pad_pressed(before, buttons, PAD_B) {
            events.push(Input::Back);
        }
        if pressed(was, now, VK_ESCAPE) {
            events.push(Input::Close);
        }
        if pressed(was, now, VK_BACK) {
            events.push(if menu::search_active() {
                Input::Backspace
            } else {
                Input::Back
            });
        }
        if ctrl_down(now) && pressed(was, now, VK_F) {
            events.push(Input::Search);
        }
        if pressed(was, now, VK_F) && !ctrl_down(now) && !menu::search_active() {
            events.push(Input::Favourite);
        }
        if pressed(was, now, VK_TAB) || pad_pressed(before, buttons, PAD_VIEW) {
            events.push(Input::FavouritesView);
        }
        if pad_pressed(before, buttons, PAD_Y) {
            events.push(Input::Favourite);
        }
        // Typed characters, only while search is taking text.
        if menu::search_active() {
            for key in keys.iter() {
                if !was.contains(&key.virtual_key) {
                    let c = char::from_u32(key.code_point)
                        .filter(|c| c.is_ascii_graphic() || *c == ' ')
                        .or_else(|| typed(key.virtual_key));
                    if let Some(c) = c {
                        events.push(Input::Char(c));
                    }
                }
            }
        }
        for event in events {
            menu::handle(event);
        }
    }
    prev.keys = key_set;
    prev.buttons = buttons;

    if was_capturing || menu::capturing() {
        for pad in pads.iter_mut() {
            if pad.is_some() {
                *pad = Some(PadState::default());
            }
        }
        keys.clear();
        true
    } else {
        log_capture(false);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());

    fn pad(buttons: u32) -> Option<PadState> {
        Some(PadState {
            buttons,
            ..Default::default()
        })
    }

    #[test]
    fn the_open_chord_needs_every_button() {
        let bindings = menu::parse_bindings("");
        let rb_left = BTreeSet::new();
        assert!(!open_down(&bindings, &rb_left, 0x800));
        assert!(open_down(&bindings, &rb_left, 0x800 | 0x100));
        assert!(!open_down(&bindings, &rb_left, 0x100));
    }

    #[test]
    fn a_key_opens_it_and_the_title_sees_neutral_state() {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: this test binary holds LOCK while changing the variable.
        unsafe { std::env::set_var("LARP_MENU", "1") };
        let mut pads = [pad(0x800 | 0x100), None, None, None];
        let mut keys = Vec::new();
        assert!(intercept(&mut pads, &mut keys));
        assert!(menu::capturing());
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert!(keys.is_empty());

        // B closes it, through the same neutral path for this poll.
        let mut pads = [pad(PAD_B), None, None, None];
        let mut keys = Vec::new();
        let _ = intercept(&mut pads, &mut keys);
        assert!(!menu::capturing());
        // SAFETY: as above.
        unsafe { std::env::remove_var("LARP_MENU") };
    }
}
