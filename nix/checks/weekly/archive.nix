{
  pkgs,
  root,
}: let
  workflow = root + "/.github/workflows/weekly-benchmarks.yml";
  harness = root + "/benchmarks/harness";
in
  pkgs.runCommand "benchmark-archive" {
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-WEEKLY-010"
      "REPOSITORY-BENCHMARKS-WEEKLY-011"
      "REPOSITORY-BENCHMARKS-WEEKLY-012"
      "REPOSITORY-BENCHMARKS-WEEKLY-014"
      "REPOSITORY-BENCHMARKS-WEEKLY-015"
    ];
  } ''
    grep -E 'uses: actions/upload-artifact@[0-9a-f]{40}' ${workflow}
    grep -F 'retention-days: 30' ${workflow}
    grep -F 'for attempt in 1 2' ${workflow}
    mkdir -p results/raw archive
    cp ${harness}/testdata/meta.json results/
    cp ${harness}/testdata/simple.crane.no-change.build.json results/raw/
    for run in 2026-12-19-060000-9-2 2026-12-19-060000-9-10 2026-12-19-070000-1-1; do
      echo "$run" > results/current.md
      bash ${harness}/archive.sh results archive "$run"
      diff -r results "archive/$run"
      cmp results/current.md archive/latest.md
    done
    for run in 2026-12-19-060000-9-2 2026-12-19-060000-9-10 2026-12-19-070000-1-1; do
      grep -F "($run/current.md)" archive/README.md
      grep -Fx "$run" "archive/$run/current.md"
    done
    sed -n '5p' archive/README.md | grep -F '070000-1-1'
    sed -n '6p' archive/README.md | grep -F '060000-9-10'
    if bash ${harness}/archive.sh results archive "$run"; then exit 1; fi
    touch "$out"
  ''
