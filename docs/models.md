[Cube user guide](README.md)

# Models and costs

Press **Tab** in Cube and open **Model**. The **Endpoint** is the server that receives your requests. The **Model** is the model that server runs for you. For desktop tasks, choose one that understands screenshots and can call tools.

## Choose a provider

Cube offers **llama.cpp** at `http://localhost:8080/v1` by default. If you use it, start the server and load a model first. For another local server, such as Ollama or LM Studio, use the OpenAI-compatible URL your server provides.

To use a hosted provider, **enter its URL yourself**. These are the addresses Cube recognizes.

| Provider | Endpoint to enter | Optional key variable |
| --- | --- | --- |
| OpenAI | `https://api.openai.com/v1` | `OPENAI_API_KEY` |
| Anthropic | `https://api.anthropic.com/v1/messages` | `ANTHROPIC_API_KEY` |
| Google AI Studio | `https://generativelanguage.googleapis.com/v1beta/openai` | `GEMINI_API_KEY` |
| OpenRouter | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` |

1. Select **Endpoint** and press **Enter**. Replace the URL and press **Enter** to save. **←** and **→** cycle through llama.cpp and addresses you’ve added.
2. Check the address before adding credentials. Open **API key**, paste your key and press **Enter**. Leave this blank if your local server accepts requests without a key. Cube expects a key for remote servers.
3. Open **Model**. Type to search, use **↑** or **↓** to select a match and press **Enter**. If there are no matches, **Enter** saves exactly what you typed.
4. Press **Esc** twice to return to chat. Use `/model` to switch models at the same endpoint later.

Cube saves one key per URL and separate request options for each model at that URL. To remove a saved key, submit a blank **API key**. To remove a custom endpoint and its saved settings, highlight **Endpoint**, press **Del** and review the confirmation.

## Use SkyCUA

**This is early, and for most people a better model is worth waiting for.** On a single 24 GB card each step takes several seconds, and the model makes mistakes you have to catch. An ordinary model that reads images and calls tools does more in Cube today.

[SkyCUA](https://github.com/Accio-org/SkyCUA) is an open model that **only acts on the screen**. It has its own server, `skycua-serve`, and doesn’t work through llama.cpp, Ollama or other chat servers. Other computer-use models work like any model in Cube if they read images and call tools through an OpenAI-compatible or Anthropic API. Cube doesn’t support other formats yet.

1. Start `skycua-serve`. The full model needs about 54 GB of GPU memory. From Cube’s source, [`lab/probes/skycua/serve.py`](../lab/probes/skycua/serve.py) runs it in 4 bits on one 24 GB card.
2. Set **Endpoint** to `http://localhost:8000/v1/cua/act`. The model is filled in.
3. Turn on **computer** in **Settings › Tools** and set **Borrow cursor** to **On**.
4. Open the app you want worked on and write what to do. Cube starts at once, in the window in front.

**Watch it and correct it.** Write what’s wrong, such as “no, the other one”. Cube drops the step SkyCUA is deciding on and goes on with your correction. Pausing and your own mouse and keyboard work as with any model.

| What to expect | Why |
| --- | --- |
| No answers to questions | It replies only when it’s done, stuck or needs you. |
| Your last four messages count | Say again what matters from earlier ones, or start a new session. |
| It stops and waits for you | After four steps in a row that change nothing. Write what to do instead. |
| “Done” when it isn’t | It can report success without checking. Check the result, above all where it’s hard to undo. |

**To have it reason when it’s unsure or stuck**, enter `{"mode": "skycua_dual"}` in **Settings › Model › Extra fields**. It gets a little more right, but in 4 bits such a step takes 10 to 90 seconds. Write or pause to cut it short.

If steps feel slow, set **Borrow cursor** to **On** rather than **Human-like**.

Shell, MCP, skills, agents, images and attached files aren’t available with it, nor is `cube agent`. The server has no password, so keep it on your own computer.

## If the model doesn’t answer

| Symptom | What to check |
| --- | --- |
| Connection refused | If the URL starts with `localhost`, check that your server is running and the port matches. If you meant to use a hosted model, enter its URL above. |
| Model list unavailable | Verify the URL and key. If the server doesn’t list models, enter the model ID manually. |
| Chat works but `cube agent` fails | Single tasks ignore model environment variables. Save the endpoint, key and model in Settings. |
| Provider rejects the request | Check support for images and tools. Highlight any options you changed, such as **Temperature**, **Max output tokens** or **Extra fields**, and press **Del** to reset each one. |
| Cube waits after several requests | Check the **State** line and [hourly budget](#manage-costs). |

## Manage costs

**Settings › Hourly model budget** starts at **$0.50**. In `cube` and `cube ambient`, Cube waits when reported costs over the last 60 minutes reach the limit. Use **←** or **→** to change it. Zero removes the limit.

**Actual charges can be higher.** A request can take you over the limit. “Spend unknown” means the provider hasn’t reported costs. A **+** after the hourly amount means Cube stopped a reply before it received the cost. Check your provider’s usage page for charges.

- Turn off **Suggest messages** to skip the extra request Cube can make after a reply to draft your next message.
- [Space out screen checks](using-cube.md#know-when-cube-looks-and-acts) to reduce requests while Cube watches a window.
- [Background agents](using-cube.md#use-background-agents) make their own requests. Agents wait when **total reported spend**, including Cube’s own requests, reaches 80% of the hourly budget. With the default budget, that’s $0.40.
- For `cube agent`, use [`--steps`](command-line.md#run-one-task) to limit model turns. The hourly budget applies to ongoing conversations.

## Set the reasoning effort

In **Settings › Model**, select **Reasoning effort** and use **←** or **→**. Or type `/effort` in the message box and pick a level from the list; it sets the same option at once. Higher effort can increase latency and cost. **Provider default** leaves the choice to the server. The level in use is next to the model’s name at the top of the screen, except with **Provider default**.

| Protocol | Levels Cube offers |
| --- | --- |
| OpenAI-compatible | none, minimal, low, medium, high, xhigh. Press **Enter** to type a custom level. |
| Anthropic | low, medium, high, xhigh, max |

If a model rejects a level, Cube tries lower levels first, then higher ones, then the provider default. Check **Activity** for the fallback. The choice is saved, so it stays after a restart. Cube leaves any effort you set in **Extra fields** unchanged.

## Set a different model for background agents

Agents use Cube’s model by default. Open **Settings › Subagent model** to choose another endpoint, model or request options. A different provider can receive the work you delegate. To use Cube’s settings again, highlight **Subagent model** on the main Settings page and press **Del**.

## Use environment variables

For `cube` and `cube ambient`, saved settings take priority. Cube fills in missing values as follows.

- **Endpoint** comes from `CUBE_LLM_URL`, then the local llama.cpp address.
- **Model** comes from `CUBE_MODEL`, then the provider default if Cube has one.
- **API key** comes from the matching provider variable in the table above, then `CUBE_API_KEY`. That fallback can go to **any active endpoint**, including a local server. It doesn’t apply to an agent using a different endpoint.

If you clear a saved value, Cube can use the environment variable again. `cube agent` uses only saved model settings and the optional `--model ID` override.
