# Threat model

## Trust boundary

The Unix socket is the only interface. The daemon runs as a dedicated
unprivileged user with no capabilities beyond its socket and log files. The
socket lives in a runtime directory owned by the daemon user and the socket
group; the daemon removes and recreates it at startup only when the existing
path is a socket it owns. When the daemon binds the path itself, it creates
the socket with owner-only permissions before the path appears; group access
comes from the socket unit that owns the path.

## Who may connect

Access is by socket file permission: the daemon user and members of the
socket group. The NixOS module creates the group and documents membership.
Containers that share the host Nix daemon join by bind-mounting the socket
and running their client process with the socket's group; see
[packaging](packaging.md). Anyone outside the group cannot connect, so
admission is available exactly to the operators and runners the machine
administrator admits.

## Malicious clients

A client inside the trust group may behave arbitrarily. The design limits what
that behavior can achieve:

- **Oversubscription.** Caps are hard; no client can push concurrent leases
  or job slots past the configured maxima, so no client can drive the machine
  into the oversubscription the daemon exists to prevent. A build grant is
  enforced through the explicit `--max-jobs` command-line flag a cooperating
  client passes to Nix, which takes precedence over any `nix.conf` the client
  controls; the daemon neither trusts nor needs a client's Nix configuration.
  CI containers without a `nix.conf` run at the built-in `max-jobs = 1`, which
  is why clients always pass the flag explicitly.
- **Monopoly.** Fairness accounts and per-identity and per-peer bounds key on
  the peer user id from `SO_PEERCRED` together with the client identity, so
  one member cannot monopolize the machine by opening many identities.
  Weighted round-robin fairness, the no-starvation wait bound, and reserved
  minimum leases keep every other running check making progress while one
  client hogs, holds, or cycles leases.
- **Resource exhaustion in the daemon.** Frame and queue bounds, connection
  bounds, bounded outbound buffers, and per-message parsing limits keep daemon
  state proportional to configured limits; malformed input is rejected,
  and a client that stops reading is disconnected, without terminating the
  daemon or other connections.
- **Leak after crash.** Leases and queued requests are connection-scoped; a
  crashed client's capacity is reclaimed when its connection closes.

The daemon executes no message content. It evaluates nothing, reads no store
path, and writes no file outside its logs, so no message — malformed or not —
reaches a code path that runs user code, opens the Nix store, or escalates
privilege. The residual risk is a memory-safety or logic bug in the daemon
itself; the daemon is small, single-purpose, and written in Rust.

## Crash and restart

A crashed or restarted daemon reclaims nothing it does not see: lease state is
in memory only. Clients detect the loss through their deadlines and heartbeat
expiry, reconnect with exponential backoff and jitter (socket activation
restarts the daemon on demand), and resume coordination; no stale lease state
survives a restart. A client uses local limits only for acquisitions attempted
while the daemon stays away, never as a permanent fallback, so a restart does
not stampede the machine with uncoordinated builds.

## What the daemon does not defend against

- **Bypass.** Admission is cooperative. A client that ignores the daemon can
  still evaluate and submit builds through the Nix daemon directly. The daemon
  reduces oversubscription among cooperating runs; it is not a confinement or
  security boundary for the machine.
- **Nix daemon load.** The daemon gates Bloomery's own work. Other Nix clients
  on the machine are outside its view.
- **Hostile operators.** Members of the socket group are trusted with
  admission decisions within the caps; the peer-id-keyed fairness and bounds
  limit the damage one member can do, but the group is an admission boundary,
  not an isolation boundary.
- **Information.** `bloomery daemon status` exposes connected identities and
  their peer user ids, which include workspace roots and run identifiers, to
  every socket member. Identities carry no secrets, and status is available
  only inside the trust group.
