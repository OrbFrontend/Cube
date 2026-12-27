# 84: One way to write to the user

Date: 2026-12-27. Box: Linux, KDE Plasma. Model: muse-glimmer-1.5-30b-qengine on a local server, always-on mode, tool choice not sent.

## Report
- The model stopped halfway through a request to go through a page and comment. Its last text said it would keep scrolling.
- Replies came in pairs that said the same thing in other words.

## Cause
Text outside tools was shown to the user (lab 44), and so was the message of `tell`. The model used both.

- It wrote its answer in words, was asked again for a tool call, and repeated the answer in `tell`. Only an exact copy was hidden.
- `tell` gave the screen back and made no look due, so it ended the turn. Neither its description nor its result said so. The model's reasoning showed that it meant to go on after it.

## Built
- `tell` is gone, from Settings › Tools too. The model's words are the reply. Beside a call, the call goes on. Alone, they hand the turn to the user, in one request (`Client::reply`). A wake, command or agent still brings the model back.
- Only an empty, cut-off or circling reply is asked for again. Words that broke off aren't kept beside the full ones.
- `end` is gone too: it was a second way to finish. Words alone end a watch as well: told that the download was done, the model never called `idle` to stop it (0 of 4), and Cube would have gone on looking. To report and keep watching, it writes beside `idle` with `watch`. A `wake` with minutes 0 cancels the timer. The `ended` state stays for a rewound conversation, and the log kind for older sessions.
- Where the request forces a call (Tool choice Required, or an extra field), words alone can't come. There, and only there, the model gets `tell`. It goes through the same code and gives one message.
- A character's face is a tag at the start of a message (`[glad] Hi.`), so comments beside a call have one too. Questions keep their argument.
- The prompt lines this touched say what to do rather than what not to do.
- Sessions are version 3: a turn may have no call. Older builds refuse to open them.

## Replay
`replay_look` on seven made-up conversations, text in place of screenshots:

| Case | Result |
|---|---|
| a question | words alone, 4 of 4 |
| the same with a reminder set | words alone, 4 of 4, and the reminder stays |
| halfway through a page, comment on each section | a comment beside `computer`, 4 of 4 |
| the last section reached | words alone, 6 of 6 |
| the watched download is done | words alone, 6 of 6 |
| one of three watched downloads is done | words beside `idle` with `watch`, 6 of 6 |
| "forget the reminder" | words beside `idle` with `wake` 0, 6 of 6 |

Nothing was asked for twice.

## Not checked
- A live desktop run, other models, and a model's use of face tags.
