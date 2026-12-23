# Agent control plane v0

Eve's command center begins with an inspectable inventory. The web companion
exposes `GET /api/v0/agents` as `eve/web-agents-v0`.

The inventory has two scopes.

- `global` entries are well-known local CLIs discovered on `PATH`. Discovery
  checks for an executable file and never launches the program.
- `project` entries are named Eve agents under `.eve-chat/agents`. Their brief
  is validated by the existing agent index. Invalid definitions remain visible
  with the reason they cannot run.

The current inventory is observational. It does not import credentials, start
processes, select a model, or grant authority. A later adapter contract will
add those actions with an explicit profile, working directory, approval policy,
and durable run record.

The next control-plane increment can add an adapter descriptor for one CLI.
That descriptor must state its launch command, input/output protocol, stop and
resume behavior, profile binding, and file-attribution limits before Eve can
run it from the command center.
