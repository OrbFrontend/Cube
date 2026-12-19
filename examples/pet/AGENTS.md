# Building a pet for Cube

Cube is a program that uses the computer for its user. This folder is a desktop pet for it: a small window that shows what Cube is doing, says what Cube says, and takes the user's answers. It works as it is. Your job is usually to make it look and feel like what the user asked for.

## Where things are

- `src/`: the page, and all of the look. Change `index.html`, `pet.css` and `pet.js` freely; add pictures, sounds and fonts here. Plain HTML, CSS and JavaScript, no build step.
- `src/cube.js`: what the page can call. Leave it alone.
- `src/ask.html`, `src/ask.js`: the typing box. Restyle it; keep Enter and Esc.
- `src-tauri/`: the Rust shell. It connects to Cube and keeps the window out of the way. You rarely need to change it.
- `src-tauri/tauri.conf.json`: the name, the window's size, the installer. Change `productName` and `identifier` when you make a new pet.

## The view

`onView(show)` calls `show(view)` at the start and on every change. Draw everything from it; keep nothing of your own about Cube.

| Field | What it is |
|---|---|
| `pose` | `offline`, `resting`, `watching`, `thinking`, `acting` or `asking`. Six drawings are enough |
| `bubble` | What the pet says, or null |
| `buttons` | `[{label, send}]`. On a click, call `send(button.send)` |
| `typing` | `"reply"` while Cube waits for a typed answer, else `"say"`. `type()` opens the typing box either way |
| `detail` | Why Cube is in this state, when it says |
| `paused` | The user paused Cube |
| `clickThrough` | Cube is clicking. The shell already lets clicks through; you may also dim the pet |
| `status` | Cube's whole last `status` message, null while offline. Fields: `examples/README.md` in Cube's repository |

The other calls in `cube.js`: `send(message)`, `dismiss()`, `type()`, `quit()`, `solid(...elements)`, `draggable(element, onClick)`.

## Rules

1. Put Cube's text on the page with `textContent`, never `innerHTML`. A model wrote it, and a script in this page could approve shell commands.
2. Load nothing from the network, for the same reason. Bring files into `src/`. The `csp` in `tauri.conf.json` enforces this: don't loosen it.
3. Send an `answer` only when the user clicks that choice. Never by yourself, on a timer or by default.
4. Show every button with its label as Cube gives it. One may allow shell commands for the whole session.
5. Pass every element the user can click to `solid`, in one call. Clicks anywhere else go to the app below.
6. Don't take focus, and don't make the pet's window focusable: Cube stops working while the pet has focus. Typing belongs in the typing box.
7. Don't save or log what Cube sends. It can hold private text.

## Run and check

You need Rust, and on Linux the [packages Tauri lists](https://tauri.app/start/prerequisites/). No Node.

```
cargo run --manifest-path src-tauri/Cargo.toml
```

The page is built into the program: run it again after a change. To reload on save instead, `cargo install tauri-cli`, then `cargo tauri dev`.

To see every state without a model or an API key, quit Cube, run `cube rehearse` in another terminal, then start the pet. It plays each state, asks for a click or two, and ends with what passed. Look at the pet in each one:

- Long text in the bubble scrolls and stays in the window.
- An approval's buttons are all visible.
- The pet is readable on a light and on a dark desktop.

`cube rehearse` must not print FAIL. If you can't click the pet yourself, ask the user to do it.

Changed the shell too? Then also `cargo clippy --all-targets -- -D warnings` and `cargo test` in `src-tauri`.

## A program to keep

`cargo tauri build` makes the program and an installer for the system it runs on, under `src-tauri/target/release/` and its `bundle/` folder. `cargo tauri icon picture.png` makes the icons from a square picture. Delete the ones for phones.
