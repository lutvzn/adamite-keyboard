//! Adamite's touch keyboard on the desktop: at the bottom of the screen, typing into the window with the
//! focus. Starting it again closes it, so one shortcut does both.

mod typing;

use std::cell::RefCell;

use adamite_keyboard::gamepad::{self, Button};
use adamite_keyboard::keyboard::{self, GAMEPAD, Press};
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use typing::{BACKSPACE, ENTER, Typist};

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.adamite.Keyboard")
        .build();
    app.connect_activate(|app| {
        if app.windows().is_empty() {
            open(app);
        } else {
            app.quit();
        }
    });
    app.run()
}

fn open(app: &gtk::Application) {
    if !gtk4_layer_shell::is_supported() {
        eprintln!(
            "this desktop has no place for it: it needs layer-shell, as in niri, Hyprland, Sway and labwc"
        );
        std::process::exit(1);
    }
    let typist = match Typist::new() {
        Ok(typist) => RefCell::new(typist),
        Err(e) => {
            eprintln!("this desktop doesn't let it type: {e}");
            std::process::exit(1);
        }
    };
    let display = gdk::Display::default().expect("GTK started without a display");
    for style in [keyboard::STYLE, include_str!("app.css")] {
        let css = gtk::CssProvider::new();
        css.load_from_string(style);
        let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
        gtk::style_context_add_provider_for_display(&display, &css, priority);
    }

    let (keys, controller) = keyboard::new(move |press| {
        let mut typist = typist.borrow_mut();
        match press {
            Press::Char(c) => typist.char(c),
            Press::Swap(_, c) => {
                typist.press(BACKSPACE, 0);
                typist.char(c);
            }
            Press::Backspace => typist.press(BACKSPACE, 0),
            Press::Enter => typist.press(ENTER, 0),
        }
    });
    let quit = glib::clone!(
        #[weak]
        app,
        move || app.quit()
    );
    keyboard::add_close(&keys, quit.clone());

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Keyboard")
        .child(&keys)
        .build();
    window.init_layer_shell();
    window.set_namespace(Some("adamite-keyboard"));
    // Also above fullscreen windows and launchers.
    window.set_layer(Layer::Overlay);
    // The focus stays where the text goes.
    window.set_keyboard_mode(KeyboardMode::None);
    for edge in [Edge::Left, Edge::Right, Edge::Bottom] {
        window.set_anchor(edge, true);
    }
    // Windows make room, or it could cover what's typed.
    window.auto_exclusive_zone_enable();
    let fit = glib::clone!(
        #[weak]
        keys,
        move |monitor: &gdk::Monitor| {
            let screen = monitor.geometry().height();
            keys.set_height_request(keyboard::height(screen));
            keys.set_css_classes(keyboard::size(screen));
            keys.add_css_class("keys");
        }
    );
    if let Some(first) = display.monitors().item(0).and_downcast() {
        fit(&first);
    }
    window.connect_realize(move |window| {
        let Some(surface) = window.surface() else {
            return;
        };
        // With several screens, only now it's known which one it's on.
        let fit = fit.clone();
        surface.connect_enter_monitor(move |_, monitor| fit(monitor));
    });

    gamepad::watch(
        // Or the same stick would also move through the windows behind it.
        // shortcut: another session on the same PC gets no controller while this is open, until sessions
        // can be switched without logging out.
        true,
        move |button, _| match button {
            Button::B => quit(),
            _ => controller(button),
        },
        glib::clone!(
            #[weak]
            window,
            move |connected| if connected {
                window.add_css_class(GAMEPAD);
            } else {
                window.remove_css_class(GAMEPAD);
            }
        ),
    );
    window.present();
}
