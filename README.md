# Ollo

Ollo is an early-stage, self-hosted runtime for persistent autonomous agents. The intended design is model-independent, with explicitly authorized capabilities and durable recovery. See [architecture](docs/architecture.md), [state machine](docs/state-machine.md), [security](docs/security.md), and [roadmap](docs/roadmap.md).

## Current status

This is an incomplete foundation, not yet an autonomous worker. It provides a SQLite agent store, append-only events, action proposals, per-agent capability grants, exact-action approval records, and conservative unknown-outcome recovery. It can make explicitly requested, tool-free model turns through a configurable OpenAI-compatible endpoint and persist their responses and reported usage. Timer and named-event waits persist across restarts; timers currently require an explicit `wake-due` command. Mediated workspace reads and create-only writes are available on Unix after a grant and exact approval. Ollo does **not** yet execute arbitrary commands, run a scheduler service, or meet the research demonstration acceptance test. A single Ollo process may open the database at a time; CLI access is unavailable while another process owns it.

## Development

Requires Rust and Cargo. Run the deterministic tests with:

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
cargo build --offline
python tests/mock_provider.py  # binds a local loopback port
```

A local state-management example (no model calls or tool execution):

```sh
mkdir -p /tmp/ollo-example/workspace
cargo run -- --db /tmp/ollo-example/state.db create \
  --workspace /tmp/ollo-example/workspace --objective 'Prepare a report'
cargo run -- --db /tmp/ollo-example/state.db list
```

All CLI output is JSON. Use `ollo --help` for commands. `configure` stores a provider endpoint, model, credential environment-variable name, response limit, timeout and maximum call count. `ask` makes one model request, using the agent objective and previous successful conversation; it does not run an autonomous loop or tools. Credentials are read from the named environment variable at request time and are not stored in configuration. Agent records, model messages and action arguments may contain sensitive information; protect the database and backups. The call-count limit is not a dollar or token spending cap.

Implementation tasks live on the ARF branch in `.arf/specs/`. Run `arf spec list` and `arf spec show roadmap` to inspect them. Specifications describe intended behavior; they do not imply a feature is implemented.

## Workspace reads

The `workspace.read` tool reads at most 8 KiB of UTF-8 from a regular file in the agent's workspace. Grant `workspace.read`, request a relative path with `workspace-read-request`, approve the exact action using its hash, and run `workspace-read-execute`. The result is stored in the action journal and may contain sensitive data. Reads use a directory-relative capability, reject path traversal, final symlinks and multiply linked files, and verify the workspace directory identity. Existing agents created before workspace identity tracking must be explicitly rebound with `pin-workspace` before using this tool. Rebinding changes the policy revision.

The `workspace.write_new` tool creates a new file of at most 8 KiB and never replaces an existing path. Grant `workspace.write_new`, use `workspace-write-new-request`, approve its exact action, then use `workspace-write-new-execute`. Content is included in the action journal and can appear in shell history or process arguments if passed on the command line. A successful result records the file's byte count and SHA-256. An error after dispatch is treated as an unknown outcome: inspect the destination and the workspace's `.ollo-write-ACTION_ID` staging file before reconciling. A crash can leave that staging file behind. Hard linking and directory synchronization must be supported by the workspace filesystem; unsupported or cross-filesystem destinations fail conservatively.

These are mediated filesystem operations, not process or network isolation. They assume no hostile concurrent process can mutate the workspace; Ollo does not yet enforce this with an OS sandbox. Filesystem operations can block on an unhealthy filesystem; there is no enforced I/O timeout. Arbitrary commands and overwriting existing files remain unavailable.

## Local capability experiment

Ollo includes an in-process `text.report` capability with two deterministic providers. This is a local experiment, not a general plugin system or an autonomous organization. Each request still requires an operator-owned `text.report` grant and an exact-action approval. After approval, `capability-execute` runs the pinned provider and journals its result; use `actions` and `logs` to inspect the evidence. A request key is scoped to the agent and cannot be reused with different text. Unknown outcomes require reconciliation; the experiment does not fail over after dispatch.

```sh
ollo --db state.db capability-list
ollo --db state.db grant AGENT_ID --tool text.report
ollo --db state.db capability-request AGENT_ID --request-key sample --text 'hello world'
ollo --db state.db actions AGENT_ID  # obtain action ID and exact action_hash
ollo --db state.db approve AGENT_ID ACTION_ID --action-hash HASH --expires-at FUTURE_UNIX_TIME
ollo --db state.db capability-execute AGENT_ID ACTION_ID
ollo --db state.db logs AGENT_ID
```

Providers are trusted code compiled into Ollo; no sandbox is involved. Their availability is currently a local selection input, not a health check. Costs, timeout enforcement, dynamic registration, external operations, and organizations remain unimplemented. See [capability design](docs/capability-architecture.md).
