# Evaluation budgets

Opt in with checks.evalCost.enable (recommended in templates). Budget each
project check at 2000000 thunks and 268435456 allocated bytes. Commit
.bloomery/eval-cost-summary.json separately from build durations because
evaluation can change without a rebuild. Key allowances by system and check.
Accept first observations in write mode and report first excesses as notices
in no-write mode. Allow regressionPercent (default 10) only on previously
accepted excesses, independently per metric. Retire recovered allowances.
Never increase allowances automatically. Keep no-write runs read-only.

Use the catalog's project additions including overrides. Treat plain flakes
as project checks. Profile selected checks on adoption, changed Nix sources
or flake locks, and explicit --init-eval-costs in enabled write mode. Force
a refresh for other inputs such as imported data or Nix version changes.
Reuse measurements on unchanged runs. Recheck limits even on cache hits.

Run uncached plan projections with Nix statistics. Subtract a common
projection forcing the first selected generated check when available from each projection
adding one project check. Clamp negative differences to zero. Shared work
outside that anchor can be charged to multiple checks. Small allocation
differences include evaluator overhead. Measure the selected plan separately.
Rank costs by allocation in check timings. CPU is diagnostic only.

Explain numbered findings with limits, measurements, allowances and ordered
advice to isolate modules, share evaluations, defer assertions to builders,
opt out of default selection and finally accept reviewed excesses.
