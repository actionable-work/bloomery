# Overview

## Purpose

One machine frequently runs several `bloomery check` and `bloomery build`
processes at once: CI jobs from self-hosted runners in containers, several
coding agents, and a developer. Every run spawns Nix evaluation workers and
submits builds through the shared host Nix daemon. Independently, those runs
oversubscribe memory and CPU; evaluation workers are the dominant memory
consumer and can exhaust the machine even while builds queue politely. Static
per-run limits do not solve this because no single run knows what the others
are doing. The admission daemon coordinates them machine-wide.

## Jobserver model

The daemon is an admission controller in the jobserver sense: it owns no work.

- It runs no user code, evaluates nothing, and never reads or writes the Nix
  store.
- It only grants and reclaims leases: one lease kind per unit of concurrent
  work (`eval` and `build`), weighted in job units — build leases carry
  granted job slots, eval leases carry a weight by eval kind.
- Clients do the actual work themselves. There is no cross-user code execution
  and no trust escalation through the daemon.

```text
bloomery check / bloomery build (clients)
├── evaluation worker spawn ──► Acquire(eval, kind) ─► run eval ──► Release
└── batched nix build submit ─► Acquire(build) ──► Admitted(k slots)
                     │            └─► nix build --max-jobs k
                     ▲
                     │ Unix socket, versioned protocol
                     │ (request ids, pushed admissions, heartbeats)
bloomery daemon serve (one per machine)
├── caps: max build jobs, max eval units, max total leases
├── pressure: PSI memory and I/O + MemAvailable, hysteresis, strain floor
├── fairness: weighted round robin per peer id, priorities,
│             reserved minimums, starvation bound
└── state: in-memory leases, fairness queues, connection registry
```

## Opt-in and discovery

The client half lives in its own crate, `bloomery-daemon-client`, which
`bloomery check` and `bloomery build` link; the daemon crate keeps only the
protocol, admission core and transport.

A client coordinates only when a daemon socket is configured through the
`BLOOMERY_DAEMON_SOCKET` environment variable. Without it, behavior is exactly
as without a daemon: no socket is opened and no admission code path runs. A
configured but unreachable socket at run start proceeds without admission with
one warning; a daemon lost mid-run is recovered by reconnecting with backoff
and resuming coordination, with local limits only for acquisitions attempted
while the daemon stays away. A run never hangs on the daemon. See
[client integration](client.md).

The daemon itself is started by an operator, typically through the NixOS module
described in [packaging](packaging.md). Its machine-wide configuration
(admission caps, pressure thresholds, fairness weights) is system
configuration owned by the module, not workspace configuration; workspace
`.bloomery/config.toml` keys, the schema catalog, and templates are untouched.

## Scope

In scope:

- `bloomery daemon serve`: the machine-wide admission service.
- `bloomery daemon status`: a read-only snapshot of checks, leases, queue, and
  pressure.
- Admission for `bloomery check` and `bloomery build`, including `build
  --check`, which composes the check suite. `bloomery disk` evaluates the flake
  and queries the store but realizes nothing; the admission client is a
  command-agnostic library so later commands can adopt it without protocol
  change.
- Structured decision logs and a NixOS module with a socket group and
  documented container socket sharing.

Out of scope, with the protocol shaped to admit them later:

- A shared warm evaluator that deduplicates evaluations across checks of the
  same flake. Lease kinds and identity registration already distinguish
  evaluation work per flake.
- An evaluation fork server. If adopted, its workers acquire eval leases like
  any other evaluation worker; nothing in the model assumes a fork server.
- Remote builders. A build lease can later become a build ticket addressed by
  a remote builder without changing the handshake or fairness model.
- Learned per-derivation or per-eval memory weights. Admission uses configured
  static weights only; the optional estimated-memory field on acquire requests
  is advisory, recorded for status, and never binds admission.

## Relationship to existing orchestration

The daemon does not replace the check scheduler or the graph-aware build
stream. It gates the moments those mechanisms cross the machine boundary: one
acquire before each evaluation worker starts, one acquire before each batched
Nix build invocation is submitted. Each admitted build grant sizes its
invocation — the client passes the granted slots as an explicit `--max-jobs` on
the command line — so the daemon's caps bound real build parallelism instead of
trusting each run's Nix configuration. Per-derivation
scheduling inside a batched invocation stays governed by Nix. See
[check execution](../CHECK/design/execution.md) and
[Nix orchestration](../CHECK/design/workspace-check.md).
