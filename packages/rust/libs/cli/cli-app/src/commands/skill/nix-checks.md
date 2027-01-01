---
name: bloomery-nix-checks
description: Use when writing Nix checks, profiling plan evaluation or fixing evaluation budget findings.
---

# Writing Nix checks

Evaluation is on the critical path. Bloomery needs the selected derivation
paths before it can schedule builders. A cached check can still delay every
other check. For a service contract, start with a Billet definition in the
`billets` callback. Its validationCheck already supplies a check. Test the
definition directly when deployment wiring is irrelevant.

Give independent system scenarios separate derivations so they can run
concurrently and reuse cached results separately. Reserve a VM for behavior
that requires a real kernel or host interaction.

## Limit each check's inputs

Pass the check only the files or built packages it reads. Referencing a
whole checkout from a script or environment variable makes unrelated edits
change the derivation. For example, a fixture directory and one schema
can share a source tree with their original relative paths.

```nix
lib.fileset.toSource {
  root = ./.;
  fileset = lib.fileset.unions [./fixtures ./schema.json];
}
```

Use the filtered tree in every argument and environment variable. A path
such as `${self.outPath}/checks/run.py` still carries the entire checkout.
Pass a standalone script as `${./checks/run.py}` or include it in the
filtered tree when it locates files relative to itself. Supply tools only
to checks that invoke them.

Compare the check's `drvPath` before and after edits to a fixture and
then an unrelated file. Only the fixture edit should change it. For Rust
members, see `testOnlyFileset` and `test.fileset` in the workspace skill.

## Keep builds out of evaluation

When planning reports import from derivation, move the read of the named
output into the check builder. For an unavoidable read, put the exact check
attribute and a nonblank reason in `checks.allowIFD`. The exception applies
to that attribute on every system. Bloomery plans other checks separately.
If discovery itself requires a build, document a nonblank reason in
`checks.allowWorkspaceIFD`. This permits builds for the whole workspace.

## Replace a full system per case

Never instantiate eval-config or nixosSystem per test case. For example,
a server module test might evaluate a whole host once to check its port,
again to check its user, and again to check its enabled state. Instead,
isolate the module with lib.evalModules, stub only the external options it
uses, and project many assertions from one evaluation per configuration.

For a module declaring services.demo.port and setting the following
systemd fields, adapt this expression inside a check with lib and pkgs.

```nix
let
  evaluated = lib.evalModules {
    modules = [
      ./server.nix
      {
        options.systemd.services.demo.serviceConfig = {
          User = lib.mkOption { type = lib.types.str; };
          ExecStart = lib.mkOption { type = lib.types.str; };
        };
        config.services.demo.port = 8080;
      }
    ];
  };
  service = evaluated.config.systemd.services.demo.serviceConfig;
  facts = pkgs.writeText "server.json" (builtins.toJSON {
    inherit (service) User ExecStart;
  });
in pkgs.runCommand "server-contract" { nativeBuildInputs = [ pkgs.jq ]; } ''
  jq -e '.User == "demo" and (.ExecStart | contains("8080"))' ${facts}
  touch "$out"
''
```

Keep the projection small. Render JSON at evaluation time and assert in
the builder. Reserve a full boot or deployment test for an opt-in output
outside the default check set.

In the platform server-module example (W0), replacing repeated full-system
evaluations with shared module checks cut server-module CPU from 154 to
27 seconds. Plan CPU fell from 172 to 42 seconds, thunks from 205 million
to 30 million and allocations from 24.0 to 3.5 GB. Measure your own plan
before setting a target.

## Measure before raising limits

Run `NIX_SHOW_STATS=1 nix eval --no-eval-cache .#checks.x86_64-linux.server.drvPath`
with the actual system and check. Compare uncached projections on the same
Nix version. In the Bloomery repository, `nix run .#bench-quick -- REV`
interleaves builds against a compatible Git revision.

Local checks enforce valid fresh and cached evaluation measurements. They
stop unfinished profiles at completion and only note missing measurements. Nonempty `CI` except `0` or `false` (case-insensitive) enforces enabled budgets. Override with
`bloomery check --eval-costs=enforce` to wait and fail on excesses,
`bloomery check --eval-costs=report` for warnings or
`bloomery check --eval-costs=off` to skip profiling.
Initialization always waits for a full refresh.

Enable `checks.evalCost` and run `bloomery check --init-eval-costs` to
refresh selected measurements. Refresh after changing imported data. Use `bloomery check timings` to rank project checks by
allocation and `bloomery check details f1` to inspect a finding. Costs
subtract a shared projection and can overlap. Compare plan totals for matching selections.

Samples depend on the workspace root, Nix version, Nix files, manifests, locks and configuration.
Only explicit initialization adopts
unlisted excesses. Run `bloomery config upgrade` to migrate decision files.

Defaults allow 2 million thunks and 256 MiB per project check. CPU is
diagnostic. A previously accepted excess has 10 percent headroom per
metric until explicitly removed. Isolate modules, share evaluations, move
assertions into builders and separate expensive integration work before
reviewing any increase. Commit the reviewed .bloomery/eval-cost-summary.toml.
