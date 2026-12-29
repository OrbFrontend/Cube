[Cube user guide](README.md)

# Models and costs

Press **Tab** in Cube and open **Model**. Use **↑** and **↓** to move between settings. Cube saves your choices as you make them.

## Choose a provider

On **Endpoint**, press **←** or **→** to select a preset. To use a different OpenAI-compatible or Anthropic server, press **Enter**, replace the URL and press **Enter** again.

| Where you run the model | What to choose |
| --- | --- |
| Hosted provider | Select OpenRouter, Anthropic, OpenAI or Google AI Studio. Enter the provider’s key under **API key**. |
| On this computer | Start your server and load a model. Pick Ollama, LM Studio or llama.cpp. Check that the address and port match your server. Leave the key blank if the server accepts requests without one. |

Check the endpoint before entering a key. Cube saves one key per endpoint and uses it for all models there. To delete a saved key, open **API key** and submit an empty value.

Open **Model** in this panel and type to search the list. Select a model and press **Enter**. If there’s no match, enter the exact model ID your server accepts. For desktop work, choose a model that understands screenshots and can call tools. Use `/model` in chat to switch models at the current endpoint.

**If a model rejects a request**, check that it accepts images and tools. If you changed request options such as **Temperature** or **Max output tokens**, select each changed option and press **Del** to reset it. Cube remembers options for each model at each endpoint.

## Set the reasoning effort

In **Settings › Model**, highlight **Reasoning effort** and press **←** or **→**. More effort can help with hard tasks, but replies take longer and cost more. **Provider default** leaves the choice to the provider.

| Endpoint | Levels |
| --- | --- |
| OpenAI-compatible | none, minimal, low, medium, high, xhigh. If your provider has another level, press **Enter** and type it. |
| Anthropic | low, medium, high, xhigh, max. |

Few models support every level. If yours rejects one, Cube uses the next lower level it accepts, or the next higher if there is none. If it accepts none, Cube leaves the choice to the provider. An **info** entry in **Activity** says what Cube uses instead. Your setting stays as it is, so Cube tries it again the next time you start it. To stop that, choose the level named in the entry.

Cube doesn’t adjust an effort you set under **Extra fields**. If the provider rejects it, you see the error.

## Set a different model for background agents

Open **Settings › Subagent model** to choose an endpoint, model or request options for [background agents](using-cube.md#use-background-agents). If you choose another provider, the work you delegate can be sent there. To restore Cube’s choices, highlight **Subagent model** in Settings and press **Del**.

## Manage costs

- **Hourly model budget** starts at $0.50. In always-on mode, Cube waits when costs reported over the past 60 minutes reach the limit. Use **←** or **→** to adjust it. Zero removes the limit.
- **Suggest messages** makes an extra short request after a reply. Switch it off to skip those requests.
- Increase **Minimum time between looks** to space out screenshots. Once you’re idle, Cube can still look right after a step that changed the screen. Increase **Look interval while you’re busy** for less frequent looks while you type or use the mouse. See [when Cube looks](using-cube.md#know-when-cube-looks-and-acts).
- Each background agent makes its own requests. Agents together can use up to 80% of the hourly budget.

**Only reported costs count.** If Cube shows “spend unknown”, check usage with your provider. A “+” after the hourly amount means Cube stopped a reply before the provider reported its cost. Actual spending may be higher. For a single `cube agent` task, use [`--steps`](command-line.md#run-one-task) to limit model turns.

## Use environment variables

For `cube` and `cube ambient`, saved settings take priority. For values you leave unset, Cube can use the following variables.

| Variable | Purpose |
| --- | --- |
| `CUBE_LLM_URL` | Endpoint URL. The default is OpenRouter. |
| `CUBE_MODEL` | Model ID for Cube. |
| `OPENROUTER_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` | Key for the matching provider. |
| `CUBE_API_KEY` | Fallback key for Cube’s active endpoint. Check the URL before switching providers with this variable set. |

**If chat works but `cube agent` reports a missing key or model**, save the endpoint, key and model in **Settings › Model**. Single tasks ignore these environment variables. Use `--model ID` to override the saved model for one task.
