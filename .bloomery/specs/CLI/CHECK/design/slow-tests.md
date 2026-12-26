# Slow tests

Enable `static:slow-tests` with `checks.slowTests.enable`. Templates and config
upgrade recommend true. Omission disables the policy. Each finding fails the
check and remains available through check failures and check details.

Use a positive `thresholdMs` (default 1000), inclusive. Inspect Cargo integration
test targets, test functions and cfg(test) modules. Match thread and Tokio
sleep calls with literal Duration::from_secs or from_millis arguments, including
sleep_until with an instant plus a duration. Ignore computed durations.

Both Rust call names contain `sleep`. Skip the Rust wait visitor for a
parsed file without those bytes. Still resolve its child modules and
report source errors. Use syntax to decide whether a candidate is a wait.

Scan Playwright spec paths and JS/TS sources under `checks.slowTests.playwrightRoots`
(default `["packages/playwright"]`). List custom playwrightTest source directories
here to include their helpers. Flag literal waitForTimeout and setTimeout delays.
Identify path, line and call. Recommend a controlled clock or a condition wait.

Map exact repository paths to nonblank reasons under
`[checks.slowTests.exceptions]`, e.g. `"tests/clock.rs" = "Measures OS timer drift"`.
For one function use `#[cfg_attr(any(), bloomery(slow = "Measures OS timer drift"))]`.
For one Playwright test use `tag: ['@bloomery:slow Measures browser timer drift']`.
These exceptions do not supply requirement evidence.
