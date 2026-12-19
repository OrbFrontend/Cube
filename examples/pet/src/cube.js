// The page's side of the shell. Leave this file alone; the look is in
// index.html, pet.css and pet.js.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

/** Calls show(view) now and whenever the view changes. AGENTS.md describes it. */
export async function onView(show) {
  await listen("view", (e) => show(e.payload));
  show(await invoke("view"));
}

/** Sends Cube one line of its protocol; a button's `send` is one. */
export const send = (message) => invoke("send", { message });

/** Clears the bubble. An approval or a question stays until it is answered. */
export const dismiss = () => invoke("dismiss");

/** Opens the typing box. What is typed goes to Cube. */
export const type = () => invoke("type_box");

export const quit = () => invoke("quit");

/** The elements that take clicks, while they are visible. Everything else in
 *  the window lets clicks through to the app below. Call it once. */
export function solid(...elements) {
  let last = "";
  const tell = () => {
    const parts = elements
      .filter((e) => e.checkVisibility())
      .map((e) => e.getBoundingClientRect())
      .map((r) => ({ x: r.x, y: r.y, w: r.width, h: r.height }));
    const now = JSON.stringify(parts);
    if (now !== last) invoke("solid", { parts });
    last = now;
  };
  setInterval(tell, 100);
  tell();
}

/** Drags the whole pet by this element. A press that doesn't move is a click. */
export function draggable(element, onClick) {
  let from = null;
  let moving = false;
  element.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    from = { x: e.clientX, y: e.clientY };
    moving = false;
    element.setPointerCapture(e.pointerId);
  });
  element.addEventListener("pointermove", (e) => {
    if (!from || moving || Math.hypot(e.clientX - from.x, e.clientY - from.y) < 5) return;
    moving = true;
    invoke("grab", from);
  });
  element.addEventListener("lostpointercapture", () => {
    if (moving) invoke("release");
    else if (from) onClick?.();
    from = null;
  });
}
