---
name: bloomery-testing
description: Use when designing Rust tests, checking invariants, reproducing races or speeding up a test suite.
---

# Design a test that catches the fault

## Choose the smallest useful test

- Start with a unit test. Pass time and events into decision logic so a retry
  policy can be tested without launching a worker.
- Exercise component wiring in process with a fake dependency. Start a real
  process for behavior such as signal handling. Reserve a VM for kernel or
  boot behavior and use two hosts only when their interaction matters.
- State what each system scenario proves and why it needs that environment.
  Give independent scenarios separate derivations so they can run in parallel
  and a change to one fixture need only invalidate its own check.

## Check the contract

Compare a growing collection by name against its source of truth in both
directions. Report missing, unexpected and changed entries. A fixed count
would miss one command replacing another, and position depends on ordering.

Name the invariant before writing a property test. Generate bounded operation
sequences with a fixed seed for replay. Compare outcomes and state after each
step with a small independent model that calls no production logic. Include
refused operations. For example, after a rejected duplicate insert, reading
the key must still return the original value. Use shrinking to isolate
a small failing sequence and keep it as a named regression test.

Plant the fault each new test targets or temporarily remove the fix. Observe
the intended assertion fail once, restore the code and rerun the test.
A failure during setup proves nothing about the assertion.

## Control the order

Inject or pause the clock. Advance it across boundaries without real sleeps
or reading today's date. Wait for a readiness event and use a barrier to
force a race. A wall timeout only guards against hangs. For a flake, check
whether production can reach the same order, reproduce it deterministically
and fix the cause. A passing retry leaves the race unexplained.

Give each test private data and a scratch directory. Bind to port zero and
retain the listener to avoid a bind race. Set environment and working
directory on the child. Join tasks and reap processes before returning.

## Keep independent cases parallel

Limit integration programs per crate. Each top-level file matching
`tests/*.rs` costs a compile and link. Group related modules under
`tests/behavior/main.rs` and declare shared helpers there once with
`mod support;`. Give a case its own program if it must change process-wide
state or capture global logs that concurrent cases could contaminate.

Use `bloomery check timings --run RUN --tests` to find long cases. Build
large state once per sequence and carry it forward. Inspect changes at each
step and check the full state at checkpoints and at the end. Split independent
histories into separate tests so one serial loop cannot hold up the entire
derivation. Preserve every case and verify the same faults still fail.

## Tests that need a service

Run `bloomery test-service ./service-package -- cargo test` with a built
package containing one program in `bin`, or pass the executable directly.
To extend the default 60-second readiness deadline, use
`bloomery test-service ./service-package --timeout 90 -- cargo test`. The service prints one JSON line of string environment variables
when ready and exits on stdin EOF. Keep values out of stderr. Give each test
its own data prefix. Fail with the local command when a variable is missing.

Set `forbidIgnored = true` in `checks.tests` to enable
`static:ignored-tests`. It checks inactive code and macro bodies too.
