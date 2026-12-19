# Admission policy

The daemon admits a lease request only when three gates pass in order: the
machine caps, the live pressure gate, and the fairness gate. A request that
passes all three is admitted immediately; one that fails only the caps or
pressure gate is held in the fairness queue and admitted when capacity frees.

## Resource model

Work is accounted in weighted units, never raw lease counts.

- A build lease carries a grant of `k` job slots. The client passes
  `--max-jobs k` to its `nix build` invocation (see [client](client.md)), so
  the grant bounds the invocation's real parallelism. The grant is job slots
  only: cores play no part in the grant, admission, or accounting.
- An eval lease carries a weight by eval kind: the streaming planner eval is
  the heavy kind (`admission.plannerEvalWeight`, default 4); catalog,
  profiling, and cutoff evals are the small kind (weight 1).

A grant is fixed for the lease's lifetime: the daemon never shrinks a lease
mid-invocation, so a batch stays bounded by the slots it was admitted with.
Between batches the client releases and re-acquires, so a batch that finished
early returns its slots to the pool and a lane that continues can re-acquire
smaller when the machine grew busy; this reclaims the idle slots of a serial
tail.

The daemon accounts the slots it granted, never a client's self-reported
figures, so an untrusted client cannot inflate or deflate the machine's
accounting. Enforcement at the build comes from the explicit `--max-jobs`
command-line flag a cooperating client passes, which Nix applies over any
`nix.conf`; the daemon neither trusts nor needs a client's Nix configuration.

## Machine caps

The daemon configuration carries three positive caps:

| Key | Default | Meaning |
| --- | --- | --- |
| `admission.maxBuildJobs` | available parallelism | Maximum concurrent build job slots (sum of granted slots) |
| `admission.maxEvalUnits` | 8 | Maximum concurrent eval units (sum of eval weights) |
| `admission.maxTotal` | 32 | Maximum concurrent leases of both kinds |
| `admission.plannerEvalWeight` | 4 | Weight of the streaming planner eval; at most `admission.maxEvalUnits` |

Every acquire must fit all three caps. A build is granted the free job slots
up to the slots it requested, so under contention it starts with fewer slots
instead of waiting; it waits only while no slot is free. Caps are hard: no fairness rule,
priority, or reservation ever admits past a cap. An inconsistent configuration
is rejected at startup with the offending keys and constraints.

## Pressure gate

The daemon samples live pressure on a fixed interval (`pressure.sampleIntervalMs`,
default one second):

- Linux PSI memory pressure, the `some` average over ten seconds from
  `/proc/pressure/memory`, as a percentage.
- Linux PSI I/O pressure, the `full` average over sixty seconds from
  `/proc/pressure/io`, as a percentage. Storage is often the shared
  bottleneck of many concurrent checks before memory is.
- `MemAvailable` from `/proc/meminfo`, compared against configured
  percentages of `MemTotal`.

A source that cannot read these files yields no sample. The daemon then logs
one `unsampled` event with reason `pressureUnavailable` per outage, ends any
strain at once, and admits by the caps alone until samples return. Two
thresholds with hysteresis define a strained state:

- Enter strain when PSI memory or I/O pressure reaches its configured high
  threshold or MemAvailable falls to the configured low threshold.
- Leave strain only when both PSI values drop below their configured low
  thresholds and MemAvailable rises above its high threshold, and the
  condition holds for the configured hold-down window. A sample that breaks
  the condition restarts the window.

| Key | Default | Meaning |
| --- | --- | --- |
| `pressure.sampleIntervalMs` | 1000 | Interval between samples |
| `pressure.memorySomeHighPercent` | 20 | Memory PSI that enters strain |
| `pressure.memorySomeLowPercent` | 10 | Memory PSI below which strain may end |
| `pressure.ioFullHighPercent` | 20 | I/O full PSI that enters strain |
| `pressure.ioFullLowPercent` | 10 | I/O full PSI below which strain may end |
| `pressure.availableLowPercent` | 10 | MemAvailable share that enters strain |
| `pressure.availableHighPercent` | 15 | MemAvailable share above which strain may end |
| `pressure.holdDownMs` | 30000 | How long every value must stay clear to end strain |

Percentages run from 1 to 100, and each low threshold must be below its high
threshold.

The separate enter and leave thresholds plus the hold-down window stop
admissions from flapping around a single threshold. While strained, the daemon
admits no new leases; queued requests wait until pressure clears. The exception
is the strain floor: an identity that holds no leases is admitted at most one
lease of the kind it requests, subject to the hard caps, so sustained pressure
caused by an outside process slows every check down but never hangs one. A
floor build lease is granted a single job slot, the least that keeps its
check moving.
Floor requests are admitted ahead of the requests that wait for relief, and a
request held by strain is logged as queued with reason `pressure`. Pressure
state transitions are logged as `strained` and `relieved` events, with reason
`pressure` and the sample that caused them; every decision carries the latest
sample.

## Fairness

Admission is fair across running checks. A fairness account is keyed on the
peer user id from `SO_PEERCRED` together with the opaque identity from
`Hello`, so one member of the socket group cannot monopolize the machine by
opening many identities: every account of one peer id shares that peer's bound.

- **Weighted round robin.** The daemon serves queued requests across fairness
  accounts in weighted round-robin order and first-in-first-out order within
  one account. Each account's weight comes from its priority class: the
  `interactive` class carries a configured weight above `normal`.
- **Priority.** Capacity is scarce while at least one request is queued and at
  least one free slot would be granted to a different account. While capacity
  is scarce, requests from interactive accounts are preferred over normal
  ones. Priority changes ordering, never caps.
- **No starvation.** A request that has waited beyond the configured maximum
  wait is served next when capacity frees, ahead of turn order, so no account
  waits indefinitely while others are admitted.
- **Reserved minimum leases.** With `admission.reservePerIdentity` enabled
  (default), every active identity reserves capacity for at least one eval
  lease and one build lease, served ahead of shared-pool requests within the
  caps. The reservation removes the circular wait between a check holding an
  eval lease and waiting for a build while another holds the reverse, so every
  running check makes progress and the machine cannot deadlock on admission.
  The connection bound and startup validation make the guarantee unconditional:
  the daemon admits at most `admission.maxIdentities` identities and refuses to
  start when `admission.maxTotal < 2 * admission.maxIdentities`, so the
  reserved minimums always fit and the guarantee covers every admitted
  identity.
- **Per-identity and per-peer bounds.** An identity holds at most a configured
  maximum number of concurrent leases and a peer id at most a configured
  maximum number of active identities; further acquires are queued until
  capacity frees. These bounds cap what one greedy or hostile client can
  occupy at any moment.

## Queue and connection bounds

The daemon bounds queued acquire requests and concurrent connections with
configured maxima. `admission.maxQueued` (default 256) bounds the queue, and
one connection queues at most a quarter of it, so a single client cannot fill
the queue for every other. `admission.maxConnections` (default 64) admits
acquires only from the oldest connections up to the bound; a newer connection
receives `Busy` until an older one closes. Exceeding a bound answers `Busy`, a
transient refusal the client retries with backoff. Once twice
`admission.maxConnections` connections are open, the daemon closes each new
connection at accept, before any thread serves it, and logs the refusal, so a
misbehaving client cannot exhaust the daemon's threads. Bounds keep daemon
state proportional to configured limits regardless of client behavior.

## Weights

Admission uses configured static weights only. The optional estimated memory
cost on an acquire request is advisory: the daemon records it for status and
never admits on it. Learned weights derived from past runs are a later
extension; the identity registry and advisory estimate field are their
extension points.

## Configuration validation

The daemon validates its configuration before listening and refuses to start
on an invalid file, reporting the offending keys with their constraints:
non-positive caps, an inconsistent `maxTotal`, `maxTotal` below twice
`maxIdentities`, inverted or equal pressure thresholds, a non-positive
hold-down window, a non-positive planner eval weight, a non-positive maximum
wait, a per-identity maximum below the reserved minimum of two, or unknown
keys. The NixOS module generates this configuration and is its usual author.