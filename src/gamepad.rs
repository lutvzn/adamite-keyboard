//! The buttons and the left stick of game controllers. Compositors don't pass them on, so this reads them
//! from the kernel. logind lets the user of the active screen do that.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_ulong;
use std::fs::File;
use std::io::{Error, Read};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::rc::Rc;
use std::{env, fs};

use gtk::{gio, glib};

// From linux/input-event-codes.h.
const KEY: u16 = 1;
const AXIS: u16 = 3;
const A: u16 = 0x130;
const TRIGGER: u16 = 0x138;

/// A button, by its name on an Xbox controller. `keyboard.rs` and the program say what each one does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Up,
    Left,
    Down,
    Right,
    Lt,
    Rt,
    Lb,
    Rb,
    X,
    Y,
    A,
    B,
    View,
    Menu,
    /// None of them: one was let go.
    Released,
}

/// `struct input_event`: 16 bytes of time, then the type, the code and the value.
const EVENT: usize = 24;

/// What a controller has, and which of its triggers are down.
struct Pad {
    /// The axes of the left and right trigger. Some controllers have buttons for them instead.
    triggers: Option<[u16; 2]>,
    down: [bool; 2],
    /// Sony's controllers name these two by their place, and the others by the letter on them.
    swapped: bool,
    /// The lowest and highest value of the left stick, sideways and up and down.
    range: Option<[(i32, i32); 2]>,
    /// Where the left stick is, from -1 to 1, and the direction that counts as.
    stick: [f64; 2],
    tilt: Button,
}

impl Pad {
    /// Knows a controller by what the kernel says about it in /sys.
    fn new(keys: &str, axes: &str, vendor: &str) -> Option<Self> {
        let axis = |code| has(axes, code);
        has(keys, A).then(|| Self {
            triggers: match () {
                () if has(keys, TRIGGER) => None,
                // The gas and the brake, over Bluetooth. Then 2 and 5 are the right stick.
                () if axis(9) && axis(10) => Some([10, 9]),
                () if axis(2) && axis(5) && axis(3) => Some([2, 5]),
                () => None,
            },
            down: [false; 2],
            swapped: vendor.trim() == "054c",
            range: None,
            stick: [0.0; 2],
            tilt: Button::Released,
        })
    }

    /// The left stick as a D-pad. It has to go far to count, and stays that way until it's nearly back, or
    /// a shaky hand would move twice.
    fn tilt(&mut self, axis: usize, value: i32) -> Option<Button> {
        let (low, high) = self.range?[axis];
        let (low, high) = (f64::from(low), f64::from(high));
        self.stick[axis] = (2.0 * f64::from(value) - low - high) / (high - low);
        let [x, y] = self.stick;
        let far = match self.tilt {
            Button::Up => -y,
            Button::Left => -x,
            Button::Down => y,
            Button::Right => x,
            _ => 0.0,
        };
        if far > 0.4 {
            return None;
        }
        let new = match () {
            () if x.abs().max(y.abs()) < 0.6 => Button::Released,
            () if x.abs() > y.abs() && x < 0.0 => Button::Left,
            () if x.abs() > y.abs() => Button::Right,
            () if y < 0.0 => Button::Up,
            () => Button::Down,
        };
        let changed = new != self.tilt;
        self.tilt = new;
        changed.then_some(new)
    }

    fn press(&mut self, kind: u16, code: u16, value: i32) -> Option<Button> {
        if kind == AXIS
            && let Some(i) = self
                .triggers
                .and_then(|t| t.iter().position(|a| *a == code))
        {
            // Full is 255 for some and 1023 or more for others. It has to come back a bit before the next press.
            let down = value > if self.down[i] { 50 } else { 100 };
            let changed = down != self.down[i];
            self.down[i] = down;
            return changed.then_some(match (down, i) {
                (false, _) => Button::Released,
                (true, 0) => Button::Lt,
                (true, _) => Button::Rt,
            });
        }
        if is_stick(kind, code) {
            return self.tilt(code.into(), value);
        }
        Some(match (kind, code, value) {
            (AXIS, 0x11, -1) | (KEY, 0x220, 1) => Button::Up,
            (AXIS, 0x10, -1) | (KEY, 0x222, 1) => Button::Left,
            (AXIS, 0x11, 1) | (KEY, 0x221, 1) => Button::Down,
            (AXIS, 0x10, 1) | (KEY, 0x223, 1) => Button::Right,
            (KEY, TRIGGER, 1) => Button::Lt,
            (KEY, 0x139, 1) => Button::Rt,
            (KEY, 0x136, 1) => Button::Lb,
            (KEY, 0x137, 1) => Button::Rb,
            (KEY, 0x133 | 0x134, 1) if (code == 0x134) != self.swapped => Button::Y,
            (KEY, 0x133 | 0x134, 1) => Button::X,
            (KEY, 0x13a, 1) => Button::View,
            (KEY, 0x13b, 1) => Button::Menu,
            (KEY, A, 1) => Button::A,
            (KEY, 0x131, 1) => Button::B,
            (AXIS, 0x10 | 0x11, 0) | (KEY, _, 0) => Button::Released,
            _ => return None,
        })
    }
}

fn is_stick(kind: u16, code: u16) -> bool {
    kind == AXIS && code < 2
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: c_ulong, ...) -> i32;
}

/// Keeps what a controller does from every other program, until this one closes it or ends.
fn grab(device: &File) {
    // SAFETY: EVIOCGRAB takes a number, and the file is open.
    if unsafe { ioctl(device.as_raw_fd(), 0x4004_4590, 1) } < 0 {
        eprintln!(
            "other programs also see this controller: {}",
            Error::last_os_error()
        );
    }
}

/// The lowest and highest value of the left stick, which only the kernel knows. Every controller differs.
fn range(device: &File) -> Option<[(i32, i32); 2]> {
    let axis = |axis: c_ulong| {
        // `struct input_absinfo`: the value, the lowest, the highest, and three more.
        let mut info = [0_i32; 6];
        // SAFETY: EVIOCGABS writes these 24 bytes, and the file is open.
        let done = unsafe { ioctl(device.as_raw_fd(), 0x8018_4540 + axis, info.as_mut_ptr()) };
        (done >= 0 && info[1] < info[2]).then_some((info[1], info[2]))
    };
    Some([axis(0)?, axis(1)?])
}

/// Whether a list of codes from /sys has this one. It's in hexadecimal words of 64 bits, the last one first.
fn has(codes: &str, code: u16) -> bool {
    let word = codes.split_whitespace().rev().nth(usize::from(code / 64));
    word.and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (code % 64) & 1 == 1)
}

/// Whether the login screen is showing, and not a text login. The window itself doesn't know: without a
/// keyboard, it never counts as active.
pub fn on_screen() -> bool {
    let Ok(ours) = env::var("XDG_VTNR") else {
        return true;
    };
    let shown = fs::read_to_string("/sys/class/tty/tty0/active");
    shown.is_ok_and(|tty| tty.trim() == format!("tty{ours}"))
}

/// Calls `press` for every button, and whether it was really the stick, and `connected` when the first
/// controller comes or the last one goes. With `alone`, no other program gets anything from them meanwhile.
pub fn watch(
    alone: bool,
    press: impl Fn(Button, bool) + 'static,
    connected: impl Fn(bool) + 'static,
) {
    let open = Rc::new(RefCell::new(HashSet::new()));
    let count = Rc::new(Cell::new(0));
    let (press, connected) = (Rc::new(press), Rc::new(connected));
    let look = move || {
        for entry in fs::read_dir("/sys/class/input")
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name();
            if open.borrow().contains(&name) || !name.to_string_lossy().starts_with("event") {
                continue;
            }
            let read = |file| fs::read_to_string(entry.path().join("device").join(file));
            let (Ok(keys), Ok(axes)) = (read("capabilities/key"), read("capabilities/abs")) else {
                continue;
            };
            let vendor = read("id/vendor").unwrap_or_default();
            let Some(mut pad) = Pad::new(&keys, &axes, &vendor) else {
                continue;
            };
            open.borrow_mut().insert(name.clone());
            let path = Path::new("/dev/input").join(&name);
            let (open, count) = (open.clone(), count.clone());
            let (press, connected) = (press.clone(), connected.clone());
            glib::spawn_future_local(async move {
                let device = gio::spawn_blocking(move || {
                    let device = File::open(path).ok()?;
                    if alone {
                        grab(&device);
                    }
                    Some((range(&device), device))
                });
                // It isn't allowed yet if it was just connected. This runs again once it is.
                let Ok(Some((range, mut device))) = device.await else {
                    open.borrow_mut().remove(&name);
                    return;
                };
                count.set(count.get() + 1);
                connected(true);
                pad.range = range;
                let ready = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
                glib_unix::unix_fd_add_local(device.as_raw_fd(), ready, move |_, _| {
                    let mut events = [0; EVENT * 32];
                    let Ok(read @ 1..) = device.read(&mut events) else {
                        // It was unplugged.
                        press(Button::Released, false);
                        count.set(count.get() - 1);
                        connected(count.get() > 0);
                        open.borrow_mut().remove(&name);
                        return glib::ControlFlow::Break;
                    };
                    for e in events[..read].as_chunks::<EVENT>().0 {
                        let half = |i| u16::from_ne_bytes([e[i], e[i + 1]]);
                        let value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
                        if let Some(pressed) = pad.press(half(16), half(18), value)
                            && (pressed == Button::Released || on_screen())
                        {
                            press(pressed, is_stick(half(16), half(18)));
                        }
                    }
                    glib::ControlFlow::Continue
                });
            });
        }
    };
    look();
    // SELinux doesn't let this be told about new ones.
    glib::timeout_add_seconds_local(2, move || {
        look();
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::Button::{Down, Lb, Left, Lt, Menu, Rb, Released, Right, Rt, Up, View, X, Y};
    use super::*;

    fn pressed(mut pad: Pad, events: &[(u16, u16, i32)]) -> Vec<Button> {
        let pressed = events.iter().filter_map(|(k, c, v)| pad.press(*k, *c, *v));
        pressed.collect()
    }

    // As the kernel lists them for an Xbox 360 controller, which the ROG Ally's also says it is.
    const XBOX: (&str, &str) = ("7cdb000000000000 0 0 0 0", "3003f");

    #[test]
    fn every_button() {
        let pad = Pad::new(XBOX.0, XBOX.1, "045e\n").unwrap();
        let events = [
            (AXIS, 0x11, -1),
            (AXIS, 0x10, -1),
            (AXIS, 0x11, 1),
            (AXIS, 0x10, 1),
            (AXIS, 0x10, 0),
            (AXIS, 2, 255),
            (AXIS, 5, 255),
            (KEY, 0x136, 1),
            (KEY, 0x136, 0),
            (KEY, 0x137, 1),
            (KEY, 0x134, 1),
            (KEY, 0x133, 1),
            (KEY, 0x13a, 1),
            (KEY, 0x13b, 1),
            (KEY, A, 1),
            (KEY, A, 0),
            (KEY, 0x131, 1),
            // Pressing a stick does nothing, nor does moving one without knowing how far it goes.
            (AXIS, 0, 30000),
            (AXIS, 4, -30000),
            (KEY, 0x13d, 1),
        ];
        let expected = [
            Up,
            Left,
            Down,
            Right,
            Released,
            Lt,
            Rt,
            Lb,
            Released,
            Rb,
            Y,
            X,
            View,
            Menu,
            Button::A,
            Released,
            Button::B,
        ];
        assert_eq!(pressed(pad, &events), expected);
    }

    #[test]
    fn a_trigger_acts_once_per_pull() {
        let pad = || Pad::new(XBOX.0, XBOX.1, "045e").unwrap();
        let pull = [20, 90, 130, 255, 110, 90, 130, 30, 0, 140].map(|v| (AXIS, 2, v));
        assert_eq!(pressed(pad(), &pull), [Lt, Released, Lt]);
    }

    #[test]
    fn the_stick_is_a_pad() {
        let moves = [
            (0, 12000),  // not far enough
            (0, 30000),  // right
            (1, 31000),  // and a bit more down, but still right
            (0, 20000),  // shaking
            (0, 3000),   // now only down
            (1, 0),      // let go
            (1, -32768), // up
            (1, 100),
        ];
        let expected = [Right, Down, Released, Up, Released];
        // Xbox controllers, the same over Bluetooth, and Sony's.
        for (low, high) in [(-32768, 32767), (0, 65535), (0, 255)] {
            let mut pad = Pad::new(XBOX.0, XBOX.1, "045e").unwrap();
            pad.range = Some([(low, high); 2]);
            let scaled = |v: i32| f64::from(v + 32768) / 65535.0 * f64::from(high - low);
            let moves = moves.map(|(axis, v)| (AXIS, axis, low + scaled(v) as i32));
            assert_eq!(pressed(pad, &moves), expected, "{low} to {high}");
        }
    }

    #[test]
    fn other_controllers() {
        // Sony's has buttons for the triggers as well, and its square is where X is.
        let sony = Pad::new("7fdb000000000000 0 0 0 0", "3003f", "054c\n").unwrap();
        let events = [
            (AXIS, 2, 255),
            (KEY, TRIGGER, 1),
            (KEY, 0x133, 1),
            (KEY, 0x134, 1),
        ];
        assert_eq!(pressed(sony, &events), [Lt, Y, X]);
        // Over Bluetooth, 2 and 5 can be the right stick.
        let wireless = Pad::new("7cdb000000000000 0 0 0 0", "30627", "045e").unwrap();
        let events = [(AXIS, 2, 32768), (AXIS, 10, 1023), (AXIS, 9, 1023)];
        assert_eq!(pressed(wireless, &events), [Lt, Rt]);
        // A keyboard and a mouse.
        for keys in [
            "1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe",
            "ff0000 0 0 0 0",
        ] {
            assert!(Pad::new(keys, "0", "0001").is_none(), "{keys}");
        }
    }
}
