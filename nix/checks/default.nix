{
  lib,
  pkgs,
  nixpkgs,
  bloomery,
  workspace,
  treefmt,
  docsPackage,
  system,
  root ? ../..,
}:
(import ./playwright.test.nix {inherit pkgs workspace;})
// (import ./playwright-workers.test.nix {inherit pkgs workspace;})
// (import ./crate-archives {inherit pkgs lib;})
// (import ./builder-linking.nix {inherit pkgs lib;})
// (import ./seeded-tests.nix {inherit pkgs lib;})
// (import ./build-script.nix {inherit pkgs lib;})
// (import ./separate-output.nix {inherit pkgs lib;})
// (import ./separate-settings.nix {inherit pkgs lib;})
// (import ./single-program.nix {inherit pkgs lib;})
// (import ./test-execution.nix {inherit pkgs lib;})
// (import ./unused-dependencies {inherit pkgs lib;})
// (import ./lock-format {inherit pkgs lib;})
// (import ./rustsec.nix {inherit pkgs bloomery;})
// {
  "core:daemon-contracts" = import ./daemon-contracts.nix {inherit pkgs;};
  "core:build-tools-laziness" = import ../../lib/builders/build-tools.test.nix {inherit pkgs;};
  "core:check-command-catalog" = import ./check-command-catalog.test.nix {inherit pkgs lib system;};
  "core:library-name-reader" = import ./library-name-reader.nix {inherit pkgs lib;};
  "core:private-test-inputs" = import ./private-test-inputs.nix {inherit pkgs lib workspace;};
  "core:member-exclusions" = import ./member-exclusions.nix {inherit pkgs;};
  "core:clippy-reports-compile-errors" = import ./clippy-reports-compile-errors.nix {inherit pkgs lib;};
  # A generated database exercises the full check without evaluation-time reads.
  "core:vulnerability-policy" =
    (bloomery.mkWorkspace {
      root = ../../tests/basic-workspace;
      source.members = ["bin-calc"];
      checks.enable = true;
      checks.vulnerabilities.enable = true;
      rustsecAdvisoryDb = pkgs.writeTextDir "crates/itoa/RUSTSEC-2024-9999.md" ''
        ```toml
        [advisory]
        date = "2024-01-01"
        id = "RUSTSEC-2024-9999"
        package = "itoa"
        informational = "notice"
        [versions]
        patched = []
        ```
        # Fixture notice
      '';
    }).checks."bin-calc:vulnerabilities";
  "core:unit-tests" = import ./unit-tests.nix {inherit bloomery;};
  "core:proc-macro-crate-type" = import ./proc-macro-crate-type.nix {inherit pkgs workspace;};
  "core:static-scanning-parity" = import ./static-scanning-parity.nix {inherit pkgs workspace;};
  "core:treefmt-check" = import ./treefmt-check.nix {
    inherit pkgs treefmt root;
  };
  "core:validate-docs-assets" = import ./validate-docs-assets.nix {
    inherit pkgs docsPackage;
  };
  "playwright:reports" = import ./playwright-reports.nix {inherit pkgs workspace;};
  "playwright:reproducibility" = import ./playwright-reproducibility.nix {inherit pkgs;};
  "playwright:laziness" = import ./playwright-laziness.nix {inherit pkgs lib;};
  "docs:playwright" = workspace.playwrightTest {
    name = "bloomery-docs-playwright";
    src = ../../packages/playwright/docs;
    serverCommand = "${docsPackage}/bin/bloomery-docs";
  };
  "core:validate-docs-consistency" = import ./validate-docs-consistency.nix {
    inherit pkgs workspace root;
  };
  "core:benchmark-builders" = import ./weekly/builders.nix {inherit pkgs root;};
  "core:benchmark-series" = import ./weekly/series.nix {inherit pkgs root;};
  "core:benchmark-schedule" = import ./weekly/schedule.nix {inherit pkgs root;};
  "core:benchmark-archive" = import ./weekly/archive.nix {inherit pkgs root;};
  "core:benchmarks" = import ./benchmarks.nix {
    inherit lib pkgs nixpkgs bloomery system root;
  };
  "core:daemon-bench" = import ./daemon-bench.nix {inherit pkgs root;};
  "core:benchmarks-report" = import ./benchmarks-report.nix {inherit pkgs root;};
  "core:benchmarks-snapshot" = import ./benchmarks-snapshot.nix {inherit pkgs root;};
}
