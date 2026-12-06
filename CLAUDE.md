# Working in this repo (mySlyy/slyyd)

`slyyd` is the DART's server. One Rust binary, one job: be the only thing a
device talks to, and drive upstream `pi`.

**The hub is authoritative on anything cross-repo**
([mySlyy/.github](https://github.com/mySlyy/.github), ADR 0001). Read
[`docs/slyyd/spec.md`](https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md)
before changing behaviour, and cite its requirement IDs as `slyyd M2`, not bare
`M2` — the hub register reuses the same letters for different things.

## Two rules that decide most questions

1. **≤ 1000 kB, enforced** ([ADR 0013](https://github.com/mySlyy/.github/blob/main/docs/adr/0013_slyyd_size_budget.md)).
   `scripts/size-check.sh` fails the build above it. **State the KB delta in
   every PR.** No async runtime, no Rust TLS stack, no `serde`: threads, the OS's
   `libssl` and `libsqlite3` via `dlopen`, and the codecs shared with
   slyy-haven's `haven-core`. `deny.toml` enforces it; adding a banned crate
   needs an ADR, not a review comment.
2. **`pi` is upstream and unmodified** ([ADR 0012](https://github.com/mySlyy/.github/blob/main/docs/adr/0012_dart_is_slyyd_and_upstream_pi.md)).
   Drive it only through its public interfaces: `--mode rpc` (JSONL on stdio),
   `mcp.json`, `models.json`, `--tools`, system prompt files. No fork, no
   patches, no Slyy code inside `pi`. A `pi` upgrade is a package swap after the
   RPC contract test passes. **Only `pi` calls model providers** — `slyyd` never
   does (hub I-27).

## Boundaries that are security, not style

- `pi` runs as its own OS user. It cannot read `slyyd`'s data directory, keys or
  device registry, and reaches the network only through `slyyd`.
- Identity never comes from a request field: it comes from the device token
  `slyyd` itself issued.
- Every data-source write is an approval-gated `slyyd` MCP tool. `pi` asks no
  approval of its own, so the OS user and the tool allowlist are the boundary.
- A paired device gets no `terminal` scope by default
  ([ADR 0007](https://github.com/mySlyy/.github/blob/main/docs/adr/0007_terminal_owner_opt_in.md)).
- Secrets, prompts and content never reach logs.

## Contracts are generated, never hand-written

`contracts/racp.v1.schema.json` is vendored; `contracts/hub_ref` pins its hub
commit; CI re-hashes one against the other. To change the wire, change the hub
first and merge there, then re-vendor and bump the pin here (hub ADR 0002,
0006). The TypeScript RACP server in slyy-desktop (`packages/racp`,
`packages/agent-host`) is the **behavioural reference and its tests are the
conformance list** — port those tests, don't invent new ones from the schema.

## State of the repo

Seeded, not yet building. `README.md` lists the four things standing between the
seed and a green Rust CI job. Until they are done the Rust job is red on
purpose; the contract job passes.

## Conventions

- Hand-written parsers on a trust boundary get a fuzz target from day one, as in
  slyy-haven.
- Link every cross-reference to another document so a reader can jump both ways;
  hub documents get absolute GitHub URLs from here.
- Cite evidence as `path:line` when a claim is about code.
