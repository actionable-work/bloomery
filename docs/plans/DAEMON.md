# Admission daemon

Design: [CLI/DAEMON](../../.bloomery/specs/CLI/DAEMON/README.md).

This design phase lands the design documents and this plan only. It does **not**
land the requirement records: an independent review blocked putting every
`CLI-DAEMON-*` requirement in one red design PR. Instead each slice below
authors its own requirement records **together with their tests and
implementation**, so every slice merges green and there is never a window where
a `CLI-DAEMON-*` requirement sits untied. The feature's `requirements/`
directory already holds one empty, commented group file per planned group
(`ADMISSION`, `CLIENT`, `DAEMON`, `PACKAGING`, `PROTOCOL`, `STATUS`); each
slice fills in its group's file with the records its section lists below. The requirement ledger for each slice
is reproduced in full in that slice's section so the slice is self-contained;
the normative behaviour lives in the design documents, and each record's
`design` reference points there.

Constraints shared by every slice: no third-party dependency (std Unix sockets
plus the existing `serde`/`serde_json`/`tracing`), no new
`.bloomery/config.toml` keys beyond the new crate's feature ownership entry,
no change to the schema catalog, templates, or the config format version,
and discovery only through the `BLOOMERY_DAEMON_SOCKET` environment variable. Run `bloomery sync` after slice 1 adds the new crate. Work in a
separate jj workspace per AGENTS.md; one slice per pull request through the
Mergify queue. Each slice ties tests to requirements with literal IDs
(`#[cfg_attr(any(), bloomery("ID"))]` for Rust, `passthru.bloomery = [...]` for
Nix), at most five requirements per test.

## Requirement counts by slice

| Slice | Theme | Requirements |
| --- | --- | --- |
| 1 | Protocol and daemon transport | 17 |
| 2 | Weighted leases and machine caps | 4 |
| 3 | Pressure gate | 3 |
| 4 | Fairness and bounds | 6 |
| 5 | Client integration and recovery | 7 |
| 6 | Build admission with weighted grants | 3 |
| 7 | Eval admission | 1 |
| 8 | NixOS module and docs | 6 |
| 9 | Status command | 5 |
| | **Total** | **52** |

## Slice 1: protocol and daemon transport

Ship `bloomery daemon serve`: the Unix socket server, versioned handshake
(reject a mismatched major, negotiate the lower minor), `Hello`/`Welcome`/
`Reject`, `Acquire` with per-connection request identifiers, the daemon-held
fairness queue with pushed `Admitted` (minimal first-in-first-out policy at this
slice), `Busy`, `Heartbeat`, `Release`, `Goodbye`, frame and outbound-buffer
bounds, connection-scoped lease and queued-request reclaim, structured decision
logs, daemon configuration loading and validation, and the `daemon serve`
command exposed without a workspace.

Files:

- `packages/rust/libs/cli/daemon/` (new crate): `protocol.rs`, `server.rs`,
  `config.rs`, `log.rs`.
- `packages/rust/libs/cli/cli-parser/src/lib.rs`: `daemon serve` with
  `--socket` and `--config`.
- `packages/rust/libs/cli/cli-app/src/commands.rs` and `commands/daemon.rs`.
- Workspace `Cargo.toml` member; `bloomery.lock` via `bloomery sync`.

Requirements (17):

- `CLI-DAEMON-PROTOCOL-001` — **The protocol negotiates a version**
  (ubiquitous; `design/protocol.md`). The daemon protocol shall negotiate the
  protocol version with a hello and welcome exchange before any lease exchange,
  rejecting a mismatched major version and negotiating the lower minor version
  when the majors match and the minors differ.
- `CLI-DAEMON-PROTOCOL-002` — **Hello carries identity and priority**
  (ubiquitous; `design/protocol.md`). The daemon protocol shall carry an opaque
  check identity and an optional priority class in the hello message and use the
  identity only as a fairness key together with the connection's peer
  credentials.
- `CLI-DAEMON-PROTOCOL-003` — **Acquire carries request id, kind, and estimate**
  (ubiquitous; `design/protocol.md`). The daemon protocol shall carry a
  per-connection request identifier, the lease kind, the eval sub-kind or
  requested build slots, and an optional estimated memory cost in the acquire
  message, and answer each request with exactly one pushed terminal response —
  admitted carrying the lease and, for builds, the granted job slots, or busy.
- `CLI-DAEMON-PROTOCOL-004` — **Release reclaims immediately** (event;
  `design/protocol.md`). When a client releases a lease, the daemon shall reclaim
  that lease and make its capacity available to admission immediately.
- `CLI-DAEMON-PROTOCOL-005` — **Closed connections reclaim all leases and
  discard queued requests** (event; `design/protocol.md`). When a client
  connection closes, the daemon shall reclaim every lease held on that connection
  and discard its queued acquire requests.
- `CLI-DAEMON-PROTOCOL-006` — **Unsupported major versions are rejected**
  (unwanted_behavior; `design/protocol.md`). If a hello names a protocol major
  version the daemon does not support, the daemon shall reject the connection
  with an explicit version error naming both majors and close it.
- `CLI-DAEMON-PROTOCOL-007` — **Malformed frames never stop the daemon**
  (unwanted_behavior; `design/protocol.md`). If a message exceeds the frame limit
  or fails to parse, the daemon shall reject the message without terminating the
  daemon or its other connections.
- `CLI-DAEMON-PROTOCOL-008` — **The protocol carries no work payloads**
  (ubiquitous; `design/protocol.md`). The daemon protocol shall carry lease
  counters, identities, priorities, grants, and estimates only, and never carry
  build inputs, store paths, derivation content, or code.
- `CLI-DAEMON-PROTOCOL-009` — **Heartbeats keep queued waits alive** (ubiquitous;
  `design/protocol.md`). The daemon shall send a heartbeat on every connection
  with a queued request or that is otherwise idle, at the interval named in the
  welcome, so a bounded client deadline coexists with an unbounded queue wait.
- `CLI-DAEMON-PROTOCOL-010` — **Outbound buffers are bounded**
  (unwanted_behavior; `design/protocol.md`). If a client stops reading and its
  outbound buffer exceeds the configured bound, the daemon shall disconnect that
  client and reclaim its leases and queued requests without affecting other
  connections.
- `CLI-DAEMON-DAEMON-001` — **The daemon runs no work** (ubiquitous;
  `design/threat-model.md`). The daemon shall run no user code, evaluate nothing,
  and never read or write the Nix store.
- `CLI-DAEMON-DAEMON-003` — **Misbehaving clients cannot stop the daemon**
  (unwanted_behavior; `design/threat-model.md`). If a client sends malformed
  messages, floods requests, stops reading, or disconnects abruptly, the daemon
  shall keep serving the other connections and reclaim that client's leases and
  queued requests.
- `CLI-DAEMON-DAEMON-004` — **Decisions are logged structurally** (ubiquitous;
  `design/status.md`). The daemon shall emit structured log events for
  admissions, denials, reclaims, pressure transitions, and shutdown, carrying the
  identity, peer id, lease kind, decision, reason, and pressure snapshot.
- `CLI-DAEMON-DAEMON-006` — **Lease state is memory-only** (ubiquitous;
  `design/threat-model.md`). The daemon shall keep lease state only in memory, so
  a restart reclaims every lease and clients reconnect with backoff and resume
  coordination.
- `CLI-DAEMON-DAEMON-007` — **Shutdown is graceful** (event;
  `design/protocol.md`). When the daemon receives a termination signal, it shall
  stop accepting connections, notify connected clients, release its listening
  resources, and exit.
- `CLI-INTERFACE-COMMANDS-032` — **The CLI exposes daemon serve** (ubiquitous;
  `../INTERFACE/design/commands.md`). `bloomery` shall expose the daemon serve
  operation.
- `CLI-INTERFACE-COMMANDS-033` — **The daemon commands need no workspace**
  (ubiquitous; `../INTERFACE/design/commands.md`). `bloomery daemon` shall run
  without a root `flake.nix` or workspace configuration.

Tests: integration tests over a real temp socket for the handshake and minor
negotiation (`PROTOCOL-001`, `PROTOCOL-006`), hello fields (`PROTOCOL-002`),
request-id mapping of admitted and busy answers (`PROTOCOL-003`), release
(`PROTOCOL-004`), connection-close reclaim of leases and queued requests
(`PROTOCOL-005`), malformed frames and the frame limit (`PROTOCOL-007`), the
no-payload surface (`PROTOCOL-008`), heartbeats while a request is queued
(`PROTOCOL-009`), and outbound-buffer disconnect (`PROTOCOL-010`). Collocated
unit tests with a fake clock for the FIFO queue, reclaim, and shutdown
(`DAEMON-006`, `DAEMON-007`). `DAEMON-001` is tested by a collocated scan of the
daemon crate's manifest and sources that fails on any dependency on or path
reference to the Nix store, Nix evaluation, or realization crates, together with
the no-payload protocol test. `DAEMON-003` covers flooding, malformed, stopped
reader, and abrupt-disconnect clients. `DAEMON-004` asserts the structured log
events. `INTERFACE-COMMANDS-032`/`033` are invocation tests that `daemon serve`
runs and needs no workspace. Tag with literal IDs; at most five requirements per
test.

Validation: `nix run .#bloomery:dev -- check`; manual smoke: serve on a temp
socket, connect with a test client, verify logs and status-free operation.

## Slice 2: weighted leases and machine caps

Ship the weighted lease ledger: build leases carry a fixed grant of job slots,
eval leases carry a weight by eval kind, and the machine caps count work in
weighted units. A grant never shrinks for the lease's lifetime, and the
daemon accounts the slots it granted, never client-reported figures.

Files:

- `packages/rust/libs/cli/daemon/src/policy.rs` and `leases.rs`.
- Daemon configuration keys `admission.maxBuildJobs`, `admission.maxEvalUnits`,
  `admission.maxTotal`, `admission.maxSlotsPerLease`, `admission.plannerEvalWeight`.

Requirements (4):

- `CLI-DAEMON-ADMISSION-001` — **Machine caps bind admission** (state;
  `design/admission.md`). While the daemon admits leases, it shall keep
  concurrent build job slots, concurrent eval units, and their total lease count
  within the configured caps, counting work in weighted units rather than raw
  lease counts.
- `CLI-DAEMON-ADMISSION-009` — **Bounded queues and connections**
  (unwanted_behavior; `design/admission.md`). If queued acquire requests or
  concurrent connections exceed the configured bounds, the daemon shall answer
  new acquire requests with a busy response instead of queueing without bound.
- `CLI-DAEMON-ADMISSION-011` — **Build grants are weighted job slots**
  (ubiquitous; `design/admission.md`). The daemon shall admit each build lease
  with a fixed grant of job slots that never shrinks for the lease's lifetime,
  count the cap in job units, and account the granted slots rather than
  client-reported figures.
- `CLI-DAEMON-ADMISSION-012` — **Eval leases are weighted by kind** (ubiquitous;
  `design/admission.md`). The daemon shall weight each eval lease by its eval
  kind, carrying the streaming planner eval at the configured planner weight
  above the small-eval weight of one.

Tests: collocated unit tests with a fake clock and a scripted client asserting
the caps bind in job units (the sum of granted slots and eval units stays within
each cap), partial grants under contention, a grant fixed until release, and eval
weights placing the planner above small evals (`ADMISSION-001`,
`ADMISSION-011`, `ADMISSION-012`); queue and connection bounds answered with
`Busy` (`ADMISSION-009`).

Validation: `nix run .#bloomery:dev -- check`.

## Slice 3: pressure gate

Ship the pressure gate: a PSI/MemAvailable sampler with an injectable source,
the two-threshold hysteresis strain state, the strain admission gate, and the
strain floor that admits a zero-lease identity one lease even under strain so
sustained outside pressure never hangs a run.

Files:

- `packages/rust/libs/cli/daemon/src/pressure.rs` (injectable pressure source).
- Daemon configuration keys for the PSI and MemAvailable thresholds and the
  hold-down window.

Requirements (3):

- `CLI-DAEMON-ADMISSION-002` — **Admission follows live pressure** (state;
  `design/admission.md`). While a lease request is eligible for admission, the
  daemon shall grant it only while the sampled Linux PSI memory pressure and
  MemAvailable remain within the configured thresholds.
- `CLI-DAEMON-ADMISSION-003` — **Pressure state changes use hysteresis**
  (ubiquitous; `design/admission.md`). The daemon shall enter the strained
  admission state when PSI memory pressure reaches its high threshold or
  MemAvailable falls to its low threshold, and leave it only when PSI drops below
  its low threshold and MemAvailable rises above its high threshold after the
  hold-down window.
- `CLI-DAEMON-ADMISSION-013` — **Strain floor admits zero-lease identities**
  (state; `design/admission.md`). While the daemon is strained and a check
  identity holds no leases, it shall admit at most one lease of the kind that
  identity requests, subject to the hard caps, so sustained pressure never hangs a
  run.

Tests: collocated unit tests with a fake pressure source and fake clock asserting
no admission while strained, strain entered and left exactly at the configured
thresholds with MemAvailable rising above its high threshold to leave, and the
strain floor admitting a zero-lease identity one lease under strain
(`ADMISSION-002`, `ADMISSION-003`, `ADMISSION-013`).

Validation: `nix run .#bloomery:dev -- check`.

## Slice 4: fairness and bounds

### Implemented fairness

Independent queues serve eligible requests in order (ADMISSION-018).
Builds share slots per check across concurrent leases (ADMISSION-019).
Small demands leave capacity for larger ones. Grants never shrink.
The optional `admission.maxSlotsPerLease` ceiling defaults to none.
Set it below `maxBuildJobs` to leave room for later arrivals.
By default `maxTotal` is the larger of 32 and `maxBuildJobs + maxEvalUnits`.
Status shows requested and granted slots and queue depths by kind.
Clients size requests by missing closure work when known and ask for the job
limit otherwise. Confirmation takes one slot and hunts count distinct variants.

### Operating with a Nix daemon

Clients pass `--max-jobs k` and divide available parallelism among those jobs,
respecting a lower positive `cores` setting. Container CPU limits can reduce
the parallelism visible to the client.
[Upstream Nix](https://github.com/NixOS/nix/blob/master/src/libstore/daemon.cc)
applies client `max-jobs` and `cores` even for untrusted clients.
Other stores and remote builders may apply different limits.

### Remaining fairness work

Plan for weighted round-robin across accounts keyed on peer user id
(`SO_PEERCRED`) and check identity, first-in-first-out within an account,
interactive preference while capacity is scarce, the starvation bound, reserved
minimum leases under a named key tied to the connection bound, and the
per-identity and per-peer bounds. Also lands full daemon configuration
validation.

Files:

- `packages/rust/libs/cli/daemon/src/policy.rs` and `fairness.rs` (peer-credential
  extraction from `SO_PEERCRED`).
- Daemon configuration keys `admission.reservePerIdentity`,
  `admission.maxIdentities`, per-identity and per-peer maxima, and the starvation
  maximum wait.

Requirements (6):

- `CLI-DAEMON-ADMISSION-004` — **Admission is fair across checks** (state;
  `design/admission.md`). While more than one fairness account queues lease
  requests, the daemon shall grant in weighted round-robin order across accounts
  keyed on peer user id and check identity and first-in-first-out order within
  each account.
- `CLI-DAEMON-ADMISSION-005` — **No queued request starves** (state;
  `design/admission.md`). While a queued request has waited beyond the configured
  maximum wait, the daemon shall serve it next when capacity frees, ahead of turn
  order.
- `CLI-DAEMON-ADMISSION-006` — **Every check keeps minimum leases** (state;
  `design/admission.md`). While a check identity is active and
  `admission.reservePerIdentity` is enabled, the daemon shall reserve capacity for
  at least one eval lease and one build lease and serve those reservations ahead
  of shared-pool requests within the caps for every admitted identity; the
  connection bound and the startup validation that `maxTotal` is at least twice
  `maxIdentities` make the guarantee unconditional.
- `CLI-DAEMON-ADMISSION-007` — **Interactive priority is preferred** (state;
  `design/admission.md`). While admission capacity is scarce — at least one
  request is queued and at least one free slot would be granted to a different
  account — the daemon shall prefer requests from identities with the interactive
  priority over normal-priority identities.
- `CLI-DAEMON-ADMISSION-008` — **One check cannot monopolize** (state;
  `design/admission.md`). While an identity holds leases up to its configured
  per-check maximum or a peer id holds identities up to its configured per-peer
  maximum, the daemon shall queue that identity's or peer's further acquire
  requests until capacity frees.
- `CLI-DAEMON-ADMISSION-010` — **Invalid daemon configuration refuses startup**
  (unwanted_behavior; `design/admission.md`). If the daemon configuration carries
  non-positive caps, an inconsistent `maxTotal`, `maxTotal` below twice
  `maxIdentities`, inverted pressure thresholds, a non-positive hold-down window,
  a non-positive planner eval weight, a non-positive maximum wait, a per-check
  maximum below the reserved minimum, or unknown keys, the daemon shall refuse to
  start and report the offending keys with their constraints.

Tests: collocated unit tests with a fake clock and multiple scripted peers
asserting weighted round-robin order across accounts, first-in-first-out within
an account, the starvation request served next when capacity frees, reserved
minimums fitted for every admitted identity, interactive preference while scarce,
per-identity and per-peer bounds (`ADMISSION-004`…`ADMISSION-008`);
configuration-validation refusals for each offending key (`ADMISSION-010`).

Validation: `nix run .#bloomery:dev -- check`.

## Slice 5: client integration and recovery

Ship the shared admission client: discovery, handshake, identity and priority
from the environment, bounded read deadlines refreshed by heartbeats, the
reconnect-with-backoff recovery state machine, and the fallback state machine
(unreachable at start, version mismatch, goodbye). Wire run-lifecycle
registration into `bloomery check`: register identity at start, release all
leases and close on every exit path. No admission point yet; a configured daemon
only sees identity and releases.

Files:

- `packages/rust/libs/cli/daemon-client/src/client.rs`, `discovery.rs`.
- `packages/rust/libs/cli/check-command/`: lifecycle hooks and warnings.
- Fake-daemon test harness in the daemon crate.

Requirements (7):

- `CLI-DAEMON-CLIENT-001` — **Coordination is opt-in** (ubiquitous;
  `design/client.md`). A client shall run exactly as without a daemon and open no
  daemon connection when no daemon socket is configured.
- `CLI-DAEMON-CLIENT-004` — **Every exchange is bounded and refreshed by
  heartbeats** (ubiquitous; `design/client.md`). A client shall bound every
  protocol exchange with a read deadline, refresh that deadline on any incoming
  message including heartbeats, and treat an expired deadline as daemon loss.
- `CLI-DAEMON-CLIENT-005` — **An unreachable daemon at start degrades** (event;
  `design/client.md`). When the configured daemon is unreachable when a run
  starts, the client shall proceed without admission and emit one warning naming
  the socket path.
- `CLI-DAEMON-CLIENT-006` — **A lost daemon is recovered by reconnecting**
  (event; `design/client.md`). When the daemon connection breaks or a deadline
  expires during a run, the client shall reconnect with exponential backoff and
  jitter, resume coordination on reconnect, and proceed under local limits only
  for acquisitions attempted while the daemon stays away, emitting one warning.
- `CLI-DAEMON-CLIENT-007` — **Version mismatch degrades instead of failing**
  (event; `design/client.md`). When the handshake rejects the client protocol
  major version, the client shall continue under local limits and emit one warning
  instead of failing the run.
- `CLI-DAEMON-CLIENT-008` — **Leases are released on every exit path**
  (ubiquitous; `design/client.md`). A client shall release every lease it holds
  when the run completes, is canceled, or fails, and close its connection.
- `CLI-DAEMON-CLIENT-009` — **Priority comes from the environment** (optional;
  `design/client.md`). Where a check priority is configured, the client shall
  send the priority class from `BLOOMERY_DAEMON_PRIORITY` and degrade to normal
  with a warning on an invalid value.

Tests: against a real daemon on a temp socket: unset variable changes nothing
(`CLIENT-001`); unreachable start warns and proceeds (`CLIENT-005`); kill the
daemon mid-run and assert it reconnects and resumes coordination, degrading only
acquisitions attempted meanwhile (`CLIENT-006`); version mismatch degrades
(`CLIENT-007`); release on success, cancellation, and failure (`CLIENT-008`);
deadline expiry treated as loss and refreshed by heartbeats (`CLIENT-004`);
priority parsing and invalid-value warning (`CLIENT-009`).

Validation: `nix run .#bloomery:dev -- check`.

## Slice 6: build admission with weighted grants

Acquire a build lease before each batched `nix build` invocation the scheduler
submits — each dependency-chain batch on both lanes, the planner's cutoff build,
and the `bloomery build` and `build --check` batches — and release when the
invocation completes, re-acquiring a fresh grant for each subsequent batch. Pass
the granted slots as an explicit `--max-jobs`, and no `--max-jobs` without a
grant, so the user's Nix configuration applies. Multiplex the concurrent acquirers on one
connection with request identifiers.

Files:

- `packages/rust/libs/cli/check-realization/src/lib.rs`: admission around batch
  submission on both lanes.
- `packages/rust/libs/cli/check-catalog/` cutoff build and
  `build-command/src/backend.rs`: acquire/release at the realize boundary.
- `packages/rust/libs/cli/nix/src/store.rs`: `batch_build_args` takes the job
  count.

Requirements (3):

- `CLI-DAEMON-CLIENT-003` — **Builds acquire leases** (ubiquitous;
  `design/client.md`). A client shall acquire a build lease before submitting each
  batched Nix build invocation, release it when the invocation completes, and
  re-acquire a fresh grant for each subsequent batch.
- `CLI-DAEMON-CLIENT-010` — **The client always passes explicit parallelism
  flags** (ubiquitous; `design/client.md`). A client shall pass `--max-jobs`
  explicitly on every batched Nix build invocation, using the daemon-granted
  slots under an admitted lease and a sane local default otherwise, so a missing
  `nix.conf` can never silently serialize builds.
- `CLI-DAEMON-CLIENT-011` — **Concurrent acquirers are multiplexed with request
  ids** (ubiquitous; `design/client.md`). A client shall multiplex its concurrent
  build lanes, cutoff build, and evaluation workers on one connection with unique
  per-connection request identifiers and match every response to its request.

Tests: a recording `NixBackend` stub asserts acquire precedes every submission and
release follows completion, the invocation argv carries an explicit
`--max-jobs` under a grant and none without one, the two lanes
and cutoff build multiplex on one connection with distinct request identifiers, a
lost daemon degrades without cancelling the run, and queued requests retry
(`CLIENT-003`, `CLIENT-010`, `CLIENT-011`).

Validation: `nix run .#bloomery:dev -- check`; two concurrent small-workspace
checks against one daemon show serialized submission under a cap of one.

## Slice 7: eval admission

Acquire an eval lease before starting each evaluation worker — the streaming
planner evaluation, catalog, profiling, and cutoff evaluations — tagged with its
eval kind, and release when the worker retires.

Files:

- `packages/rust/libs/cli/check-command/`: evaluation worker spawn sites.
- `packages/rust/libs/cli/nix/`: eval helper hooks.

Requirements (1):

- `CLI-DAEMON-CLIENT-002` — **Eval workers acquire leases** (ubiquitous;
  `design/client.md`). A client shall acquire an eval lease tagged with its eval
  kind before starting each evaluation worker and release it when the worker
  retires.

Tests: a recording backend counts eval acquires per worker kind and asserts
release on worker retirement, cancellation, and fail-fast; concurrent checks
against a cap of one eval unit serialize workers (`CLIENT-002`).

Validation: `nix run .#bloomery:dev -- check`.

## Slice 8: NixOS module and docs

Ship `nixosModules.bloomery-daemon`: systemd socket and service units with socket
activation (inherited listening descriptor, plus self-binding when started
without activation), dedicated dynamic user, socket group, generated daemon
configuration, and the container bind-mount documentation. Add the docs-site page
for the daemon and register it in the coverage manifest. This slice also lands
`DAEMON-005`, the unprivileged-user requirement, which the module realises.

Files:

- `nix/nixos/daemon.nix` (module) and `nix/nixos/daemon.test.nix` aggregated by
  `lib/tests.nix`.
- `flake.nix`: `nixosModules.bloomery-daemon` output.
- `packages/rust/libs/docs/content/src/docs/daemon.md` and
  `.bloomery/docs.manifest.toml` surface.

Requirements (6):

- `CLI-DAEMON-DAEMON-002` — **The socket is permission-restricted** (ubiquitous;
  `design/packaging.md`; **manual**). The daemon shall listen on a Unix socket at
  the configured path with permissions restricted to the daemon user and the
  configured socket group.
- `CLI-DAEMON-DAEMON-005` — **The daemon is unprivileged** (ubiquitous;
  `design/threat-model.md`). The daemon shall run as a dedicated unprivileged user
  with no Nix store write access and no capabilities beyond its socket and log
  files.
- `CLI-DAEMON-PACKAGING-001` — **The flake exposes a NixOS module** (ubiquitous;
  `design/packaging.md`). The flake shall expose a NixOS module that installs and
  configures the admission daemon.
- `CLI-DAEMON-PACKAGING-002` — **The daemon is socket-activated** (ubiquitous;
  `design/packaging.md`; **manual**). The module shall run the daemon as a systemd
  socket-activated service that owns the configured socket path and starts on first
  connection.
- `CLI-DAEMON-PACKAGING-003` — **A socket group controls access** (ubiquitous;
  `design/packaging.md`; **manual**). The module shall create a socket group, own
  the socket with it, and grant admission only to its members.
- `CLI-DAEMON-PACKAGING-004` — **Container socket sharing is documented**
  (ubiquitous; `design/packaging.md`). The daemon documentation shall describe
  bind-mounting the socket into containers that share the host Nix daemon,
  including group access and the client socket variable.

`DAEMON-002`, `PACKAGING-002`, and `PACKAGING-003` are marked `manual = true`:
systemd socket activation and real user/group permissions need a NixOS virtual
machine, and the check environment has no virtualisation. They surface in
`bloomery review`; a NixOS VM test is the future automation path.

Tests: module evaluation tests asserting the service and socket units, group and
user creation, settings rendering, invalid settings refused, and the dedicated
unprivileged user (`DAEMON-005`, `PACKAGING-001`); docs consistency check covers
the new surface and links (`PACKAGING-004`).

Validation: `nix run .#bloomery:dev -- check`; evaluate the module against a test
NixOS configuration.

## Slice 9: status command

Ship `bloomery daemon status`: snapshot request over the protocol, human table
and `--json` output, and the unreachable-socket error.

Files:

- `packages/rust/libs/cli/daemon/src/status.rs` and the `Status`/`Snapshot`
  protocol messages.
- `packages/rust/libs/cli/cli-app/src/commands/daemon.rs`: status operation.

Requirements (5):

- `CLI-DAEMON-STATUS-001` — **Status reports the live machine state**
  (ubiquitous; `design/status.md`). `bloomery daemon status` shall report the
  connected check identities and their peer user ids, their held job slots and
  eval units and lease counts and queued requests, the pressure sample and strain
  state, the configured caps, and the daemon uptime.
- `CLI-DAEMON-STATUS-002` — **Status supports JSON** (ubiquitous;
  `design/status.md`). `bloomery daemon status` shall emit the snapshot as one
  structured JSON document with `--json`.
- `CLI-DAEMON-STATUS-003` — **An unreachable daemon fails clearly**
  (unwanted_behavior; `design/status.md`). If the daemon socket is unreachable,
  `bloomery daemon status` shall exit nonzero with an error naming the socket path
  and the likely causes.
- `CLI-DAEMON-STATUS-004` — **Status never changes state** (ubiquitous;
  `design/status.md`). `bloomery daemon status` shall read the snapshot without
  admitting, reclaiming, or modifying any admission state.
- `CLI-INTERFACE-COMMANDS-034` — **The CLI exposes daemon status** (ubiquitous;
  `../INTERFACE/design/commands.md`). `bloomery` shall expose the daemon status
  operation.

Tests: snapshot contents against a scripted daemon (identities, peer ids, slots
and units, queue, pressure, caps, uptime); JSON shape; unreachable socket exits
nonzero naming the path; status leaves lease state unchanged
(`STATUS-001`…`STATUS-004`).

Validation: `nix run .#bloomery:dev -- check`.

## Decision log

- **cgroup slices** (systemd `MemoryMax`/`CPUWeight` per check): rejected.
  Static limits were already ruled out for this machine, cgroups do not
  coordinate *when* work starts, sizing them per container is brittle, they
  do not span users and containers fairly, and the memory that triggered this
  work (a local LLM server) lives outside any check's scope. The daemon
  complements, not replaces, cgroup accounting.
- **GNU-make-style jobserver over a pipe**: rejected as-is. The pipe token
  model assumes one process tree sharing one file descriptor; concurrent
  checks in different containers and users never share an fd, and pipes carry
  no pressure information, no fairness state, and no lifetime beyond the
  producer. The lease idea is kept; the transport is a socket so independent
  processes can coordinate.
- **Full build daemon** (daemon executes or proxies builds): rejected for v1.
  It would run user code or proxy store operations, creating cross-user trust
  and escalation concerns, cache and sandboxing complexity, and a much larger
  failure domain, to solve a problem admission already covers. The protocol
  keeps the door open: a build lease can become a ticket to a remote builder.
- **systemd-run scopes** (each check in a transient scope with limits):
  rejected as the primary mechanism. It needs privileges per run, does not
  work uniformly for containerized runners, stays static (no live pressure
  signal, no cross-check fairness), and cannot see processes outside its
  scopes. The NixOS module may still place the daemon itself in a systemd
  service, which it does.
- **Chosen: Unix-socket admission daemon (jobserver model)**. Cooperative,
  opt-in, unprivileged, pressure-aware, fair, connection-scoped, degrades to
  today's behavior when absent, and works across users and containers through
  socket group permission plus a bind-mounted socket.
- **Discovery by environment variable, not workspace config**: a machine-wide
  socket is per-deployment state; an env var is per-process opt-in, needs no
  schema catalog bump or template churn, and containers set it only where the
  socket is mounted. A workspace key stays available if a later need appears.
- **JSON frames over a custom binary encoding**: debuggable, matches the
  repository's structured-output practice, and 64 KiB bounds keep it cheap.
- **Learned weights deferred**: v1 admits on configured static weights. The
  advisory estimate field and identity registry are the extension points;
  learning needs persisted history and a trust answer for self-reported
  estimates that v1 does not have.
- **Weighted build leases with explicit `--max-jobs`** (review
  blocking): a lease per `nix build` invocation did not bound builds, because
  Nix schedules each invocation's closure under `max-jobs` and the batch args
  passed none. Build leases now carry a weighted grant of job slots, the caps
  count job units, and the client passes the grant as explicit command-line
  flags subject to store policy. A grant never shrinks mid-
  invocation, so a batch stays bounded; between batches the client releases and
  re-acquires to reclaim a serial tail's idle slots.
- **Push-based admission replacing `Queued` plus polling** (review blocking):
  the daemon holds queued requests and pushes `Admitted` later; `Acquire` and
  `Admitted` carry request identifiers because one connection multiplexes the
  two build lanes, the cutoff build, and evals; a heartbeat lets a bounded
  client deadline coexist with an unbounded queue wait. This makes weighted
  round-robin, FIFO, and the starvation bound implementable and testable
  against explicit daemon-held queue state.
- **Fairness keyed on peer uid** (review): fairness accounts and bounds key on
  `SO_PEERCRED` together with the client identity, so one socket-group member
  cannot monopolize by opening many identities.
- **Reconnect with backoff, not permanent fallback** (review): after daemon
  loss the client reconnects with exponential backoff and jitter (socket
  activation restarts the daemon) and resumes coordination, using local limits
  only for acquisitions attempted meanwhile. Falling back for the rest of the
  run would stampede the machine with uncoordinated builds.
- **Strain floor resolves sustained-strain hang** (review, was open question 1):
  an identity holding zero leases is admitted at most one lease even under
  strain, so outside-process pressure slows every check down but never hangs
  one. No separate maximum-wait degradation is needed for this case.
- **Fork server dropped from requirements** (review): the evaluation fork server
  is an unmerged spike. It is noted as conditional future work; if adopted, its
  workers acquire eval leases like any other evaluation worker.
- **`Reclaimed` removed** (review): a running `nix build` cannot be revoked, so
  there is no out-of-band reclaim. Leases end only through `Release` or
  connection close, and shutdown notifies clients with `Goodbye`.
- **Socket-activation and permission requirements marked manual** (review):
  systemd socket activation and real user/group permissions need a NixOS virtual
  machine the check environment lacks, so `DAEMON-002`, `PACKAGING-002`, and
  `PACKAGING-003` are manual pending a VM test.
- **Requirement records land per slice, not in the design PR** (review): each
  slice authors its requirements together with their tests and merges green, so
  no red `MissingAutomatedTest` window exists for `CLI-DAEMON-*`.

## Open questions

1. Socket group mapping across container runtimes (Docker `--group-add` vs
   podman `--group-add keep-groups`): documentation only, or a helper in the
   module?
2. Should `bloomery disk` evaluations admit once the warm evaluator lands, or
   stay unadmitted as read-only measurement?
3. How the daemon's caps relate to the host Nix `max-jobs` on shared machines:
   guidance only, or a startup warning when caps exceed the Nix builder limit?
4. Whether the status snapshot should include per-lease age and the advisory
   memory estimates for capacity planning.