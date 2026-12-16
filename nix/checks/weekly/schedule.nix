{
  pkgs,
  root,
}: let
  workflow = root + "/.github/workflows/weekly-benchmarks.yml";
in
  pkgs.runCommand "benchmark-schedule" {
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-WEEKLY-005"
      "REPOSITORY-BENCHMARKS-WEEKLY-006"
      "REPOSITORY-BENCHMARKS-WEEKLY-007"
      "REPOSITORY-BENCHMARKS-WEEKLY-008"
      "REPOSITORY-BENCHMARKS-WEEKLY-009"
    ];
  } ''
    workflow=${workflow}
    grep -Fx '    - cron: "17 5 * * 6"' "$workflow"
    grep -Fx '  workflow_dispatch:' "$workflow"
    grep -Fx '    runs-on: [self-hosted, nixos]' "$workflow"
    grep -Fx '    timeout-minutes: 480' "$workflow"
    grep -Fx 'permissions: {}' "$workflow"
    grep -Fx '      contents: write' "$workflow"
    grep -F 'nix run .#bench -- --refresh-baseline' "$workflow"
    grep -F 'git init -b bench-results' "$workflow"
    grep -F 'push origin HEAD:refs/heads/bench-results' "$workflow"
    if grep -Ev '^[[:space:]]*#' "$workflow" | grep -E 'pull_request|^  push:|--builder|--fixture|--scenario|--force'; then exit 1; fi
    touch "$out"
  ''
