# The report names the machine, revisions, toolchain, and parallelism.
{context}:
context.reportCheck {
  name = "report-metadata";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-RESULTS-003"
    "REPOSITORY-BENCHMARKS-HARNESS-008"
  ];
  script = ''
    for line in "CPU: Benchmark CPU Model" "Cores: 8 physical / 16 logical" "Memory: 32.0 GiB" \
      "Target system: x86_64-linux" "nixpkgs: 0000000000000000000000000000000000000000" \
      "Rust: rustc 1.90.0" "max-jobs: 1" "cores: 16" "## Process" "crane inputs: crane 0123456789ab"; do
      grep -qF -- "$line" "$report/current.md"
    done
  '';
}
