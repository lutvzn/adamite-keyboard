# adamite-keyboard

[Adamite](https://github.com/lutvzn/adamite)'s touch keyboard, which a game controller can also type on. It's two things:

- **A program**, `adamite-keyboard`, for any desktop with layer-shell and virtual-keyboard: niri, Hyprland, Sway and labwc. KDE and GNOME have neither and bring their own keyboard.
- **A Rust library** for GTK 4 programs that show the keyboard inside their own window: [adamite-greeter](https://github.com/lutvzn/adamite-greeter) and [adamite-installer](https://github.com/lutvzn/adamite-installer).

## The program

`adamite-keyboard` opens the keyboard at the bottom of the screen, and running it again closes it. Nothing keeps running while it's closed. It's as wide as the screen, windows make room for it, and it types into the window with the focus, whatever the layout of the real keyboard.

Hold a letter for its accents. Press shift twice for capitals only. The small key after the L closes it.

| Controller | Does |
|---|---|
| Left stick or D-pad | Moves over the keys |
| A | Presses the key |
| X / Y / RT | Backspace / space / Enter |
| LT / LB | Shift / symbols |
| B | Closes the keyboard |

While it's open, no other program gets anything from the controller.

It has no Ctrl, Alt, Tab, Esc or arrow keys, doesn't open by itself when a text field gets the focus, and never remembers, suggests or logs what was typed.

To open it with a key, for example in niri's `config.kdl`:

```kdl
Mod+Shift+T { spawn "adamite-keyboard"; }
```

## The library

```toml
adamite-keyboard = { git = "https://github.com/lutvzn/adamite-keyboard", tag = "v0.1.0" }
```

`keyboard::new` returns the keyboard and a function that takes the buttons of a controller. The program does the typing, loads `keyboard::STYLE`, and sets the height and text size from `keyboard::height` and `keyboard::size`. `gamepad::watch` reads the controllers.

A program that uses it can be built with a changed copy, without publishing it first:

```sh
cargo build --config 'patch."https://github.com/lutvzn/adamite-keyboard".adamite-keyboard.path="../adamite-keyboard"'
```

After a change here, tag a new version, then change the tag in the greeter and the installer.

## Building and testing

`./test.sh` checks, tests and builds everything in a container. The program ends up in `target/release/`. To build it without the container, install `cargo`, `gtk4-devel` and `gtk4-layer-shell-devel`, then run `cargo build --release --features app`.

## Why it's made this way

- **Its own keyboard layout** (`src/typing.rs`): the keys have the numbers of a US keyboard, since games and shortcuts go by those, and everything else is on AltGr. There are hardly any unused numbers, and many of those that look unused change the brightness or the volume.
- **`glib-unix`** waits for a controller. gtk-rs moved that out of `glib`, and gio can't keep a controller from other programs.
- **The `app` feature** keeps layer-shell and Wayland out of the greeter and the installer.

## License

AGPL-3.0-only
