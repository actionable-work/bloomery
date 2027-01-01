# Wire protocol

The protocol runs over one Unix socket per connection. Each message is a
UTF-8 JSON frame prefixed with its length as a big-endian 32-bit integer.
The frame limit is 64 KiB. A larger or malformed frame is answered with
`Reject` and closes that connection, since the stream cannot be
resynchronized, without terminating the daemon or other connections. The
daemon bounds each connection's outbound buffer; a client that stops
reading is disconnected once its buffer exceeds the configured bound, and its
leases and queued requests are reclaimed like any closed connection.

## Versioning

Every connection opens with a version exchange. The client sends `Hello`; the
daemon answers `Welcome` or `Reject` and closes. The protocol carries a major
and a minor version.

The daemon supports one major version at a time. A `Hello` naming a different
major is rejected with an explicit version error naming both majors. When the
majors match and the minors differ, the daemon negotiates the lower of the two
minor versions and answers `Welcome` carrying the negotiated version; the
client then uses only features of the negotiated minor. The status exchange —
the `Status` request and its `Snapshot` reply — is a minor-version feature:
it is available from minor version 1 on, and a connection that negotiated a
lower minor is refused a snapshot. A client that receives
a rejection continues under local limits instead of failing the run. Bumping
the major version is a protocol change with a documented migration; adding
optional fields never changes the major version.

## Messages

| Message | Direction | Fields |
| --- | --- | --- |
| `Hello` | client → daemon | protocol version, opaque check identity, optional priority class |
| `Welcome` | daemon → client | negotiated protocol version, lease kind summary, heartbeat interval |
| `Reject` | daemon → client | reason code (`version`, `malformed`, `frameTooLarge`, `protocol`, `helloTimeout` or `identityTooLong`), message; the version message names both majors |
| `Acquire` | client → daemon | request identifier, lease kind (`eval` or `build`), eval sub-kind or requested build slots, optional estimated memory cost and record key |
| `Admitted` | daemon → client | request identifier, lease identifier, and for build leases the granted job slots |
| `Busy` | daemon → client | request identifier, reason; the queue or connection bound was exceeded |
| `Heartbeat` | daemon → client | none; liveness signal while a request is queued or the connection is idle |
| `Release` | client → daemon | lease identifier |
| `Status` | client → daemon | none; read-only snapshot request |
| `Snapshot` | daemon → client | the status snapshot described in [status](status.md) |
| `Goodbye` | daemon → client | reason; sent on graceful shutdown |

The identity is an opaque string of at most 256 bytes chosen by the client,
stable for one run, and used only as a fairness key together with the
connection's peer credentials (see [admission](admission.md)). The daemon
never interprets, stores outside memory, or logs secrets from it; clients use
a workspace root and run identifier. The priority class is `interactive` or
`normal`, default `normal`.
The estimated memory cost is advisory in bytes; the daemon records it for
status and never admits on it.

From minor 2, a client may include an unsigned 64-bit `recordKey` for a
strict catalog or planner evaluation. Omit the field on earlier connections.
The key is a scheduling hint. It carries neither source paths nor results.

The request identifier is chosen by the client and unique among the requests
in flight on that connection. One connection multiplexes several concurrent
acquirers — the scheduler's two build lanes, the planner's cutoff build, and
the evaluation workers — so every `Admitted` and `Busy` carries the request
identifier of the `Acquire` it answers.

A message the connection's state does not allow is a protocol error: a lease
message before `Hello`, a second `Hello`, a request identifier already in
flight, a build asking for zero slots, or a `Release` of a lease the
connection does not hold. The daemon answers `Reject` with the `protocol`
reason and closes the connection, reclaiming what it held. The one exception
is a `Status` on a connection that negotiated below the status minor: the
daemon answers `Reject` and otherwise leaves the connection and its leases
untouched, because the status exchange never changes admission state. Fields a message
does not define are ignored and never reach daemon state.

The protocol carries lease counters, identities, priorities, grants, and
estimates only. It carries no build inputs, store paths, derivation content,
or code, so a malicious client gains no execution or privilege path through any
message.

## Admission and queueing

The daemon admits a lease request only when the machine caps, the pressure
gate, and the fairness gate all pass (see [admission](admission.md)). A request
that passes is answered immediately with `Admitted`. A request that fails only
the caps or pressure gate is held by the daemon in its fairness queue; the
daemon pushes the `Admitted` later, when capacity frees. There is no client
polling: the client sends `Acquire` once and waits for the pushed `Admitted`,
a `Busy`, or connection loss.

A queued request may wait arbitrarily long, so the daemon sends a `Heartbeat`
on every connection with a queued request or that is otherwise idle, at the
interval named in `Welcome`. The client bounds each exchange with a read
deadline but treats any incoming message — `Heartbeat`, `Admitted`, or `Busy` —
as liveness and refreshes that deadline. A bounded client deadline therefore
coexists with an unbounded queue wait: the client detects only genuine daemon
loss (no message before the deadline), never a long legitimate wait.

## Lease lifecycle

A reply can precede its decision log entry. Independent connections can
record decisions in a different order from their replies.


1. The client connects, sends `Hello`, and waits for `Welcome` or `Reject`
   under a bounded deadline.
2. Before starting evaluation work or submitting a batched build, the client
   sends `Acquire` with a fresh request identifier.
3. The daemon answers `Admitted` immediately or pushes it after queueing. A
   bound-exceeded request receives `Busy`, a transient refusal the client
   retries with backoff while the connection is healthy.
4. The client holds the lease while the work runs and sends `Release` when it
   finishes. Releasing makes the capacity available to admission immediately.
5. A build lease's grant — its job slots — is fixed for the lease's
   lifetime. The daemon never shrinks or revokes a running lease, so a
   batched invocation's parallelism stays bounded and stable.
6. When a connection closes for any reason, the daemon reclaims every lease
   held on that connection and discards its queued requests. Leases are
   connection-scoped: a crashed client cannot leak capacity.

The daemon never reclaims a held lease out of band: a running `nix build`
cannot be revoked, so no message announces a mid-flight revocation. A lease
ends only through `Release` or connection close, and shutdown notifies clients
with `Goodbye`.

## Connection and queue bounds

The daemon bounds concurrent connections and queued acquire requests with
configured maxima. Beyond either bound, new acquires receive `Busy` instead of
unbounded queueing, which keeps a flooding client from growing daemon state
without limit; past twice the connection bound the daemon closes new
connections at accept. One connection queues at most a quarter of the queue
bound. Outbound buffers are bounded per connection as described above.
Every protocol exchange on the client side carries a read deadline that any
incoming message refreshes; an expired deadline is treated as daemon loss. See
[client integration](client.md).

The daemon configuration carries the transport settings beside the admission
caps:

| Key | Default | Meaning |
| --- | --- | --- |
| `daemon.heartbeatIntervalMs` | 5000 | Silence on a connection before the daemon sends `Heartbeat` |
| `daemon.helloTimeoutMs` | 10000 | Time a new connection has to send `Hello` before the daemon rejects and closes it |
| `daemon.outboundBufferBytes` | 262144 | Queued outbound bytes before a client is disconnected; at least 1024 |
| `admission.maxQueued` | 256 | Acquire requests waiting in the queue before new ones receive `Busy` |

## Future shapes

The handshake, identity registration, and lease kinds are the extension
points. A warm evaluator adds an evaluation-deduplication message beside
`Acquire` without changing lease accounting. Remote builders address a build
lease as a ticket to a remote executor without changing fairness or pressure
policy. Lease renewal with a maximum hold time can be added later for clients
that stay connected but stall; connection-scoped reclaim and per-identity
bounds already limit the damage.
## Client dependency boundary

The admission and status clients share framing, negotiation, snapshot types and
bounded socket operations. Production clients exclude the broker and daemon
configuration. The server converts pressure thresholds into wire values.
Client integration tests exercise the real server.
