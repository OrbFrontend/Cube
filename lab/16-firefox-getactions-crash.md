# 16 · Firefox crashes under Cube: AT-SPI `GetActions` (2026-12-17)

## Symptom
Firefox 161 (snap) aborted three times in always-on mode (22:08:22, 22:17:21, 22:17:50).
Twice the model hadn't acted yet: the crash came while Cube was observing a forum thread.
journal: `dbus_message_iter_append_basic() … assertion "_dbus_check_is_valid_utf8 (*string_p)" failed`.

## Cause
The minidumps (symbolized with `minidump-stackwalk` against symbols.mozilla.org) all show the same stack:
`dbus_message_iter_append_basic` ← libatk-bridge +0x1c3dd. That offset is in `impl_GetActions`,
which the method table at .data.rel.ro 0x412c0 pairs with the name "GetActions". It is the first string appended per action.

For each action, `impl_GetActions` calls `get_localized_name`, `get_description` and `get_keybinding`,
and only then appends the strings. All three of Firefox's callbacks return `AccessibleWrap::ReturnString()`,
which is one process-wide static `nsCString` (`accessible/atk/AccessibleWrap.cpp`; `getActionLocalizedNameCB` just mirrors the description).
So all three pointers point into one buffer, and that buffer holds the key binding.
- If the key binding fits the buffer, every field reads as the key binding (`;;`).
  Every Firefox action reached Cube as `Custom:;;`, so AXPress never mapped and clicks fell back to tier 3.
- If it is longer (an accesskey, `aria-keyshortcuts`), the buffer reallocates. The earlier pointers then dangle:
  garbage, invalid UTF-8, libdbus `abort()`.

Repro: a throwaway Firefox (`-new-instance -profile`) on a page with links carrying `accesskey` and long `aria-keyshortcuts`.
The old binary's `cube ax dump --tree --depth 60` crashed it on the first run.

## Fix
`Element::actions()` reads `Action.NActions`, then `GetName(i)` per index (capped at 16). Each reply carries one string, appended at once, so it is safe.
The menu key binding uses only `GetKeyBinding(0)`; Qt needed that fallback anyway.
Cube never calls `GetActions` now.
After the fix: 8 dumps on the crash page, no crash; actions read `Press` and `cube ax press` works on a Firefox link (tier 1).
Cost: one extra call per action on actionable nodes; the page dump went from ~415 to ~305 ms (fewer nodes; Firefox no longer reports `Custom:;;` everywhere).

Upstream: a Firefox bug (atk getters share a static buffer) combined with at-spi2-atk batching the getters. Worth filing with Mozilla.
