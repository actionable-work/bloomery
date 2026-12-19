# Packaging

## NixOS module

The Bloomery flake exposes a NixOS module for the admission daemon. The module
installs the daemon as a systemd service from the Bloomery package — the daemon
is a `bloomery` subcommand, so there is no separate binary or store closure to
keep in sync.

Module options:

| Option | Meaning |
| --- | --- |
| `services.bloomery-daemon.enable` | Install and start the daemon |
| `services.bloomery-daemon.package` | The Bloomery package providing `bloomery` |
| `services.bloomery-daemon.socketPath` | Unix socket path, default under `/run/bloomery` |
| `services.bloomery-daemon.socketGroup` | Group allowed to connect |
| `services.bloomery-daemon.settings` | Admission caps, pressure thresholds, and fairness weights rendered into the daemon configuration |

The module creates the socket group and a dedicated dynamic system user with
no home directory and no login shell. The user owns the runtime directory and
the socket; the group only gains connect permission.

## Socket activation and lifecycle

The module defines a systemd socket unit and a matching service unit. The
socket unit owns the socket path, its group, and its permissions; the service
starts on first connection and inherits the listening socket. The daemon
accepts the inherited file descriptor through the standard socket-activation
environment and also binds the configured path when started without
activation, so `bloomery daemon serve` works unchanged outside systemd. An
inherited socket keeps the permissions its unit gave it, and the daemon leaves
its path in place at exit. The daemon marks the descriptor close-on-exec and
clears the activation variables once it has read them. Activation addressed to
the daemon that passes other than one descriptor, or a descriptor that is not a
listening Unix stream socket, stops the daemon at startup with an error; it
never falls back to binding the path.

The service stops cleanly on SIGTERM: it stops accepting, notifies connected
clients with `Goodbye`, and exits. systemd restarts it on failure and on the
next connection after a stop; clients detect the restart through their
deadlines and heartbeat expiry and reconnect with backoff, resuming
coordination instead of falling back permanently.

## Configuration

The module renders the daemon configuration file from `settings` and passes it
with `--config`. The file carries the admission caps, pressure thresholds, and
fairness weights described in [admission](admission.md); the daemon validates
it at startup and refuses to start on an invalid file. Daemon configuration is
system configuration: workspace `.bloomery/config.toml`, the schema catalog,
and templates are not involved.

## Socket discovery for clients

Clients find the socket through `BLOOMERY_DAEMON_SOCKET`, set per process by
the runner, agent, or developer that opts in. `bloomery daemon status` accepts
`--socket` for the same purpose. There is no implicit well-known path probe;
an unset variable means no coordination.

## Containers

Containers that share the host Nix daemon join machine coordination by
bind-mounting the host socket into the container and running the client
process with the socket's group, so the container can connect without root.
The module documentation describes the bind-mount, the group mapping for both
Docker-style and podman-style runtimes, and the `BLOOMERY_DAEMON_SOCKET`
setting inside the container. The host Nix daemon remains the single build
authority; the mounted socket only carries admission decisions.
