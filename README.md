# Eve

**A coding agent that runs on your machine and keeps a full record of its
work.** Give it a task in the browser or the terminal. It reads, edits and runs
commands in your project, and records every step in a journal you own.

![Eve fixing a failing test: the request, each tool call, and the reply](docs/art/web-chat.png)

*The interface running a real edit and test. The model's replies are scripted
for this picture.*

## Why Eve

- **Ask about a whole session at once.** `/recall` sends the complete
  transcript to the model in one request. If it doesn't fit your budget, Eve
  refuses and says so; it never quietly trims.
- **Every chat is a durable local journal.** Prompts, replies, tool calls and
  results are saved in order. You can search them, branch from any turn, and
  recover edits.
- **Bring your own model.** Eve knows 21 providers, including Anthropic,
  OpenAI, Gemini, OpenRouter and local servers such as Ollama. No Eve
  account and no telemetry: the network is used only by the models, plugins
  and commands you choose.
- **Use it where you work.** One Rust program provides a browser companion, a
  fullscreen terminal, a plain prompt, and one-shot runs for scripts.

Eve is an early project: version 0.1.0, built from source, tested on Linux.

## Install

You need Linux, [Rust](https://rustup.rs), a C compiler and Git. All dependencies are in the
repository, so the clone is large (about 560 MB).

```sh
git clone --depth 1 https://github.com/DraconDev/eve.git
cd eve
bash dist/install-local.sh "$HOME/.local/eve"
export PATH="$HOME/.local/eve/bin:$PATH"
```

Add the last line to your shell profile to keep it.

## First task

```sh
cd ~/your-project
eve
```

Your browser opens. Choose a provider, paste a key, pick a model, and describe
what you want done. The key is stored in `~/.config/eve/credentials.env`,
readable only by you.

![First run: connect a provider](docs/art/web-first-run.png)

To look around first, `eve web --demo` runs the same interface with a local
echo and no model. If something won't start, `eve doctor` checks the
installation offline.

## Before you let it loose

**Eve runs tools without asking by default**, including shell commands and file
edits, with your own permissions.

- To approve each call, run `/policy ask` in a session, or choose Ask under
  **Settings → Tools & approvals**.
- To block a tool by name, list it under `policy.deny_tools` in your config.
- To let commands write only in your project, run `/sandbox project` in a
  session, or put `policy.sandbox = project` in `~/.config/eve/config` for
  every session, the browser's included. It needs Linux and guards against
  accidents: the network stays open and most files can still be read.
  [What it holds back](docs/design/exec-sandbox-v0.md#project-for-everyday-work)
- `eve exec --sandbox read-only` refuses changes for a one-shot run.
- Plugins run with your permissions and are not sandboxed. Use a container or
  virtual machine for code you don't trust.

[How approval and trust work](docs/design/safety-yolo-v0.md)

## Ways to run it

| Command | What it does |
|---|---|
| `eve` or `eve web` | Browser companion on `127.0.0.1` |
| `eve tui` | Fullscreen terminal interface |
| `eve chat` | Plain line-by-line prompt; on a terminal it lists each step as it finishes |
| `eve exec "<prompt>"` | One prompt, one result, for scripts |
| `eve recall "<question>"` | Ask about a saved session |

A bare `eve` on a terminal (stdin and stdout both tty) starts the local browser
companion and opens its private loopback address. If no tab appears, copy the
whole printed address, including the part after `#`. Set `EVE_NO_OPEN=1` to
stop it opening a tab. `eve chat`, a pipe, a redirect, and a script run the
line-oriented prompt loop.

`eve --help` shows the main commands, and `eve help --all` lists every one.

## Let Eve use your browser

Eve can work with tool servers (MCP), such as a relay that controls the
browser you are signed in to. Save one, then turn it on in a project:

```sh
eve mcp add browser -- /full/path/to/node /full/path/to/server.mjs
eve mcp on browser
```

Or open **Settings → Browser & tool servers**, which also lists servers you
already use in Pi. A server runs with your permissions and is off until you
turn it on for a project.

## Work toward a goal

Tell Eve what should be true when it is done, and it keeps going until that
holds. In the browser, open **+ → Work toward a goal**. In a terminal:

```sh
eve exec --goal "Make the parser accept empty files.
Check: cargo test -p parser"
```

Or in `eve chat`: `/goal start Make the parser accept empty files. Check: cargo test -p parser`

Each time Eve stops, it runs your check command and a separate read-only
session compares the goal with the files. If something is missing, Eve goes
back to work, for up to 8 rounds per message. It pauses when it needs you.

In any chat, Eve can also send up to four read-only helpers to search at the
same time, and in the browser it can ask you to pick between answers.
[Goals, helpers and questions](docs/design/goals-helpers-questions-v0.md)

## Recall

```sh
eve recall "which file is behind the most failures?"
eve recall --context summary "what are we working on?"
eve recall --baseline summary "what changed the design?"
```

The first reads everything and cites journal entries by number. The second
compresses the session first and reports how much survived. The third does
both, so you can compare the answers. `--dry-run` measures a session without
sending anything.

## Background tasks

The optional board hands a task to a worker, links it to the request it came
from, and holds the result for review.

![Workers and tasks](docs/art/web-board.png)

## Learn more

- [Documentation index](docs/README.md)
- [Write a plugin](docs/community/plugin-guide.md)
- [How Eve compares with Pi, Claude Code, Codex CLI, Aider, OpenCode and
  Goose](docs/research/cli-capability-comparison.md)
- [Contributing](CONTRIBUTING.md) and [reporting a security
  problem](SECURITY.md)

## License

[MIT](LICENSE)
