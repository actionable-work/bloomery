# Status reporting

`bloomery daemon status` reports the daemon's live state. It connects to the
socket named by `--socket` or `BLOOMERY_DAEMON_SOCKET`, requests one snapshot,
and prints it. The command is read-only: it never admits, reclaims, or
modifies admission state, and it requires no workspace flake or configuration.

The snapshot exchange is a protocol minor-version feature: the status request
is sent only once the version exchange negotiated minor version 1 or higher,
and a connection that negotiated a lower minor is refused a snapshot. Neither
a snapshot nor its refusal admits, reclaims or modifies admission state.

## Snapshot

The snapshot carries:

- **Daemon**: version, protocol version, socket path, uptime, configured caps
  and bounds, and the cumulative admitted, queued, released and reclaimed
  counts per lease kind. The daemon tracks these figures in bounded memory:
  counters only, with no per-lease history.
- **Pressure**: the latest PSI memory and I/O samples, MemAvailable, the
  strain state, the configured thresholds, and the time spent strained since
  start.
- **Checks**: one row per connected identity with its peer user id, priority
  class, requested slots across held and queued builds, granted job slots and eval units, lease counts, queued acquire count
  with its wait, and last activity.
- **Totals**: concurrent build job slots, eval units, and leases by kind,
  each against its cap, plus the current queue depth overall and by kind, the longest current
  queue wait, and the connection count.

Identity rows make an oversubscribed or stalled machine diagnosable from one
command: which check holds the leases, which is queued, and what pressure the
daemon saw when it decided.

## Output

Human output is a compact table with the daemon, pressure, and totals
sections first. The table labels the status client's own connection in the
checks section, so the reader sees which row is itself. `--json` emits the
same snapshot as one structured JSON document, following the shared CLI
output contract.

## Unreachable daemon

When the socket is unreachable — no daemon, wrong path, or no permission —
the command exits nonzero with an error naming the socket path and the likely
causes: the daemon is not running, the path is wrong, or the caller is outside
the socket group. A protocol version rejection is reported the same way, and
so is a daemon that negotiated a minor version below the status feature: the
exchange fails as a version error naming the socket and the likely cause —
the daemon is too old.
