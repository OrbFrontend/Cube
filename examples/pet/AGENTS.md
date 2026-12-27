# Building a pet for Cube

Cube is a program that uses the computer for its user. This folder is a desktop pet for it: a small window that shows what Cube is doing, says what Cube says, and takes the user's answers. It works as it is. Your job is usually to make it look, talk and feel like what the user asked for.

## Where things are

- `src/`: the page, and all of the look. Change `index.html`, `pet.css` and `pet.js` freely; add pictures, sounds and fonts here. Plain HTML, CSS and JavaScript, no build step.
- `src/cube.js`: what the page can call. Leave it alone.
- `character/`: who the pet is. `character.json` has its name, its expressions and whether it speaks; `persona.md` how it talks. See "Character".
- `src/ask.html`, `src/ask.js`: the typing box. Restyle it; keep Enter and Esc.
- `src-tauri/`: the Rust shell. It connects to Cube and keeps the window out of the way. You rarely need to change it. If you leave its files as they are, a later version of this template can be copied over them.
- `src-tauri/tauri.conf.json`: the name, the window's size, the installer. Change `productName` and `identifier` when you make a new pet.

## The view

`onView(show)` calls `show(view)` at the start and on every change. Draw everything from it; keep nothing of your own about Cube.

| Field | What it is |
|---|---|
| `pose` | `offline`, `resting`, `watching`, `thinking`, `acting` or `asking`. Six drawings are enough. `watching` means Cube sees the screen; without it, waiting for the user is `resting` |
| `bubble` | What the pet says, or null |
| `reply` | `{seq, text, spoken, expression}`: the last thing Cube said, questions included, or null. It outlives the bubble. `text` can be Markdown; `spoken` is its words alone, for a voice. `expression` is one of the pet's, or null |
| `buttons` | `[{label, send}]`. On a click, call `send(button.send)` |
| `typing` | `"reply"` while Cube waits for a typed answer, else `"say"`. `type()` opens the typing box either way |
| `detail` | More about the state, when Cube says: why it holds, or the shell command it is running |
| `paused` | The user paused Cube |
| `clickThrough` | Cube is clicking (not while it runs a shell command, though `pose` is `acting` then too). The shell already lets clicks through; you may also dim the pet |
| `status` | Cube's whole last `status` message, null while offline. Fields: `examples/README.md` in Cube's repository |

The other calls in `cube.js`: `send(message)`, `dismiss()`, `type()`, `quit()`, `solid(...elements)`, `draggable(element, onClick)`.

## Character

Without a persona the pet talks as Cube. To give it one, write `persona.md` and set `name` in `character.json`. Cube then writes to the user as that character for as long as the pet is connected. What Cube does, and when it looks, stays the same, and so does the conversation: a new pet goes on where the last one stopped.

- **`persona.md`**: who they are and how they talk, in a few sentences: their temper, what they call the user, how long their sentences are, the language they speak. The model reads it at every look, so keep it short (8,000 characters at most). It isn't the place for tasks: Cube does what the user asks, not what the pet says.
- **`expressions`**: names for the faces you drew, such as `["happy", "shy", "annoyed"]`. The model picks one for each reply, by name alone, so use plain words. `pet.js` puts it on the page as `data-expression` on `body` while the bubble shows that reply. It can be missing, so draw a default face too.
- Approvals are always in Cube's own words.

**A voice.** The pet makes its own: Cube sends the text and stays quiet when `speaks` is `true`. Set it only once the pet does speak.

- Say `reply.spoken` when `reply.seq` changes, and stop what you were saying before. It can be empty: then say nothing.
- Stop at once when `status.voice.hearing` isn't `"off"`: the microphone is on and would hear the pet.
- Ask the speech engine from the shell, in a file of its own such as `src-tauri/src/voice.rs`: the page can't reach the network (rule 2). `Pet::change` in `main.rs` sees every new `reply`. Hand the sound to the page and play it with Web Audio (`decodeAudioData`); its volume can move the mouth. Try it before the user has clicked the pet: a web view may hold back sound until then.
- A speech server on another machine hears everything Cube says, which can be private. Prefer one on this machine, and tell the user if it isn't.

## Rules

1. Put Cube's text on the page with `textContent`, never `innerHTML`. A model wrote it, and a script in this page could approve shell commands.
2. Load nothing from the network, for the same reason. Bring files into `src/`. The `csp` in `tauri.conf.json` enforces this: don't loosen it.
3. Send an `answer` only when the user clicks that choice. Never by yourself, on a timer or by default.
4. Show every button with its label as Cube gives it. One may allow shell commands for the whole session.
5. Pass every element the user can click to `solid`, in one call. Clicks anywhere else go to the app below.
6. Don't take focus, and don't make the pet's window focusable: Cube stops working while the pet has focus. Typing belongs in the typing box.
7. Don't save or log what Cube sends. It can hold private text. Send it nowhere but to the speech engine the user chose.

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
- Each expression looks different. `cube rehearse` shows them one after another.

`cube rehearse` must not print FAIL. If you can't click the pet yourself, ask the user to do it.

Changed `character/`? Run `cargo test` in `src-tauri`: it says if the files can't be used. Changed the shell too? Then also `cargo clippy --all-targets -- -D warnings`.

## A program to keep

`cargo tauri build` makes the program and an installer for the system it runs on, under `src-tauri/target/release/` and its `bundle/` folder. `cargo tauri icon picture.png` makes the icons from a square picture. Delete the ones for phones.
