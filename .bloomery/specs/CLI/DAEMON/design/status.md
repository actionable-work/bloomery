# Status reporting

`bloomery daemon status` reports the daemon's live state. It connects to the
socket named by `--socket` or `BLOOMERY_DAEMON_SOCKET`, requests one snapshot,
and prints it. The command is read-only: it never admits, reclaims, or
modifies admission state, and it requires no workspace flake or configuration.

## Snapshot

The snapshot carries:

- **Daemon**: version, protocol version, socket path, uptime, configured caps
  and bounds.
- **Pressure**: the latest PSI memory sample, MemAvailable, the strain state,
  and the configured thresholds.
- **Checks**: one row per connected identity with its peer user id, priority
  class, held job slots and eval units, lease counts, queued acquire count
  with its wait, and last activity.
- **Totals**: concurrent build job slots, eval units, and leases by kind,
  each against its cap, plus queue depth and connection count.

Identity rows make an oversubscribed or stalled machine diagnosable from one
command: which check holds the leases, which is queued, and what pressure the
daemon saw when it decided.

## Output

Human output is a compact table with the daemon, pressure, and totals
sections first. `--json` emits the same snapshot as one structured JSON
document, following the shared CLI output contract.

## Unreachable daemon

When the socket is unreachable — no daemon, wrong path, or no permission —
the command exits nonzero with an error naming the socket path and the likely
causes: the daemon is not running, the path is wrong, or the caller is outside
the socket group. A protocol version rejection is reported the same way.
