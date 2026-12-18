---
id: DAEMON
name: Machine Admission Daemon
tagline: An opt-in machine-wide coordinator that grants eval and build leases so concurrent checks never oversubscribe memory or CPU.
description: |
  The daemon feature owns the optional `bloomery daemon` service and the
  client-side admission it offers `bloomery check` and `bloomery build`. The
  daemon is a jobserver: it runs no user code, evaluates nothing, never
  touches the Nix store, and only grants and reclaims weighted leases. Clients
  ask permission before starting each evaluation worker and before submitting
  each batched Nix build; an admitted build grant sizes its invocation through
  an explicit `--max-jobs` flag. The daemon admits only while
  Linux PSI memory pressure and MemAvailable stay within configured
  thresholds, under machine caps counted in job units, and fairly across
  running checks keyed on peer credentials, with reserved minimum leases.
  Queued requests wait in the daemon and receive pushed admissions kept alive
  by heartbeats. A client that loses the daemon reconnects with backoff and
  never hangs. Without a configured or reachable socket, behavior is exactly
  as without a daemon.
---

# `bloomery daemon`

Several `bloomery check` runs often happen at once on one machine: CI jobs from
self-hosted runners in containers, several coding agents, and a developer. Each
run independently spawns Nix evaluation workers and submits builds through the
shared host Nix daemon, so together they oversubscribe memory and CPU. The
admission daemon coordinates those runs machine-wide. It is opt-in: a client
uses it only when a daemon socket is configured, and every run degrades to
ordinary local limits when the daemon is absent, unreachable, or lost.

## Design documents

- [Overview](design/overview.md)
- [Wire protocol](design/protocol.md)
- [Admission policy](design/admission.md)
- [Client integration](design/client.md)
- [Threat model](design/threat-model.md)
- [Status reporting](design/status.md)
- [Packaging](design/packaging.md)

## Requirements

Requirement records land with the slice that implements them, together with
their tests, so every slice merges green and no requirement ever sits untied
(see the [implementation plan](../../../../docs/plans/DAEMON.md)). Until
then the `requirements/` directory holds one empty group file per planned
group.

## Responsibilities

- Own the optional machine-wide admission daemon and its Unix socket.
- Grant and reclaim weighted eval and build leases under machine caps counted
  in job units and live memory pressure with hysteresis.
- Admit fairly across running checks keyed on peer credentials, with
  priorities and reserved minimum leases so no check starves or deadlocks.
- Offer clients queued admission with heartbeats and reconnect-with-backoff
  recovery, so a run never hangs on the daemon.
- Report running checks, leases, queue, and pressure through
  `bloomery daemon status` and structured logs.
- Package the daemon as a NixOS module with a socket group and documented
  container socket sharing.

## Boundaries

The daemon executes no user code, evaluates nothing, and never reads or writes
the Nix store; it only grants and reclaims leases. Admission is cooperative: a
client that ignores the daemon can still build, so the daemon reduces
oversubscription but is not a security boundary for the machine. A cooperating
client's grant reaches the build through an explicit `--max-jobs` flag that
Nix enforces independently of any `nix.conf`. The daemon holds lease state
only in memory and stores nothing in the workspace. It does not replace the
caller's Nix builder limits, does not schedule individual derivations, and does
not own evaluation caching or build execution. Command syntax belongs to
[INTERFACE](../INTERFACE/README.md); check and build semantics stay in
[CHECK](../CHECK/README.md) and [BUILD](../BUILD/README.md). The daemon
requires no root `flake.nix` and no workspace configuration.
