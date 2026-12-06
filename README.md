# slyyd

The DART's server: one Rust binary per user microVM, **≤ 1000 kB**. It is the
only public entry point a device reaches, and it drives upstream `pi` as the
agent loop.

Architecture, decisions and the functional spec live in the hub,
[mySlyy/.github](https://github.com/mySlyy/.github). Git is canonical there
(hub ADR 0001); this README does not restate it.

| | |
| --- | --- |
| Functional spec | [`docs/slyyd/spec.md`](https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md) — requirement IDs (E, D, C, M, P, A, W, T, U, Q, K, R), size budget, build order |
| What the DART runs | [ADR 0012](https://github.com/mySlyy/.github/blob/main/docs/adr/0012_dart_is_slyyd_and_upstream_pi.md) — `slyyd` + upstream `pi`, unmodified |
| Size budget | [ADR 0013](https://github.com/mySlyy/.github/blob/main/docs/adr/0013_slyyd_size_budget.md) — no async runtime, OS TLS, codecs shared with `haven-core` |
| Why this repo exists | [ADR 0004](https://github.com/mySlyy/.github/blob/main/docs/adr/0004_slyyd_own_repo.md) — extracted from slyy-desktop `crates/host-core` |
| Lineage and licence | [ADR 0010](https://github.com/mySlyy/.github/blob/main/docs/adr/0010_lineage_and_licences.md) |
| Repo brief | [`docs/handoffs/slyyd.md`](https://github.com/mySlyy/.github/blob/main/docs/handoffs/slyyd.md) |

## State: seeded, does not build yet

This repo was seeded on 2026-12-06 from slyy-desktop `crates/host-core` with
`git filter-repo`, so blame survives: 807 commits, back to the first commit that
touched the gateway. **Nothing has been slimmed yet**, so the Rust CI job is red
on purpose. What has to happen before it is green (spec S1):

1. **Replace the banned crates.** The seeded code pulls `tokio` (full),
   `tokio-rustls`, `tokio-tungstenite`, `rusqlite` (bundled), `reqwest`, `ring`,
   `serde_json`, `regex` and `mimalloc`. `deny.toml` bans all of them. The
   replacements are threads, the OS's `libssl` and `libsqlite3`, and the codecs
   shared with slyy-haven's `haven-core`.
2. **Drop the desktop-only modules.** Window state, keyboard, computer use, data
   relocation, plugin UI and the rest of the desktop surface do not belong in the
   DART and are most of the 13.2 MB the binary weighs today.
3. **Fix the one test that reaches outside this repo.** `crates/host-core`'s
   `racp_constants_match_shared_contract` reads
   `../../packages/shared/src/racp.ts`, which only exists in slyy-desktop. It
   should check the vendored `contracts/racp.v1.schema.json` instead.
4. **Rename the crate.** It is still `pi-desktop-host-core` (hub I-08).

Only then do the measurements in ADR 0013 mean anything. The first real task is
to record what the gateway alone weighs once extracted, which decides how much
of the rewrite the budget actually forces.

## Contracts

`contracts/racp.v1.schema.json` is vendored from the hub and
`contracts/hub_ref` pins the hub commit it came from. CI re-hashes the vendored
copy against that pin. Generated types are produced by the hub's
`gen_contracts.py`; never hand-edit them, and never edit the vendored schema —
change it in the hub first (hub ADR 0002).

## Build

```sh
cargo build --release          # target/release/slyyd
scripts/size-check.sh target/release/slyyd    # the 1000 kB gate
cargo test --workspace
```

Licensed under the [GNU LGPL-3.0-or-later](LICENSE), inherited from PI-Desktop
through slyy-desktop (hub ADR 0010).
