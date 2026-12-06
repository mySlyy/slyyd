The DART's perimeter: it terminates the device connection, applies the RACP-WS
upgrade checks, throttles credential failures and relays frames to the agent
side on loopback. It stores nothing — no tokens, no database, no session state.

Install on a DART VM:

```sh
curl -fsSL https://raw.githubusercontent.com/mySlyy/slyyd/main/scripts/install.sh | sh
```

Verify before running it if you prefer: the script is attached to every release
and listed in `SHA256SUMS`.

**What works:** `/healthz`, the upgrade perimeter (path, subprotocol, token
shape, Origin allowlist, `Host` match, no credential in the URL), the per-IP
credential throttle, the connection cap, and the text-frame relay both ways
with pings and close propagation.

**What does not, yet:** server-side TLS, so a non-loopback listener is refused
— bind loopback until the libssl work lands (spec E1). The RACP server itself,
devices and pairing, the model gateway and the `pi` supervisor are later steps
in the same spec.

Architecture and decisions:
[ADR 0012](https://github.com/mySlyy/.github/blob/main/docs/adr/0012_dart_is_slyyd_and_upstream_pi.md),
[ADR 0013](https://github.com/mySlyy/.github/blob/main/docs/adr/0013_slyyd_size_budget.md),
[`docs/slyyd/spec.md`](https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md).
