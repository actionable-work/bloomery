# Client integration

## Discovery

A client coordinates through the daemon only when the socket path is
configured. The `BLOOMERY_DAEMON_SOCKET` environment variable names the socket;
`bloomery daemon status` and the serve command accept `--socket` as an
override. The variable is per-process, so each runner, agent, or developer
opts in independently, and containers set it only where the socket is mounted.
When the variable is absent, `bloomery check` and `bloomery build` run exactly
as without a daemon: no socket is opened and no admission code path runs.

No workspace configuration key is introduced. The socket is machine-wide and
per-deployment, so it belongs to the process environment rather than to a
repository that many machines share; template configs and the schema catalog
stay unchanged.

## Identity and priority

At run start the client generates an opaque identity stable for the run: the
workspace root plus a run identifier. A root too long for the protocol's
identity limit is replaced by a hash of the whole path followed by the
path's end, so the run still coordinates under a distinct identity. The
priority class comes from `BLOOMERY_DAEMON_PRIORITY`, which accepts
`interactive` or `normal` and defaults to `normal`; an invalid value warns
and degrades to `normal`. The daemon additionally records the connection's
peer user id from `SO_PEERCRED`; the client sends nothing about it. Fairness
accounts key on both.

## Admission points

The client acquires before the run crosses the machine boundary:

- **Evaluation.** Before starting each evaluation worker — the streaming
  planner evaluation, catalog, profiling, and cutoff evaluations — the client
  acquires an eval lease tagged with its eval kind and releases it when the
  worker retires. An evaluation fork server, if adopted later, admits its
  workers the same way.
  Check discovery is a catalog evaluation, the plan evaluation of each
  system is the planner, evaluation-cost profiling runs are profiling
  evaluations, and reading a cutoff derivation graph is a cutoff evaluation.
  A coordinated client can look up a strict catalog or plan by its immutable
  store derivation without an evaluation slot. Require the same locked source
  fingerprint from Nix, evaluator settings, system and attribute as a previous
  admitted read. Ask Nix for the fingerprint once per snapshot using flake
  metadata and read the derivation directly from the store. The index stores
  a path, never check results or output validity. Retain one checksummed entry
  per workspace and attribute in the snapshot generation.
  Only pure, cache-enabled evaluations without flake configuration or extra
  evaluator plugins qualify. Acquire the ordinary cancellable lease on any
  miss and for permissive reads, fallback attributes and projections.
  For a reusable strict miss, hash the local index path and complete record
  identity into the scheduling hint. After admission, repeat the validated
  lookup before evaluating. A collision can only delay work. If the publisher
  failed or its entry is unusable, evaluate under the acquired lease.
  A planner evaluation that finds the eval cap full queues until the cap has
  headroom for the planner weight, and starts no Nix evaluation until then.
  A cutoff evaluation releases its lease before the cutoff build acquires a
  build lease, so no worker holds one lease while it waits for another.
- **Builds.** Before submitting each batched Nix build invocation — each
  dependency-chain batch the graph-aware scheduler streams on its two lanes,
  the planner's cutoff build, and the `bloomery build` and `build --check`
  batches — the client acquires a build lease and releases it when the
  invocation completes.

One connection multiplexes these concurrent acquirers with per-connection
request identifiers, as the protocol requires.

## Rust analysis

A registered client can share [derived Rust facts](../../PARSER/SCANNING/design/health-analysis.md#coordinated-checks)
with other checks by the same user. Offer the client runtime directory
only while connected at analysis setup. Keep cache locks, source and
analysis payloads local to clients. A local or disconnected run retains
command-scoped parsing.

## Grants and explicit parallelism

A confirmation requests one slot. Hunts count distinct variants with built
inputs. Primary, short, cutoff and `bloomery build` batches count distinct
unbuilt derivations in the input closure, stopping at realized outputs.
Request at least one slot and at most the job limit. When the planner lacks
complete closure metadata, request the job limit, which defaults to available
parallelism. For a grant of `k` slots pass `--max-jobs k` and set `--cores` to
the smaller of a positive configured `cores` and
`max(1, available_parallelism / k)` using integer division. A container can
expose fewer CPUs than the host daemon sees. Nix applies both settings even
for untrusted clients. Other stores and remote builders may differ. Without a grant omit both flags.

The lease covers the whole batched invocation; per-derivation concurrency
inside it stays governed by Nix. When a batch completes, the lane releases the
lease and re-acquires a fresh grant for the next batch, so freed slots return
to the pool and the serial tail of a batch does not hold idle slots. A queued
acquire waits while the connection is healthy; heartbeats keep the wait alive
and `bloomery daemon status` makes the queue visible.

## Deadlines, heartbeats, and loss

Every protocol exchange — connect, handshake, acquire, release, status —
carries a bounded read deadline. Any incoming message, including a
`Heartbeat`, refreshes the deadline, so an unbounded queue wait never looks
like daemon loss. An expired deadline is treated as daemon loss. The client
never waits indefinitely on a broken connection.

Connecting and the handshake are bounded by a two-second handshake deadline,
which also covers a full listen backlog on Linux, and every write carries the
same timeout. They run outside the lock on the client's shared state, so a
daemon that accepts but never answers stalls no acquisition of the run,
concurrent acquirers included, beyond the handshake deadline at the first
connection, or beyond the reconnect budget after a loss. When the reader stops, at loss or at an expired deadline, it shuts the socket
down, and so does a write that fails, even while the daemon keeps sending, so
the old reader stops and the daemon reclaims what the connection held.

The read deadline is thirty seconds and at least three heartbeat intervals.
An acquisition made while the daemon is lost waits at most the reconnect
budget of ten seconds before it proceeds under local limits; later
acquisitions in the same absence proceed at once, while reconnection
continues with exponential backoff and jitter. A caller that gives up a
queued acquisition abandons it, and an admission that arrives for it, even
one delivered as the caller gives up, is released at once. A caller that
gives up during a `Busy` retry stops waiting at once. Catalog discovery
accepts the caller's cancellation like every other acquisition, and a
canceled catalog acquisition starts no Nix invocation. The client warns once
when the daemon is unreachable at the first connection, once when the daemon
rejects it, naming the daemon's reason, and once per loss.

| Situation | Client behavior |
| --- | --- |
| Socket configured but unreachable at run start | Proceed without admission; one warning naming the socket path |
| Handshake rejects the client, such as for its protocol major version | Continue under local limits; one warning naming the reason |
| Daemon lost mid-run (connection error or deadline) | Reconnect with exponential backoff and jitter; resume coordination on reconnect |
| Reconnect not recovered within the reconnect budget | Proceed under local limits for the acquisitions attempted meanwhile; keep reconnecting in the background |
| `Busy` answer | Retry with backoff while the connection is healthy |
| `Goodbye` on shutdown | Treat as daemon loss; reconnect with backoff |

Reconnection is the normal recovery, not a permanent fallback: socket
activation restarts the daemon on demand, and falling back for the rest of the
run would stampede the machine with uncoordinated builds. A run in degraded
mode is never a failure of the run itself; warnings name the socket and the
cause. The daemon's lease state is memory-only, so leases held before a
loss are gone. Work admitted before the loss runs to completion on its old
grant without re-acquiring, and every acquisition after reconnecting goes
through the daemon again.

## Release and cleanup

The client releases every lease it holds when the run completes, is canceled,
or fails, and closes its connection. Queued requests are connection-scoped:
they are discarded when the connection closes and re-acquired after a
reconnect. A client that crashes relies on connection-scoped reclaim: the
daemon reclaims all leases held on the broken connection. There is no
client-side lease file or persistent state.

## Commands

`bloomery check` and `bloomery build` (including `build --check`) integrate
the client through a shared admission library; the integration is additive to
the scheduler, the formatter gate, and exit codes. Retrieval subcommands
(`check list`, `failures`, `details`, `timings`, `flakes`, `health`) evaluate
nothing and do not admit. `bloomery disk` realizes nothing and does not admit.
The admission library is command-agnostic so later commands adopt it without a
protocol change.

## Partial grants

Compare grants to requested slots, including the one-slot minimum for a
fully cached closure. Use the whole batch on a full grant. For a partial
grant take nine roots per slot initially and three per slot on renewal.
When a renewal matches or exceeds the slots still in flight and the
combined grants fill the job budget, give it the remaining roots.
Discard completed grants before sizing. Fold a singleton tail into the chunk. Request the
next grant while the first chunk runs, with at most two invocations and
one outstanding acquisition per batch. Request jobs for the remainder
because shared dependencies make its unbuilt count unknown. Merge separate
logs in root order. Retain structured builder output per derivation even
when progress is hidden. Stop scheduling on fail-fast and retain earlier failures
when continuing.
