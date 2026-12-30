[Cube user guide](../../docs/README.md) · [App protocol](../README.md)

# Run the Cube desktop pet

The pet is a small [Tauri](https://tauri.app) app that shows Cube’s progress and replies. You can send messages, answer questions and review approvals without switching to the terminal.

## Start the pet

You’ll need Rust and the [Tauri prerequisites for your system](https://tauri.app/start/prerequisites/). The pet has no Node.js build step.

1. [Install Cube and connect a model](../../docs/getting-started.md). Run `cube` for the terminal interface or `cube ambient --new` for just the pet.
2. In a second terminal, open the `examples/pet` folder and run the following command.

   ```sh
   cargo run --release --manifest-path src-tauri/Cargo.toml
   ```

3. Drag the pet to move it. Click it and choose **Tell Cube…** to type a message. The menu also lets you pause or resume Cube and close the pet.

The pet stays grey until it connects. If it stays grey, check that Cube is running under the same user account. Closing the pet leaves Cube running.

**Approvals are real.** Read the command and [what each choice grants](../../docs/shell-access.md#answer-a-request) before clicking.

## Try it without a model

Quit other running instances of Cube and run `cube rehearse`. Start the pet or let it reconnect. Follow the prompts to answer a simulated approval and question. Cube reports which checks passed. The rehearsal doesn’t call a model, execute the sample command or click on your desktop.

## Customize or install it

Copy this folder and follow [AGENTS.md](AGENTS.md) to change the artwork, character or voice. For example, ask your coding agent to “Read AGENTS.md and make a sleepy orange cat that perks up when Cube needs an answer.” Run the pet again after changing its files.

To build an installer, run these commands in the pet folder.

```sh
cargo install tauri-cli
cargo tauri build
```

Look in `src-tauri/target/release/bundle/` for the installer.

On Windows and macOS, the app requests capture protection to keep the pet out of screenshots and recordings. To include it in a demo, set `contentProtected` to `false` in `src-tauri/tauri.conf.json` and rebuild. On Linux, Cube may see the pet in screenshots.
