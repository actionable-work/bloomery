# Dependency policy checks

Dependency policy checks evaluate each selected workspace member's resolved
dependency context. They join package identities, versions, and sources from
`Cargo.lock` with active edges and Cargo license metadata from `bloomery.lock`.
They do not compile the inspected crates or invoke Cargo, `cargo-audit`, or `cargo-deny`.

## Check selection

`checks.enable` gates the generated Nix checks. Each of
`checks.vulnerabilities.enable`, `checks.licenses.enable`, and
`checks.bans.enable` enables its own check family and defaults to `false`.
Bloomery generates one `<member>:vulnerabilities`, `<member>:licenses`, or
`<member>:bans` check for every selected workspace member whose corresponding
policy is enabled. A check covers that member's transitive dependency context,
excluding the member itself. `build.members` limits the members with checks;
`build.unify` does not change their dependency contexts.

Every dependency policy check requires a supported `bloomery.lock` whose
`cargo-lock-hash` matches the current `Cargo.lock`. This freshness requirement
applies even when `checks.lockFreshness.enable` is disabled. A missing, older,
or stale Bloomery lock fails evaluation with guidance to run `bloomery sync`.

Each member's dependency context is walked once, breadth first, and shared by
its vulnerability, license, and ban checks. The first path that reaches a
package is the example path reported for it.

Nix passes member IDs, dependency paths, package metadata and policy settings
to a Bloomery Rust executable built for the build platform with checks disabled.
License and vulnerability derivations run the executable to determine verdicts.
Warnings appear in the successful check log. Denied findings fail
the check derivation and print the member, offending package and version, and
an example dependency path from the member to that package.

## Vulnerability scan

The optional `rustsecAdvisoryDb` argument to `mkFlake` is a path to a pinned
RustSec advisory database source tree supplied by the consuming flake. The
argument is required when both `checks.enable` and
`checks.vulnerabilities.enable` are true and is not a config.toml value.
Bloomery reads the locked database when the check runs. The check uses
only the supplied database.

Bloomery reads RustSec advisory records and compares their package names and
Cargo SemVer version ranges with registry packages in each member's resolved
context. One derivation reads the database once for all members. It parses
fenced TOML, takes titles from Markdown and tolerates additional metadata.
It validates both the crates and rust collections, indexing all
advisories by package in one file for member checks. Toolchain records cannot match
same-named registry packages. A repository check compares sorted IDs with
the filenames of every advisory in both collections of a pinned snapshot.
The matcher evaluates version selectors with Cargo SemVer rules. RustSec
records apply to crates.io packages. The check identifies the registry by
its exact index URL, ignoring a trailing slash.
RustSec `patched` and `unaffected` ranges determine which versions are affected;
when neither range is present, every version is affected. Withdrawn advisories
are ignored. Matching is conservative and does not narrow findings by operating
system, architecture, or function-level reachability.

An exact ID in `checks.vulnerabilities.ignoreAdvisories` suppresses that
advisory. Other non-informational advisories deny the check. Informational
categories use
`checks.vulnerabilities.informational` values of `warn`, `deny`, or `ignore`.
`unmaintained`, `unsound`, `notice`, and unknown categories default to `warn`.
If an advisory has more than one informational category, the most severe
configured outcome applies: `deny`, then `warn`, then `ignore`. An unsupported
advisory schema, unreadable record or invalid version selector fails the check by filename even if the package
is absent from the graph.

## License compatibility

`bloomery.lock` records each package's optional Cargo `license` expression and
`license-file` path from the metadata snapshot used to generate its graph. The
license check parses SPDX expressions in Rust from that metadata or an explicit
`checks.licenses.overrides` entry keyed by package selector. A license file by
itself is not an SPDX expression. An external dependency without a declared
expression or override fails the check. A malformed external package expression
also fails the check; an invalid configured expression is a configuration
error. Bloomery's Rust packages inherit `MIT OR Apache-2.0` from the root
`[workspace.package]` metadata. The repository includes the corresponding full
license texts as `LICENSE-MIT` and `LICENSE-APACHE`, with 2026 Actionable Work,
LLC copyright notices in both files.

Each distinct license expression is parsed and classified against the allow
and deny lists once per member check. Exceptions apply per package after classification.

Workspace packages are first-party dependencies. The license check accepts them
without requiring or evaluating their license metadata, overrides, or global
allow and deny entries. External dependencies continue through the normal
expression and policy checks.

In addition to SPDX `AND`, `OR`, and `WITH` operators, the parser accepts Cargo's
deprecated slash-separated license syntax. Each `/` is interpreted as `OR`, so
legacy metadata remains subject to the same configured policy as an equivalent
SPDX expression.

`checks.licenses.allow` and `checks.licenses.deny` contain SPDX license IDs or
license-with-exception pairs. Entries and metadata use the same canonical
spacing for matching. An empty `allow` list means there is no allowlist;
a non-empty list restricts accepted licenses. In an SPDX expression, `AND`
requires every branch to pass, `OR` passes when at least one branch passes, and
`WITH` is evaluated as a single license-and-exception pair. Deny rules exclude
matching branches. `checks.licenses.exceptions` lists package selectors that
are exempt from the global allow and deny lists; an exception does not supply a
missing license expression, so the package also needs a license override when
its metadata has no expression.

Package selectors match a canonical Cargo package name or an exact
`name@version`. In override table keys, selectors that are not valid TOML bare
keys are quoted. License override values are complete SPDX expressions and
take precedence over package metadata for the matching package.

## Package bans

`checks.bans.allow`, `checks.bans.deny`, and `checks.bans.exceptions` contain
package selectors. An empty `allow` list imposes no allowlist; a non-empty list
permits only matching packages. `deny` rejects matching packages even when
they also appear in `allow`. `exceptions` is applied last and permits a matching
package regardless of either list. A selector that matches a package reports
the dependency path in the affected member's check.

## Configuration

```toml
[checks.vulnerabilities]
enable = true
ignoreAdvisories = []

[checks.vulnerabilities.informational]
unmaintained = "warn"
unsound = "warn"
notice = "warn"
unknown = "warn"

[checks.bans]
enable = true
allow = []
deny = []
exceptions = []

[checks.licenses]
enable = true
allow = ["Apache-2.0", "BSD-3-Clause", "CDLA-Permissive-2.0", "ISC", "MIT", "Unicode-3.0"]
deny = []
exceptions = []

[checks.licenses.overrides]
legacy-crate = "MIT OR Apache-2.0"
```

## Registry releases

Publish sorted `yank-expiries.txt` rows with a UTC Unix deadline in seconds,
a space and the exact crate selector. Read legacy JSON from cached outputs
when the text file is absent.

Run `bloomery sync --update` first. Consider a reviewed exception only when sync cannot move the pin. Under `[checks.yanked.exceptions]`, each exact selector accepts a nonempty reason string or a table with `reason` and optional `until` (YYYY-MM-DD). Reject expired exceptions after the specified UTC day.
Check each exception once per workspace. Remove stale exceptions when a pin
disappears or is no longer yanked. Stale exceptions fail the policy.
Plain `nix flake check` may reuse a cached pass after expiry. Only
`bloomery check` enforces expiry against cached outputs.

The optional `workspace:yanked` policy covers every crates.io pin in Cargo.lock, including inactive targets. It reads version-6 lock snapshots without network access. Templates enable the check and configuration upgrades recommend it.
Reject yanked crates.io pins using synchronized metadata with an actionable diagnostic.
Accept only exact version exceptions with a nonempty reason.
Request sync when enabled yank checks lack release metadata.
