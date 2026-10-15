# Default loadout bundle

The named set of first-party plugins a fresh `eve` install ships:
core + fs, bash, git, provider, and skills (the terminal surface draws
through `eve-cli`, not a loadout member).

- Definition: [`default.json`](default.json) — machine-readable, versions
  pinned to the workspace crates. The `subprocess` members speak
  the same protocol v0 ABI third-party plugins use, and the bundle
  conformance gate proves it; the `library` members are linked into
  `eve` and are not replaceable through the protocol.
- `kind = "library"` members are crates the `eve` binary links
  (version-pinned only). `kind = "subprocess"` members are spawned
  binaries (version-pinned **and** ABI-checked).
- `args` placeholders: `<root>` is the runtime workspace root
  (`eve-fs` takes one absolute root argv); `<git-binary>` is the
  PATH-resolved `git` the host passes to `eve-git`.

Verify:

- `eve plugin loadout` prints the bundle with resolved binary paths.
- `cargo test -p eve-m0 --test loadout_gate` runs the bundle gate:
  manifest pins match the workspace, every subprocess member passes
  protocol + lifecycle checks, and a clean-profile mocked coding
  session calls the real `eve-fs` through the ABI with no extra
  config, then resumes. MCP/resume/headless-web agreement patterns
  stay covered by `m2_gate`; MCP servers are not loadout members.
