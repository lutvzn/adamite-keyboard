//! Types into whatever window has the focus, as a keyboard of its own with its own layout. So it doesn't
//! matter which layout the real keyboard has.

use std::collections::HashMap;
use std::error::Error;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::AsFd;
use std::time::Instant;

use adamite_keyboard::keyboard;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat};
use wayland_client::{Connection, EventQueue, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1 as Manager,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1 as Virtual,
};

/// The keys of a US keyboard, by their numbers in linux/input-event-codes.h, without and with shift. Some
/// programs go by the number instead of the letter, so these have to be the real ones.
const US: [(u32, &str, &str); 7] = [
    (41, "`", "~"),
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'", "ASDFGHJKL:\""),
    (43, "\\", "|"),
    (44, "zxcvbnm,./", "ZXCVBNM<>?"),
    (57, " ", " "),
];
pub const BACKSPACE: u32 = 14;
pub const ENTER: u32 = 28;
/// Shift, and AltGr for everything that isn't on a US keyboard.
const SHIFT: u32 = 1 << 0;
const ALT_GR: u32 = 1 << 7;

/// Which key to press for a character, and what to hold meanwhile.
type Keys = HashMap<char, (u32, u32)>;

/// The layout in the format of XKB, and how to type with it.
fn layout() -> (String, Keys) {
    let mut keys = Keys::new();
    let mut others: Vec<char> = keyboard::characters().filter(|c| !c.is_ascii()).collect();
    others.sort_unstable();
    others.dedup();
    let mut others = others.into_iter();
    let (mut codes, mut symbols) = (String::new(), String::new());
    for (first, plain, shifted) in US {
        for (code, (plain, shifted)) in (first..).zip(plain.chars().zip(shifted.chars())) {
            let mut key = vec![(plain, 0), (shifted, SHIFT)];
            key.extend(others.by_ref().take(2).zip([ALT_GR, ALT_GR | SHIFT]));
            let names: Vec<_> = key
                .iter()
                .map(|(c, _)| format!("U{:04X}", u32::from(*c)))
                .collect();
            let levels = if key.len() > 2 {
                "FOUR_LEVEL"
            } else {
                "TWO_LEVEL"
            };
            // XKB counts from 8.
            let _ = writeln!(codes, "<K{code}> = {};", code + 8);
            let _ = writeln!(
                symbols,
                "key <K{code}> {{ type = \"{levels}\", [ {} ] }};",
                names.join(", ")
            );
            for (c, held) in key {
                keys.entry(c).or_insert((code, held));
            }
        }
    }
    let layout = format!(
        "xkb_keymap {{
xkb_keycodes {{ minimum = 8; maximum = 255;
{codes}<BKSP> = 22; <RTRN> = 36; <LFSH> = 50; <RALT> = 108; }};
xkb_types {{ include \"complete\" }};
xkb_compat {{ include \"complete\" }};
xkb_symbols {{
{symbols}key <BKSP> {{ [ BackSpace ] }};
key <RTRN> {{ [ Return ] }};
key <LFSH> {{ [ Shift_L ] }};
key <RALT> {{ type = \"ONE_LEVEL\", [ ISO_Level3_Shift ] }};
modifier_map Shift {{ <LFSH> }};
modifier_map Mod5 {{ <RALT> }}; }};
}};\n"
    );
    (layout, keys)
}

struct Nothing;

impl wayland_client::Dispatch<WlRegistry, GlobalListContents> for Nothing {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Nothing: ignore WlSeat);
delegate_noop!(Nothing: Manager);
delegate_noop!(Nothing: Virtual);

pub struct Typist {
    queue: EventQueue<Nothing>,
    keyboard: Virtual,
    keys: Keys,
    start: Instant,
}

impl Typist {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Nothing>(&connection)?;
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
        let manager: Manager = globals.bind(&handle, 1..=1, ())?;
        let keyboard = manager.create_virtual_keyboard(&seat, &handle, ());
        let (layout, keys) = layout();
        // The compositor reads it from a file without a name, with a zero at the end.
        let mut file = File::from(memfd()?);
        file.write_all(layout.as_bytes())?;
        file.write_all(&[0])?;
        // 1 is the format of XKB.
        keyboard.keymap(1, file.as_fd(), u32::try_from(layout.len() + 1)?);
        queue.roundtrip(&mut Nothing)?;
        Ok(Self {
            queue,
            keyboard,
            keys,
            start: Instant::now(),
        })
    }

    pub fn char(&mut self, c: char) {
        if let Some(&(key, held)) = self.keys.get(&c) {
            self.press(key, held);
        }
    }

    /// Presses a key and lets it go, while holding some of `SHIFT` and `ALT_GR`.
    pub fn press(&mut self, key: u32, held: u32) {
        let now = self.start.elapsed().as_millis() as u32;
        self.keyboard.modifiers(held, 0, 0, 0);
        self.keyboard.key(now, key, 1);
        self.keyboard.key(now, key, 0);
        self.keyboard.modifiers(0, 0, 0, 0);
        // Sends it, and reads what the compositor had to say.
        if let Err(e) = self.queue.roundtrip(&mut Nothing) {
            eprintln!("can't type: {e}");
            std::process::exit(1);
        }
    }
}

fn memfd() -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{FromRawFd, OwnedFd};
    unsafe extern "C" {
        fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> i32;
    }
    // SAFETY: the name ends with a zero, and 1 closes the file in programs that this one starts.
    let file = unsafe { memfd_create(c"layout".as_ptr(), 1) };
    if file < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: it's open, and nothing else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(file) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_a_key_for_every_character() {
        let (layout, keys) = layout();
        for c in keyboard::characters().chain(' '..='~') {
            let (code, _) = keys.get(&c).unwrap_or_else(|| panic!("{c} is missing"));
            assert!(layout.contains(&format!("<K{code}>")), "{c}");
        }
        assert_eq!(keys[&'q'], (16, 0));
        assert_eq!(keys[&'?'], (53, SHIFT));
        // No two characters may share a key and what's held with it. A space is the same with shift.
        let mut places: Vec<_> = keys.values().collect();
        places.sort_unstable();
        places.dedup();
        assert_eq!(places.len(), keys.len());
        // For the test with xkbcli in test.sh.
        if let Some(file) = std::env::var_os("LAYOUT") {
            std::fs::write(file, layout).unwrap();
        }
    }
}
