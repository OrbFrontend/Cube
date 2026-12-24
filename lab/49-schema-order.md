# 49: Drags without an end

Date: 2026-12-20. Code: `Cargo.toml` (serde_json `preserve_order`), `cube-core` (`agent.rs`).

## What happened

Asked to draw a house in JS Paint, a local model (llama-server) sent every drag as `{"action":"drag","x":250,"y":320,"y2":550}`. Cube refused each one ("drag needs … an end"), and the canvas stayed blank. The model did write `x2`: its reasoning said "x2=500", and the same prompt sent raw to `/completion`, with no grammar, gave `"x2": 500` every time.

## Why

With tools on, llama.cpp constrains each tool argument with a grammar built from its schema (`_build_object_rule` in `common/json-schema-to-grammar.cpp`), and optional properties may only appear in the order the schema lists them. Without `preserve_order`, serde_json sorts keys, so Cube sent `… x, x2, y, y2`. Once a model writes `x, y`, only `y2` is left. The same goes for zoom, and for clicks that picked up a stray `y2`. Past calls were also replayed with sorted keys (`steps` before `note`).

| Same captured request, Muse Glimmer on llama-server | `x2` sent |
|---|---|
| schema as Cube sent it (sorted) | 0/4 |
| without temperature, history, screenshot, OCR, long system prompt, other tools, or anyOf (each alone) | 0/2 each |
| step properties in written order | 3/3 |
| through Cube with `preserve_order` (`replay_look`) | 3/3 |

DeepSeek on OpenRouter sent `x2` 3/3 even with the sorted schema.

## Built

- serde_json `preserve_order` for the workspace: every `json!` keeps the order it is written in, both in schemas and in replayed calls.
- `agent::tests::schemas_keep_the_written_order`.
- Saved looks are on again by default (lab 48 made them opt-in): `CUBE_SAVE_LOOKS=0` turns them off (now `CUBE_DEBUG=0`, see [48](48-disk-io.md)). This run had none to read.

Lab 50 found Google's Vertex forcing alphabetical order on the same kind of keys, whatever the schema says. Steps are now branches with every key required, so no decoder's order matters: see [50-key-order.md](50-key-order.md).
