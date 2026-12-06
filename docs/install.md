# Installing slyyd

```sh
curl -fsSL https://raw.githubusercontent.com/mySlyy/slyyd/main/scripts/install.sh | sh
```

Linux x86-64 and arm64, which is what the DART runs. The script picks the
architecture, downloads the release binary, **verifies it against the release's
`SHA256SUMS` and refuses to install if that file is missing or does not match**,
then installs to `/usr/local/bin` (or `~/.local/bin` when that is not writable).

| Variable | Effect |
| --- | --- |
| `SLYYD_VERSION` | Install a specific tag, e.g. `v0.1.0`. Default: the latest release |
| `SLYYD_PREFIX` | Install directory. Default: `/usr/local/bin`, else `~/.local/bin` |

To read the script before running it — reasonable for anything piped to a
shell — it is attached to every release and listed in `SHA256SUMS`:

```sh
curl -fsSL -O https://github.com/mySlyy/slyyd/releases/latest/download/install.sh
less install.sh && sh install.sh
```

## This is the bootstrap path, not how a DART gets its server

A production DART is a **signed read-only image** with all user state on a
snapshotted data volume (hub architecture ground rule 2, `dart.md`). The image
carries `slyyd`; a running VM is not supposed to fetch its own server, and
anything installed this way is lost on the next image swap, which is the point
of a disposable VM.

So use this for a VM you are bringing up by hand, a development box, or a
one-off test. The image build is a separate path and belongs to the
orchestrator, which is still an open decision (hub A4).

## Running it

```sh
slyyd --listen 127.0.0.1:8443 --upstream ws://127.0.0.1:7319
```

| Flag | Meaning |
| --- | --- |
| `--listen <addr:port>` | Where devices connect. A non-loopback address requires TLS |
| `--upstream <ws://127.0.0.1:port>` | The agent side's loopback RACP endpoint. Must be loopback: credentials never leave the VM |
| `--public-host <name>` | Devices must address this host. The edge router routes by SNI, so a mismatch means a misrouted request (421) |
| `--allow-origin <origin>` | Browser origins allowed to open a socket. Native apps send no `Origin`; a request carrying one not listed is refused |
| `--max-connections <n>` | Live device connections before new ones get 503. Default 256 |

Check it is up without a credential:

```sh
curl -s http://127.0.0.1:8443/healthz    # -> ok
```

## What this version does not do

**Server-side TLS is not implemented**, so `--tls-cert`/`--tls-key` are parsed
and then refused, and a non-loopback `--listen` cannot be used. The DART sits
behind an edge router that passes TLS through, so TLS terminating here is
required before this faces a real device: it is requirement E1 in
[`docs/slyyd/spec.md`](https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md),
and ADR 0013 fixes the approach (the OS's libssl via `dlopen`, keeping a stable
SPKI so Haven's pins keep matching).

Also not here yet, in the order that spec builds them: the RACP server itself,
devices and pairing, the model gateway, and the `pi` supervisor.
