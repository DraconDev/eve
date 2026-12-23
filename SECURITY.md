# Security

## Report a problem

Please don't put the details in a public issue.

If the repository's **Security** tab offers **Report a vulnerability**, use
that. Otherwise, open an issue that says only that you have a security report,
and a maintainer will arrange a private channel.

Include the version (`eve --version`), what an attacker needs, and the steps to
reproduce it. Eve has no numbered releases yet, so fixes land on `main`.

## What Eve does and doesn't protect

- **Tools run without asking by default**, with your own permissions.
  `/policy ask` makes Eve ask before each call.
- **Plugins are not sandboxed.** The conformance suite checks that a plugin
  speaks the protocol, not that it is safe.
- **`--sandbox` limits where supported tools can act.** It doesn't contain
  plugins.
- **The browser companion listens only on `127.0.0.1`** and needs the private
  token in the address it prints. Don't share that address.
- **Keys are stored as plain text** in `~/.config/eve/credentials.env`,
  readable only by your user.
- **Journals and exports contain whatever the session read**, which can include
  secrets. Review them before you share them.

Use a container or virtual machine for repositories and plugins you don't
trust. The full rules are in
[docs/design/safety-yolo-v0.md](docs/design/safety-yolo-v0.md).
