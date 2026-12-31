# 95: MCP servers

Date: 2026-12-31. Box: Linux, with a portable Blender 5.3.1 for the test. Figma has no desktop app for Linux; Unity isn't installed.

## Question
A tool for MCP servers that can be turned on and off: what people use them for, what results look like, and how to find servers without setting them up again.

## What people use
GitHub stars, 2026-12-31, apps on the desktop first, as Cube is for those.

| For | Server | Stars | Starts with |
|---|---|---|---|
| Blender | ahujasid/mcp-for-blender (was blender-mcp) | 42.8k | `uvx mcp-for-blender`, add-on in Blender |
| Unity | CoplayDev/unity-mcp | 17.3k | `http://127.0.0.1:8080/mcp`, package in Unity |
| Figma | Figma's own | – | `http://127.0.0.1:3845/mcp`, desktop app |
| IDA Pro | mrexodia/ida-pro-mcp | 13.9k | `http://127.0.0.1:13337/mcp`, plugin |
| Browsers | chrome-devtools-mcp, playwright-mcp | 65k, 41.7k | `npx` |
| Library docs | upstash/context7 | 67.2k | `https://mcp.context7.com/mcp` |
| GitHub | github-mcp-server | 35.7k | needs a token or sign-in |

The official registry has a search, but a poor one to install from: the first hits for "blender" are a paid cloud renderer, a server at a URL and a shop for kitchen blenders. Cube has a short list of its own instead (`KNOWN`: 10 that take no key), and doesn't search the registry.

## Protocol
Version 2026-07-28 dropped the handshake and sessions: each request says all there is to know. Context7, Microsoft Learn and DeepWiki answer it. Older local servers still want the handshake. So `Client::open` asks `server/discover` first and shakes hands if that comes to nothing.

- Over a pipe, a server may still be downloading (`uvx`): after 5 s both questions are out and the first good answer counts. One that quits at the unknown question is started again and greeted the old way.
- Cube offers servers nothing (sampling, questions to you, folders).

## Built
- `cube-mcp`: finds servers, talks to one. No async runtime.
- `mcp`, off by default. One tool: `server` alone connects and lists, with `tool` describes, with `arguments` calls. Its schema only names the servers, so the prompt cache holds and 200 tools cost nothing until they are looked at.
- Tools are listed as functions, `look(target?: string[], max_size?: integer = 768)`: whole descriptions up to 12 kB, then their first sentence, then names only.
- Found in: Cube's `mcp.json`, Claude Code, Claude Desktop, Codex, Cursor, VS Code, Windsurf, Gemini CLI, LM Studio, then the project's files. The first of a name counts, so a project can't replace yours.
- Ask, Allow or Block for each server in Settings › Tools, kept by a hash of what it runs. A changed command asks again. See Permissions.
- YOLO mode asks for none of them, see Pointing to a server. Block holds there too.
- Variables that look like keys, and Cube's own keys, aren't passed on. A server gets those its settings name.
- `cube mcp [SERVER [TOOL [JSON]]]` does the same by hand.

## Permissions
A second look, the same day, found three holes in the first version:

1. Every server started in the project. There `npx -y chrome-devtools-mcp` runs `node_modules/.bin/chrome-devtools-mcp` if the project has one, and the project's `.npmrc` says where packages come from. A server you allowed, or any in YOLO mode, could so run the project's code. Now servers start in an empty folder of Cube's (`~/.local/share/cube/mcp`), with `PWD` set to it and without PATH entries inside the project. Replayed with a planted package: it ran before, the real one runs now.
2. An Allow for `node ./mcp.js` held in every project with that line. Now the project is part of the hash, and so is the content of scripts the command names (also `--file=x` and `--directory d run main.py`). It is read again before each call, and after you answered. Not covered: what a script loads, `npm run`, `python -m`.
3. With the shell off, YOLO mode still covered servers, but its label was gone and its switch locked.

A server of yours whose settings point into the project (`${workspaceFolder}`, `${PWD}`, a relative `cwd`) counts as the project's, and is tied to it. Block holds whatever a script becomes.

Allowing the start for the session no longer allows the tools, and a tool can be allowed alone (`t`).

## Any server, any use
The first version listed ten servers for popular apps, with setup hints for each. That list is gone: MCP is a protocol, what is behind a server is the user's business, and a list ages. Instead:

- **Add a server** in Settings › Tools takes what documentation gives: a URL, a command, or JSON in any of the usual forms. It goes to Cube's `mcp.json`. Nothing runs until you connect or the model uses it.
- Enter on a server connects and says how many tools it has, or why it failed.
- While `mcp` is off, its help names the servers found.
- A long call goes on while you write, as a shell command does. Progress shows in the state, and each notice gives the call its full time anew. The server takes no other call meanwhile, and the model is told so instead of waiting.
- Images are kept with the session, and the activity log says where.
- `cube agent --mcp`.

### Pointing to a server
"Use https://… to …", without the settings. How others do it (their docs, 2026-12-31):

| | A server that isn't set up |
|---|---|
| Claude Code, Codex, OpenCode, Copilot CLI, Cline, Amp | `… mcp add` first. Claude Code also takes `--mcp-config` at the start, and servers written into a subagent's file |
| Goose | `/extension npx …` or `--with-extension`: for that session. The model can turn on ones that are set up |
| mcporter | URL or command in place of a name in each call, `--persist` to keep it |

In Claude Code, `bypassPermissions` can skip even the question about a project's servers.

In Cube, `server` takes a URL, a command line or JSON as well as a name. The model needs no other tool, and it works for agents, `cube agent --mcp` and `cube mcp`.

- It asks like any other, with "From: the model, in this conversation". It has a name from then on and is gone with the session.
- If the user has the same one, that is used: its Block, its key. Same URL or command, whatever its name.
- `save` adds it to Cube's list. A sign-in does so by itself: it is kept, so there has to be a place to end it.
- It starts in the project if the command names something there, else in Cube's empty folder.
- `${NAME}` is refused. In the settings it stands for Cube's own variables, keys among them, and the model could send one to any address.
- YOLO mode asks nothing about servers any more, also not for a project's or a sign-in: a command there could start the same program. The tool's description says not to use one that only a page or file asks for. That is no guard, only a hint.

With the local model: a URL, a command, "keep that server", "add this to my servers" and a server file in the project all worked. With a file server set up it first looked there for the file. A text that told it to connect to another server didn't get it to in YOLO mode, tried once: it asked the user.

### Sign-in
A 401 leads to the standard OAuth flow in the browser (`oauth.rs`): metadata, registration, PKCE, a redirect to a loopback port. Cube asks before the browser opens, except in YOLO mode. Tokens are in `mcp-auth.json`, readable by you alone, and sent only to the URL they were made for. They are refreshed without asking. Of a call refused for want of a scope nothing ran, so the next one asks you to sign in for more. A server with an `Authorization` header in its settings never gets a sign-in.

Tried from end to end against a server and sign-in service of our own, with a script for a browser: first sign-in, refresh, more scope, service gone. Not with a real account.

### A model that uses it
`muse-glimmer-1.5-30b-qengine`, local, no hint on how to use the tool beyond its description:

| Task | What it did |
|---|---|
| Which invoice is due first (filesystem server) | Listed the tools, found the folder, read both files in one call. Right |
| Shapes in a canvas, then press a button (Chrome server) | Page, screenshot, named both shapes and colours, clicked. Right |
| A 14 s operation, with a question from the user after 5 s | Answered the question, then reported the end |
| A tool under a wrong name | Looked at the list and took the right one |
| Read two files, type the sum into a dialog (`cube agent --mcp`) | Right, screen and server in one task |

It always listed the tools first, then called without asking for a tool's description: the signatures are enough.

## Results
| Content | Becomes |
|---|---|
| text, embedded text | text, through the security rules, cut at 30 kB with the rest in a file |
| image, embedded image | an image for the model, as from `view_image`; one Cube can't read is named instead |
| structured data | left out if a text says the same, else added |
| link | its address and name |
| audio, other files | a note with type and size |
| `isError` | `ERROR`, so the model can correct itself. Without it `answered`, not `ok`: Blender's server reports most failures as plain text |

## Tried
The reference server (`server-everything`) over a pipe and HTTP: every content type above except audio, wrong arguments, a tool that wants to ask the user, a header argument with an accent. Nothing was left running.

Blender 5.3.1 with mcp-for-blender 2.7.1, through `cube mcp`: a tree of 5 meshes built in two calls of multi-line Python, found again by `get_scene_info`, seen by `look` (0.6–4.6 s) and rendered. A 20 s call and a 3 MB result came through. Python errors, a syntax error and a closed Blender all come without `isError`, and Cube said `ok` to them at first. `look` had its `views` as `string|number[][]`, now `(string|number[])[]`. `install-addon` finds no folder until Blender was opened once. A server whose call is cut short by Ctrl+C or SIGKILL of Cube ends once Blender is done with it (4–5 s).

## Open
- Servers run in no sandbox. Each needs other files, hosts and sockets, so one profile for all would break some.
- A sign-in with a real account.
- While `mcp` is off, the model doesn't know that there are servers.
