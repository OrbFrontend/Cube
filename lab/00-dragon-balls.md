# 00: Dragon balls (pre-spike inventory)

Date: 2026-12-17. Probe: `lab/probes/perm-probe` (read only: it never prompts and never posts events).

## Collected ✅
| # | Ball | Finding |
|---|------|---------|
| 1 | Hardware | Apple M4, 10 cores, **16 GB RAM**, arm64, 63 GB disk free |
| 2 | OS | macOS 27.2.1 (26B131), SIP enabled |
| 3 | Rust | rustc/cargo 1.100.1 stable, `aarch64-apple-darwin` only |
| 4 | Native SDK | Command Line Tools SDK **15.5** (older than the OS); has ScreenCaptureKit, ApplicationServices, CoreGraphics, AppKit, Vision. Rust FFI to these links and runs |
| 5 | Screen Recording | **granted** to iTerm (`CGPreflightScreenCaptureAccess = true`) |
| 6 | Model runtime | `llama-server` (Homebrew, build 9960) supports `-hf` and vision projectors |
| 7 | Test apps | Safari, Finder, Notes, TextEdit, Calculator, VS Code, Chrome |
| 8 | Crates (all MIT/Apache compatible) | objc2 0.6.5; objc2-{app-kit, application-services, core-graphics, core-foundation, screen-capture-kit} 0.3.2 (Zlib OR Apache OR MIT); ureq 3.6; serde_json 1.0.157; schemars 1.2.3; tauri **2.13.1** stable (3.0 is alpha, so stay on 2.x) |
| 9 | Model (cloud) | OpenRouter `deepseek/deepseek-v4.1-flash-1214`: input is **text+image**, 1M context, supports `tools`, `tool_choice`, `structured_outputs`, `strict_tool_schemas`. Tested a forced tool call (`press {"id":"e7"}`) and read a synthetic button image with an `[e12]` mark correctly, in about 2 s for about $0.0001. The key comes from the env var `OPENROUTER_API_KEY` and never goes into the repo |
| 10 | TCC for iTerm | Granted on 2026-12-17 after a restart: Accessibility ✅, post events ✅, listen events ✅, screen recording ✅. The switch is in **Privacy & Security → Accessibility**, not the top-level Accessibility pane (`open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"`) |
| 11 | `cargo-deny` | 0.22.3 installed |

## Not collected (not needed yet)
| Ball | Blocks | Fix |
|------|--------|-----|
| Local VLM weights | Optional now (M3 uses OpenRouter) | None cached. Later, with 16 GB: a 3–8B VLM at Q4. llama-server must avoid **:8080** (taken), so use e.g. `--port 8091` |
| ~~Slack~~ | Dropped | It was only an example Electron app for M2; VS Code covers Electron and Chrome covers Chromium |
| Full Xcode | Nothing yet | CLT works for objc2 FFI. Needed only to sign/notarize the Tauri app later |

## License policy (decided)
MIT, and nobody gets asked about licenses again. `cargo-deny` runs as an automatic gate: `deny.toml` allows MIT, Apache-2.0, BSD-2/3, ISC, Zlib and Unicode-3.0, and anything else fails `cargo deny check licenses`. Since it's installed once, adding a dependency needs no manual review.

## Gotchas noted
- **Two displays with different scales**: external 1920×1080 at 1x is *main*; built-in 3024×1964 Retina at 2x. AX frames and CGEvent locations are global points, ScreenCaptureKit gives pixels. The ghost overlay and screenshot marks have to convert per display from day one.
- TCC grants go to the terminal app, so the CLI spikes inherit iTerm's permissions. The Tauri app will need grants of its own (and a stable code signature, or TCC forgets it after every rebuild).
- There's no LM Studio or Ollama here, but llama-server alone covers the OpenAI-compatible `/v1/chat/completions` path.
