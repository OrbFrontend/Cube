// The typing box: one line to Cube, then it closes.
const { invoke } = window.__TAURI__.core;
const input = document.getElementById("text");

input.focus();
input.addEventListener("keydown", (e) => {
  // Not while an input method is still composing a word.
  if (e.key === "Enter" && !e.isComposing) invoke("typed", { text: input.value });
  if (e.key === "Escape") invoke("typed", { text: null });
});
