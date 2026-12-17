//! The touch keyboard. It only says what was pressed: the program that shows it does the typing.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, gsk};

use crate::gamepad::Button;

#[derive(Clone, Copy)]
pub enum Press {
    Char(char),
    /// Another letter instead of the one just typed, chosen by holding its key.
    Swap(char, char),
    Backspace,
    Enter,
}

/// The names of the two children of the stack that `new` returns.
pub const LETTERS_VIEW: &str = "letters";
pub const PIN_VIEW: &str = "pin";
/// The style class that shows the buttons of a game controller on the keys.
pub const GAMEPAD: &str = "gamepad";
/// The style sheet. It needs `--accent-bg-color` and `--accent-fg-color`.
pub const STYLE: &str = include_str!("keyboard.css");

const LETTERS: usize = 0;
const SYMBOLS: usize = 1;
/// Every page without and with shift, in rows of 10, 9 and 9 keys. The last two are beside the space bar.
const PAGES: [[[&str; 3]; 2]; 2] = [
    [
        ["qwertyuiop", "asdfghjkl", "zxcvbnm,."],
        ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM!?"],
    ],
    [
        ["1234567890", "@#$%&-+()", "*\"':;!?/_"],
        ["~`|\\^=<>€£", "[]{},.§°¬", "«»¡¿¢¥±×÷"],
    ],
];
/// Letters that show others when held.
const HELD: [&str; 9] = [
    "aáàâãäåæ",
    "cç",
    "eéèêë",
    "iíìîï",
    "nñ",
    "oóòôõöøœ",
    "sß",
    "uúùûü",
    "yýÿ",
];
/// Where a game controller starts on the letters: at the g. A place is a column and a row.
const START: (i32, i32) = (9, 1);
/// The width of one choice above a held key.
const CHOICE: i32 = 48;

// Drawn here, because the icon theme has no keys like these. On a grid of 24 by 24.
const SHIFT: &str = "M12 4 L20 12 H16 V18 H8 V12 H4 Z";
const CAPS: &str = "M12 4 L20 12 H16 V18 H8 V12 H4 Z M8 22 H16";
const BACKSPACE: &str = "M9 5 H21 V19 H9 L3 12 Z M12 9 L17 15 M17 9 L12 15";
const ENTER: &str = "M20 6 V13 H5 M9 9 L5 13 L9 17";
/// The pad of a game controller, with an arrow at the top.
const CROSS: &str = "M10 9 H14 V13 H18 V17 H14 V21 H10 V17 H6 V13 H10 Z M9 5 L12 2 L15 5 Z";
/// The button with two windows.
const VIEW: &str = "M4 5 H14 V13 H4 Z M10 16 V19 H20 V11 H17";
/// The button with three lines.
const MENU: &str = "M5 7 H19 M5 12 H19 M5 17 H19";
const CLOSE: &str = "M6 9 L12 15 L18 9";

/// Every character that it can type, some more than once.
pub fn characters() -> impl Iterator<Item = char> {
    let pages = PAGES.iter().flatten().flatten().flat_map(|row| row.chars());
    let held = HELD
        .iter()
        .flat_map(|h| h.chars().next())
        .flat_map(|c| held(c).into_iter().chain(held(c.to_ascii_uppercase())));
    pages.chain(held).chain([' '])
}

/// How high the keyboard is on a screen this high. It's as wide as the screen, so this keeps the shape of its
/// keys: four rows of 48 pixels, and a margin, on a 7-inch screen.
pub fn height(screen: i32) -> i32 {
    screen * 200 / 540
}

/// The style class with the text size for a screen this high. It goes on the stack, or on anything around it.
pub fn size(screen: i32) -> &'static [&'static str] {
    match screen {
        ..700 => &[],
        700..1800 => &["medium"],
        _ => &["large"],
    }
}

/// Adds a key that closes the keyboard, in the empty half key after the l.
pub fn add_close(keys: &gtk::Stack, close: impl Fn() + 'static) {
    let Some(grid) = keys.child_by_name(LETTERS_VIEW).and_downcast::<gtk::Grid>() else {
        return;
    };
    let button = key(&icon(CLOSE, 0.0), false, move |_| close());
    button.set_css_classes(&["key", "dark", "close"]);
    button.update_property(&[gtk::accessible::Property::Label("Close the keyboard")]);
    grid.attach(&button, 19, 1, 1, 1);
    add_badge(&button, Button::B);
}

/// The letter itself and what holding it offers, or nothing.
fn held(letter: char) -> Vec<char> {
    let lower = letter.to_ascii_lowercase();
    let Some(all) = HELD.iter().find(|h| h.starts_with(lower)) else {
        return Vec::new();
    };
    let upper = |c: char| match c {
        // Would become SS.
        'ß' => 'ẞ',
        _ => c.to_uppercase().next().unwrap_or(c),
    };
    all.chars()
        .map(|c| if lower == letter { c } else { upper(c) })
        .collect()
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Shift {
    #[default]
    Off,
    /// For one character.
    Once,
    Locked,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct State {
    page: usize,
    shift: Shift,
}

impl State {
    fn char(self, row: usize, i: usize) -> char {
        let shifted = usize::from(self.shift != Shift::Off);
        let mut keys = PAGES[self.page][shifted][row].chars();
        keys.nth(i).unwrap_or(' ')
    }

    fn typed(mut self) -> Self {
        if self.shift == Shift::Once {
            self.shift = Shift::Off;
        }
        self
    }

    /// Pressing it twice quickly locks it. The symbols always lock, since shift is their second page.
    fn shift(mut self, twice: bool) -> Self {
        self.shift = match self.shift {
            Shift::Off if self.page == SYMBOLS => Shift::Locked,
            Shift::Off => Shift::Once,
            Shift::Once if twice => Shift::Locked,
            _ => Shift::Off,
        };
        self
    }

    /// Opens the symbols, or goes back to the letters.
    fn page(self) -> Self {
        Self {
            page: if self.page == SYMBOLS {
                LETTERS
            } else {
                SYMBOLS
            },
            shift: Shift::Off,
        }
    }
}

struct Keyboard {
    state: Cell<State>,
    /// The letters and symbols.
    grid: gtk::Grid,
    /// Where a game controller is on them.
    cursor: Cell<(i32, i32)>,
    /// The keys that change with the page, with their row and their place in it.
    chars: RefCell<Vec<(gtk::Label, usize, usize)>>,
    shift: OnceCell<gtk::Button>,
    /// On the key that opens the symbols.
    page: gtk::Label,
    send: Box<dyn Fn(Press)>,
}

/// The next place from a key that starts at `left` and is `width` wide. Goes around at the edges.
fn step((x, row): (i32, i32), left: i32, width: i32, to: Button) -> (i32, i32) {
    let row = match to {
        Button::Up => (row + 3) % 4,
        Button::Down => (row + 1) % 4,
        _ => row,
    };
    // The second row is half a key shorter at both ends.
    let (first, last) = if row == 1 { (1, 18) } else { (0, 19) };
    let x = match to {
        Button::Left if left == first => last,
        Button::Left => left - 1,
        Button::Right if left + width > last => first,
        Button::Right => left + width,
        _ => x.clamp(first, last),
    };
    (x, row)
}

impl Keyboard {
    fn select(&self, place: (i32, i32)) {
        let at = |(x, row)| self.grid.child_at(x, row);
        if let Some(old) = at(self.cursor.replace(place)) {
            old.remove_css_class("cursor");
        }
        if let Some(new) = at(place) {
            new.add_css_class("cursor");
        }
    }

    fn set(&self, state: State) {
        if self.state.replace(state) != state {
            self.refresh();
        }
    }

    fn refresh(&self) {
        let state = self.state.get();
        for (label, row, i) in &*self.chars.borrow() {
            label.set_text(state.char(*row, *i).encode_utf8(&mut [0; 4]));
        }
        self.page
            .set_text(if state.page == SYMBOLS { "abc" } else { "?123" });
        if let Some(button) = self.shift.get() {
            let caps = state.shift == Shift::Locked && state.page != SYMBOLS;
            button.set_child(Some(&icon(if caps { CAPS } else { SHIFT }, 0.0)));
            add_badge(button, Button::Lt);
            if state.shift == Shift::Off {
                button.remove_css_class("on");
            } else {
                button.add_css_class("on");
            }
        }
    }
}

/// Builds the keyboard, which calls `send` for every press. It's either the whole keyboard or the PIN pad,
/// and stays that way until the program ends. Never save which: it would tell that a password is a number.
/// The function takes the buttons of a game controller.
pub fn new(send: impl Fn(Press) + 'static) -> (gtk::Stack, impl Fn(Button)) {
    // Two columns for each letter, so that a row can start half a key later.
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .row_homogeneous(true)
        .css_classes(["keyboard"])
        .build();
    let keyboard = Rc::new(Keyboard {
        state: Cell::default(),
        grid: grid.clone(),
        cursor: Cell::new(START),
        chars: RefCell::default(),
        shift: OnceCell::new(),
        page: gtk::Label::default(),
        send: Box::new(send),
    });

    for (row, start, count) in [(0, 0, 10), (1, 1, 9), (2, 3, 9)] {
        for i in 0..count {
            let label = gtk::Label::new(None);
            let typed = Rc::new(Cell::new(' '));
            let button = key(
                &label,
                false,
                glib::clone!(
                    #[strong]
                    keyboard,
                    #[strong]
                    typed,
                    move |_| {
                        let state = keyboard.state.get();
                        typed.set(state.char(row, i));
                        (keyboard.send)(Press::Char(typed.get()));
                        keyboard.set(state.typed());
                    }
                ),
            );
            hold(&keyboard, &button, typed, i < 5);
            let (column, line) = match (row, i) {
                (2, 7) => (3, 3),
                (2, 8) => (15, 3),
                _ => (start + 2 * i as i32, row as i32),
            };
            grid.attach(&button, column, line, 2, 1);
            keyboard.chars.borrow_mut().push((label, row, i));
        }
    }

    let backspace = backspace(&keyboard);
    let enter = enter(&keyboard);
    let space = action(&keyboard, &gtk::Label::new(None), "Space", Press::Char(' '));
    grid.attach(&backspace, 17, 2, 3, 1);
    grid.attach(&enter, 17, 3, 3, 1);
    grid.attach(&space, 5, 3, 10, 1);
    let shift = key(
        &icon(SHIFT, 0.0),
        false,
        glib::clone!(
            #[strong]
            keyboard,
            move |presses| {
                let state = keyboard.state.get();
                keyboard.set(state.shift(presses == 2));
            }
        ),
    );
    shift.add_css_class("dark");
    shift.update_property(&[gtk::accessible::Property::Label("Shift")]);
    grid.attach(&shift, 0, 2, 3, 1);
    let _ = keyboard.shift.set(shift.clone());
    let symbols = key(
        &keyboard.page,
        false,
        glib::clone!(
            #[strong]
            keyboard,
            move |_| keyboard.set(keyboard.state.get().page())
        ),
    );
    symbols.add_css_class("dark");
    grid.attach(&symbols, 0, 3, 3, 1);
    keyboard.refresh();
    keyboard.select(START);
    for (key, button) in [
        (&backspace, Button::X),
        (&space, Button::Y),
        (&symbols, Button::Lb),
        (&enter, Button::Rt),
    ] {
        add_badge(key, button);
    }

    let (pad, digits) = pin_pad(&keyboard);
    let stack = gtk::Stack::new();
    stack.add_named(&grid, Some(LETTERS_VIEW));
    stack.add_named(&pad, Some(PIN_VIEW));

    let held: RefCell<Option<glib::SourceId>> = RefCell::default();
    let controller = glib::clone!(
        #[weak]
        stack,
        move |button| {
            if let Some(timer) = held.take() {
                timer.remove();
            }
            if stack.visible_child_name().as_deref() == Some(PIN_VIEW) {
                if let Some((_, key)) = digits.iter().find(|(b, _)| *b == button) {
                    key.emit_activate();
                }
                return;
            }
            let (x, row) = keyboard.cursor.get();
            let here = keyboard.grid.child_at(x, row).and_downcast::<gtk::Button>();
            match button {
                Button::Up | Button::Left | Button::Down | Button::Right => {
                    let go = glib::clone!(
                        #[strong]
                        keyboard,
                        move || {
                            let (x, row) = keyboard.cursor.get();
                            if let Some(key) = keyboard.grid.child_at(x, row) {
                                let (left, _, width, _) = keyboard.grid.query_child(&key);
                                keyboard.select(step((x, row), left, width, button));
                            }
                        }
                    );
                    go();
                    held.replace(Some(again(110, go)));
                }
                Button::X => {
                    backspace.emit_activate();
                    let key = backspace.clone();
                    held.replace(Some(again(60, move || key.emit_activate())));
                }
                Button::A => here.iter().for_each(|key| key.emit_activate()),
                Button::Y => space.emit_activate(),
                Button::Lt => shift.emit_activate(),
                Button::Lb => symbols.emit_activate(),
                Button::Rt => enter.emit_activate(),
                _ => {}
            }
        }
    );
    (stack, controller)
}

/// Only numbers, in the order of a phone, and which button of a game controller presses which key. The
/// digits have the same ones as in Windows.
fn pin_pad(keyboard: &Rc<Keyboard>) -> (gtk::Grid, Vec<(Button, gtk::Button)>) {
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .row_homogeneous(true)
        .css_classes(["keyboard", "pin"])
        .build();
    let mut keys = Vec::new();
    let buttons = [
        Button::Up,
        Button::Left,
        Button::Down,
        Button::Right,
        Button::Lt,
        Button::Rt,
        Button::Lb,
        Button::Rb,
        Button::Y,
        Button::X,
    ];
    for (i, (digit, button)) in "1234567890".chars().zip(buttons).enumerate() {
        let name = digit.to_string();
        let label = gtk::Label::new(Some(&name));
        let key = action(keyboard, &label, &name, Press::Char(digit));
        let (i, width) = if digit == '0' { (9, 3) } else { (i as i32, 1) };
        grid.attach(&key, i % 3, i / 3, width, 1);
        keys.push((button, key));
    }
    let (backspace, enter) = (backspace(keyboard), enter(keyboard));
    grid.attach(&backspace, 3, 0, 1, 2);
    grid.attach(&enter, 3, 2, 1, 2);
    keys.extend([(Button::View, backspace), (Button::A, enter)]);
    for (button, key) in &keys {
        add_badge(key, *button);
    }
    (grid, keys)
}

/// A small picture of a button of a game controller, for the corner of what it presses. It only shows
/// inside something with the style class `GAMEPAD`.
pub fn badge(button: Button) -> gtk::Widget {
    let letters = |text| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class("letters");
        label.upcast()
    };
    let badge: gtk::Widget = match button {
        Button::Up => icon(CROSS, 0.0).upcast(),
        Button::Left => icon(CROSS, -90.0).upcast(),
        Button::Down => icon(CROSS, 180.0).upcast(),
        Button::Right => icon(CROSS, 90.0).upcast(),
        Button::View => icon(VIEW, 0.0).upcast(),
        Button::Menu => icon(MENU, 0.0).upcast(),
        Button::Lt => letters("LT"),
        Button::Rt => letters("RT"),
        Button::Lb => letters("LB"),
        Button::Rb => letters("RB"),
        Button::X => letters("X"),
        Button::Y => letters("Y"),
        Button::A => letters("A"),
        Button::B => letters("B"),
        Button::Released => letters(""),
    };
    badge.add_css_class("badge");
    badge.set_can_target(false);
    badge.set_halign(gtk::Align::End);
    badge.set_valign(gtk::Align::Start);
    badge
}

fn add_badge(key: &gtk::Button, button: Button) {
    let face = key.child();
    key.set_child(gtk::Widget::NONE);
    let overlay = gtk::Overlay::builder().build();
    overlay.set_child(face.as_ref());
    overlay.add_overlay(&badge(button));
    key.set_child(Some(&overlay));
}

fn backspace(keyboard: &Rc<Keyboard>) -> gtk::Button {
    let button = action(
        keyboard,
        &icon(BACKSPACE, 0.0),
        "Backspace",
        Press::Backspace,
    );
    button.add_css_class("dark");
    button
}

fn enter(keyboard: &Rc<Keyboard>) -> gtk::Button {
    let button = action(keyboard, &icon(ENTER, 0.0), "Enter", Press::Enter);
    button.add_css_class("enter");
    button
}

/// A key that always does the same.
fn action(
    keyboard: &Rc<Keyboard>,
    face: &impl IsA<gtk::Widget>,
    name: &str,
    press: Press,
) -> gtk::Button {
    let button = key(
        face,
        matches!(press, Press::Backspace),
        glib::clone!(
            #[strong]
            keyboard,
            move |_| {
                if matches!(press, Press::Enter) {
                    keyboard.set(State::default());
                    // Or it would stay on the last letter of the password.
                    keyboard.select(START);
                }
                (keyboard.send)(press);
            }
        ),
    );
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// A key acts when the finger lands, not when it lifts, so fast typing with two thumbs keeps its order
/// and a finger that slides a bit still types. `press` gets the number of quick presses in a row.
fn key(face: &impl IsA<gtk::Widget>, repeat: bool, press: impl Fn(i32) + 'static) -> gtk::Button {
    // The button fills the whole cell and only its face is drawn, so there are no gaps between keys.
    let button = gtk::Button::builder()
        .child(face)
        .css_classes(["flat", "key"])
        .focusable(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    let press = Rc::new(press);
    // For a game controller. It counts as the second press in a row, so shift locks on the next one.
    button.connect_activate(glib::clone!(
        #[strong]
        press,
        move |_| press(2)
    ));
    let held: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let finger = gtk::GestureClick::builder()
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    finger.connect_pressed(glib::clone!(
        #[weak]
        button,
        #[strong]
        held,
        move |_, presses, _, _| {
            button.add_css_class("down");
            press(presses);
            if repeat {
                let press = press.clone();
                if let Some(old) = held.replace(Some(again(60, move || press(1)))) {
                    old.remove();
                }
            }
        }
    ));
    finger.connect_end(glib::clone!(
        #[weak]
        button,
        move |_, _| {
            button.remove_css_class("down");
            if let Some(timer) = held.take() {
                timer.remove();
            }
        }
    ));
    button.add_controller(finger);
    button
}

/// Calls `act` again and again, after a moment.
fn again(every: u64, act: impl Fn() + 'static) -> glib::SourceId {
    let mut waited = 0;
    glib::timeout_add_local(Duration::from_millis(every), move || {
        waited += every;
        if waited > 420 {
            act();
        }
        glib::ControlFlow::Continue
    })
}

/// What's shown above a held key. Sliding sideways moves through it.
struct Choices {
    bubble: gtk::Popover,
    labels: Vec<gtk::Label>,
    chars: Vec<char>,
    /// The letter that's already typed, right above the finger.
    start: usize,
    now: usize,
}

impl Choices {
    fn open(key: &gtk::Button, letter: char, x: f64, rightwards: bool) -> Option<Self> {
        let mut chars = held(letter);
        if chars.is_empty() {
            return None;
        }
        // Near the right edge there's only room on the left.
        let (start, side) = if rightwards {
            (0, gtk::Align::Start)
        } else {
            chars.reverse();
            (chars.len() - 1, gtk::Align::End)
        };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let labels: Vec<_> = chars
            .iter()
            .map(|c| {
                let label = gtk::Label::new(Some(&c.to_string()));
                label.set_width_request(CHOICE);
                row.append(&label);
                label
            })
            .collect();
        labels[start].add_css_class("on");
        // It must not take the focus from the password.
        let bubble = gtk::Popover::builder()
            .child(&row)
            .autohide(false)
            .can_focus(false)
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .halign(side)
            .css_classes(["choices"])
            .build();
        let left = x as i32 - CHOICE / 2;
        bubble.set_pointing_to(Some(&gdk::Rectangle::new(left, 0, CHOICE, 1)));
        bubble.set_parent(key);
        bubble.popup();
        // The bubble is a surface of its own, and would take the finger from the key when it slides there.
        // GTK sets this area again at every layout.
        if let Some(surface) = bubble.surface() {
            let ignore = |surface: &gdk::Surface| {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            };
            ignore(&surface);
            surface.connect_layout(move |surface, _, _| ignore(surface));
        }
        Some(Self {
            bubble,
            labels,
            chars,
            start,
            now: start,
        })
    }

    fn slide(&mut self, distance: f64) {
        let last = self.chars.len() as f64 - 1.0;
        let steps = (distance / f64::from(CHOICE)).round();
        self.labels[self.now].remove_css_class("on");
        self.now = (self.start as f64 + steps).clamp(0.0, last) as usize;
        self.labels[self.now].add_css_class("on");
    }
}

impl Drop for Choices {
    fn drop(&mut self) {
        self.bubble.unparent();
    }
}

/// Lets a key offer other letters when held. The letter itself was typed when the finger landed, so this
/// only replaces it if another one is chosen.
fn hold(keyboard: &Rc<Keyboard>, key: &gtk::Button, typed: Rc<Cell<char>>, rightwards: bool) {
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let choices: Rc<RefCell<Option<Choices>>> = Rc::default();
    let stop = glib::clone!(
        #[strong]
        timer,
        #[strong]
        choices,
        move || {
            if let Some(timer) = timer.take() {
                timer.remove();
            }
            choices.take()
        }
    );
    let drag = gtk::GestureDrag::builder()
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        key,
        #[strong]
        typed,
        #[strong]
        choices,
        #[strong]
        stop,
        move |drag, x, _| {
            stop();
            let open = glib::clone!(
                #[strong]
                typed,
                #[strong]
                choices,
                #[strong]
                timer,
                #[weak]
                drag,
                move || {
                    timer.take();
                    let open = Choices::open(&key, typed.get(), x, rightwards);
                    if open.is_some() {
                        // Or the button could end this before the finger lifts.
                        drag.set_state(gtk::EventSequenceState::Claimed);
                    }
                    choices.replace(open);
                }
            );
            let wait = glib::timeout_add_local_once(Duration::from_millis(400), open);
            timer.replace(Some(wait));
        }
    ));
    drag.connect_drag_update(move |_, distance, _| {
        if let Some(choices) = &mut *choices.borrow_mut() {
            choices.slide(distance);
        }
    });
    drag.connect_cancel(glib::clone!(
        #[strong]
        stop,
        move |_, _| drop(stop())
    ));
    drag.connect_drag_end(glib::clone!(
        #[strong]
        keyboard,
        move |_, _, _| {
            if let Some(choices) = stop()
                && choices.now != choices.start
            {
                (keyboard.send)(Press::Swap(typed.get(), choices.chars[choices.now]));
            }
        }
    ));
    key.add_controller(drag);
}

/// Draws a path, on a grid of 24 by 24, in the color of the text. It can be turned, in degrees.
fn icon(path: &'static str, turn: f64) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(24)
        .content_height(24)
        .build();
    area.set_draw_func(move |area, cr, width, height| {
        let Ok(path) = gsk::Path::parse(path) else {
            return;
        };
        let color = area.color();
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            color.alpha().into(),
        );
        cr.translate(f64::from(width) / 2.0, f64::from(height) / 2.0);
        cr.rotate(turn.to_radians());
        // Grows with the keyboard. A badge has no room for that.
        let keyboard = area
            .ancestor(gtk::Grid::static_type())
            .map_or(0, |k| k.height());
        let size = (f64::from(keyboard) / 200.0)
            .min(f64::from(height) / 24.0)
            .max(1.0);
        cr.scale(size, size);
        cr.translate(-12.0, -12.0);
        cr.set_line_width(2.0);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        path.to_cairo(cr);
        // Cairo reports a failure on the context, and there's nothing to do about a missing icon.
        let _ = cr.stroke();
    });
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_and_character() {
        let mut all = String::from(" ");
        for rows in PAGES.iter().flatten() {
            assert_eq!(rows.map(|r| r.chars().count()), [10, 9, 9], "{rows:?}");
            all.extend(rows.iter().copied());
        }
        for c in ' '..='~' {
            assert!(all.contains(c), "{c} is missing");
        }
        for path in [SHIFT, CAPS, BACKSPACE, ENTER, CROSS, VIEW, MENU, CLOSE] {
            assert!(gsk::Path::parse(path).is_ok(), "{path}");
        }
    }

    #[test]
    fn shift_and_pages() {
        let start = State::default();
        let once = start.shift(false);
        assert_eq!((start.char(0, 0), once.char(0, 0)), ('q', 'Q'));
        assert_eq!(once.typed(), start);
        assert_eq!(once.shift(false), start);
        let locked = once.shift(true);
        assert_eq!(locked.typed(), locked);
        assert_eq!(locked.shift(false), start);

        let symbols = locked.page();
        assert_eq!(symbols.char(0, 0), '1');
        assert_eq!(symbols.shift(false).typed().char(0, 0), '~');
        assert_eq!(symbols.page(), start);
    }

    #[test]
    fn steps_of_a_controller() {
        // From the g to the h, and past both ends of its row.
        assert_eq!(step(START, 9, 2, Button::Right), (11, 1));
        assert_eq!(step((1, 1), 1, 2, Button::Left), (18, 1));
        assert_eq!(step((17, 1), 17, 2, Button::Right), (1, 1));
        // From the q to the p, the a and the symbols. From the p to the q and the l.
        assert_eq!(step((0, 0), 0, 2, Button::Left), (19, 0));
        assert_eq!(step((0, 0), 0, 2, Button::Down), (1, 1));
        assert_eq!(step((0, 0), 0, 2, Button::Up), (0, 3));
        assert_eq!(step((19, 0), 18, 2, Button::Right), (0, 0));
        assert_eq!(step((19, 0), 18, 2, Button::Down), (18, 1));
        // Down to the space bar and back up is the same letter.
        assert_eq!(step((9, 2), 9, 2, Button::Down), (9, 3));
        assert_eq!(step((9, 3), 5, 10, Button::Up), (9, 2));
    }

    #[test]
    fn held_letters() {
        assert_eq!(held('e'), ['e', 'é', 'è', 'ê', 'ë']);
        assert_eq!(held('C'), ['C', 'Ç']);
        assert_eq!(held('S'), ['S', 'ẞ']);
        for nothing in ['q', '1', '~', ' '] {
            assert!(held(nothing).is_empty(), "{nothing}");
        }
    }
}
