# Contributing to Eve

Bug reports, fixes and documentation improvements are welcome.

## Report a bug

Open an issue with what you ran, what you expected and what happened. Include
the output of `eve --version` and `eve doctor`. Both work offline. Check
anything you paste for keys and private paths first, session exports above all.

For a security problem, follow [SECURITY.md](SECURITY.md) instead.

## Make a change

1. Read [docs/development.md](docs/development.md) for the toolchain and
   [AGENTS.md](AGENTS.md) for the rules that catch people out.
2. For a new feature, open an issue first. The plugin protocol is frozen, and
   new behavior needs tests with it.
3. Build with `cargo build -p eve-cli --locked --offline`. Browser files in
   `dist/web/` are embedded in the program, so rebuild after editing them.
4. Run the checks before you send the change:

   ```sh
   timeout --kill-after=5s 5100s bash scripts/verify.sh
   timeout --kill-after=5s 9000s bash scripts/test-gates.sh
   ```

   The first covers formatting, lints, tests and the oldest supported Rust
   version. The second checks that those gates fail when they should. The
   limits are upper bounds, not expected times.

## Find your way around

| Path | What's there |
|---|---|
| `crates/eve-core` | Journal, events and the agent loop |
| `crates/eve-cli` | The `eve` program, including the web server |
| `crates/eve-provider` | Model providers |
| `crates/eve-plugin-api` | The plugin protocol |
| `dist/web` | The browser companion |
| `docs` | [Documentation index](docs/README.md) |

Don't clean `dist/` or `vendor/`. Despite the names, both hold files the build
needs.

## License

Contributions are accepted under the [MIT license](LICENSE). Code you bring in
must be under a permissive license too.
