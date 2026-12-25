# 66: Characters

Date: 2026-12-25. Box: Ubuntu 26.04, KDE Plasma (KWin) on Wayland. Model: muse-glimmer-1.5-30b-uncensored on a local llama.cpp router. Code: `crates/cube-core/src/ambient.rs` (`Character`), `crates/cube-host/src/serve.rs`, `examples/pet/character/`. Protocol: `examples/README.md`.

## Why
Every pet talked as Cube, in Cube's voice. A pet should be someone: a personality, faces and a voice of its own. Pets live in their own repositories, so what makes one has to come over the socket, and nothing about a particular pet goes in Cube.

## How it works
- **The pet brings a character in its `hello`**: name, persona, expressions. The persona comes last in the always-on system prompt, as how to write to the user, not what to do. Task mode has no characters.
- **The model picks an expression** with each `tell` and `ask`, from the pet's list (an enum in the schema). Cube passes it on with the reply, or leaves it out when the model gave none, or one that isn't listed.
- **One conversation for all.** Who writes is settled as a model call goes out, so a pet that comes makes no look due, and one that restarts between two calls changes nothing. When it is someone else than last time, the model is told so in that look.
- **The pet makes its own voice.** `speaks` in its `hello` keeps Cube's quiet. Voice engines, lip-sync and playback are the pet's business.
- `PROTOCOL` stays 1: old pets and an old Cube ignore the new fields.

## What a model does with it
A persona sits in the prompt that also decides clicks, so this was tried before building: saved looks and made-up scenes, as plain Cube, a chatty anime girl and a dry old beagle. About 290 calls, which was far more than the answers needed.

| Question | Result |
|---|---|
| Does Cube do other things? | No sign of it. Same first move as plain Cube: 75% (anime girl), 84% (beagle). Plain Cube against itself: 77% |
| Does a chatty persona speak up uninvited? | No: quiet in 40 of 40, kitten photos included |
| After a switch, whose voice is it? | Told of the switch: the new one, 5 of 5. Not told: still the old one ("senpai"), 5 of 5. Hence the note |
| Do summaries keep the facts? | 5 of 5 facts in 10 of 10, without the mannerisms |
| Is the expression there? | Always, except where the conversation had earlier replies without one: then never. The model copies the shape of its own calls, so a pet needs a default face |

## Tests
| Test | Result |
|---|---|
| Unit: the last character has the word and gives it back; a takeover is told once; expressions only from the pet's list; a `hello` Cube can't use is refused; Cube's voice is quiet while an app speaks; each reply is new to a voice once | ✅ 9 new: 6 in the workspace, 3 in the pet |
| Private KWin desktop, real `cube ambient`, two test pets, stub model: an instruction, then Rex comes, restarts, Mia comes, leaves, Rex leaves | No model call as pets come and go; the right name, faces and note each time; the first instruction stays in the conversation ✅ |
| `cube rehearse`, which now shows each expression: the template, and a pet with a character | As before this change (below) |

**Rehearse fails one check on KWin Wayland, with the pet before this change too:** clicking the pet's button gives it focus. Lab 46 passed it on `kwin_x11`. Fixed in [lab 67](67-pet-focus-on-click.md).

## Not tested yet
- A live run with a real model and a pet of someone's own; the first will be a separate repository.
- Any other model with a persona. Whether being told of a pet's arrival also brings the expressions back in a conversation that began without them.
- A pet that speaks: sound in the web view before the first click, on each OS.
