# Working on and using Karajan

Karajan is a Rust application with the `krj` binary. Read [docs/README.md](docs/README.md)
for the design, implemented scope, usage and official Codex references.

## Use Karajan programmatically

- Start with `krj capabilities` and `krj schema`; neither starts Codex.
- Use explicit commands with `--json`, or `krj api --file -` with a versioned JSON request.
- Projects, agents, models, permissions, instructions and complete workflows can
  be configured without the TUI. Read `krj schema configuration` and use
  `krj configuration`, `krj configure --dry-run` and `krj configure`.
- Use `krj orchestrate <project> --message-file - --request-id <unique-key>`.
  Save the returned run ID; retry with the same key and identical message after
  uncertain delivery. Use `krj wait`, `krj tasks` and `krj conversation` to follow work.
- Read the automation guide in [docs/agentes.md](docs/agentes.md#uso-de-karajan-por-otras-ia).
  Use the available API instead of telling a user to perform an action in the TUI.
- Respect the effective Codex permissions. A full-access mode can be configured
  through the API; mandatory human checkpoints imposed by Codex cannot be automated.

## Implementation rules

- Add every new capability to the shared command API and generated schema; do
  not introduce functions that can only be used through the TUI.
- Bump `ipc::PROTOCOL_VERSION` when changing the shared wire contract.
- Keep contracts and state transitions typed. Persist acknowledgments before
  dispatching work. Do not retry uncertain model executions without an idempotency key.
- Verify with `cargo fmt --all -- --check`,
  `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked`.
- Default tests use a fake app-server. Live Codex tests are opt-in, consume usage
  and need an explicit reason to run. Keep documentation to at most five Markdown
  files across the repository; update the existing documents.
