// The look. Change anything here, in pet.css and in index.html.
import { onView, send, dismiss, type, quit, solid, draggable } from "./cube.js";

const $ = (id) => document.getElementById(id);
const MARKS = { asking: "?", thinking: "…", resting: "z" };
let view = null;

function button(label, onclick) {
  const b = document.createElement("button");
  b.textContent = label;
  b.onclick = onclick;
  return b;
}

onView((next) => {
  view = next;
  document.body.dataset.pose = view.pose;
  // The face goes with the words: gone when the bubble says something else.
  document.body.dataset.expression = (view.bubble === view.reply?.text && view.reply?.expression) || "";
  $("mark").textContent = MARKS[view.pose] ?? "";
  // textContent, never innerHTML: the model wrote this.
  $("text").textContent = view.bubble ?? "";
  $("bubble").hidden = !view.bubble;
  const buttons = view.buttons.map((b) => button(b.label, () => send(b.send)));
  if (view.typing === "reply") buttons.unshift(button("Answer…", type));
  $("buttons").replaceChildren(...buttons);
  $("pause").textContent = view.paused ? "Resume Cube" : "Pause Cube";
  $("talk").hidden = $("pause").hidden = view.status === null;
});

const menu = (open) => ($("menu").hidden = !open);
draggable($("pet"), () => menu($("menu").hidden));
$("talk").onclick = () => (menu(false), type());
$("pause").onclick = () => (menu(false), send({ type: view.paused ? "resume" : "pause" }));
$("quit").onclick = quit;
$("text").onclick = dismiss;
document.addEventListener("contextmenu", (e) => e.preventDefault());

solid($("pet"), $("bubble"), $("menu"));
