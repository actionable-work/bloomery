# Tests that need a service

Test services require Linux or macOS at compile time.
Each foreground service starts in an empty directory and a separate process
group. Services start concurrently. Each announces one newline-terminated JSON
object of string environment variables within a shared deadline (60 seconds by
default). Variable names use ASCII letters, digits and underscores with a
non-digit first character. Keys are unique across the run. Values stay private.

A termination signal during startup cancels the run. Each started service receives one stop request and each failed service has one diagnostic, including concurrent failures.

The command inherits the combined variables and receives termination signals.
The runner returns its exit status. Failure exposes service stderr from private
files. Early exit, invalid readiness or timeout fails startup and stops every
group. An independent supervisor closes service stdin on shutdown or runner
death. After at most ten seconds it kills the remaining group and the direct
child, even if that child has changed groups.

The optional static ignored-test policy rejects Rust ignore attributes in
inactive code and macro bodies. It also checks direct missing-variable returns
in test functions, including bare returns and `return Ok(())` after optional
printing. Exclude vendor directories.

Select the only visible program in bin and preserve its invocation name.
A command stopped by terminal job control fails with a diagnostic. Keep group
leaders waitable until signaling ends. Close both socket directions when a
supervisor exits. A hard kill of the supervisor fails the run immediately.
Service descendants can survive. The foreground service dies on Linux and
can survive on macOS. During normal shutdown Linux supervisors adopt, kill
and reap descendants across sessions. On macOS keep children in the group.

The test command survives a hard kill of the runner. Background processes
left by the command survive normal completion.

Distinguish the stop deadline from unsuccessful exit. Replace raw, decoded and
JSON-encoded values in failure logs even for invalid or nested announcements.
