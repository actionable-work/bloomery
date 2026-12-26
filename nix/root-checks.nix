{
  lib,
  nixpkgs,
  self,
  bloomeryFor,
  perSystemWorkspace,
  system,
}: let
  pkgs = nixpkgs.legacyPackages.${system};
  bloomery = bloomeryFor system;
  catalogBudgets.x86_64-linux = {
    manifest-policy-workspace = 555000;
    topcoat-assets-workspace = 723000;
  };
  rootWorkspace = perSystemWorkspace.${system};
  docsPackage = rootWorkspace.packages."bloomery-docs";
  templateWorkspaceChecks = map (name: self.checks.${system}.${name}) [
    "template-basic:checks"
    "template-nix:checks"
    "template-axum:checks"
    "template-topcoat:checks"
  ];
in
  (import ./checks {
    inherit lib pkgs nixpkgs bloomery docsPackage system;
    root = ../.;
    workspace = rootWorkspace;
    treefmt = rootWorkspace.formatterConfig;
  })
  // (import ./interface-checks.nix {
    inherit lib pkgs system;
    bloomery = self;
  })
  // (import ../lib/billets.test.nix {
    inherit lib pkgs;
    inherit (self) mkFlake;
  })
  // (import ../lib/check-cutoff.test.nix {inherit lib pkgs;})
  // (import ../lib/check-catalog.test.nix {
    inherit lib pkgs;
    inherit (self) mkFlake;
  })
  // {
    "billet:elevation" = import ../lib/billets-elevation.test.nix {
      inherit lib pkgs;
      inherit (self) mkFlake;
    };
    "billet:invalid-outputs" = import ../lib/billets-errors.test.nix {
      inherit lib pkgs;
      inherit (self) mkFlake;
    };
    "billet:diagnostics" = import ../lib/billets-diagnostics.test.nix {inherit pkgs;};
  }
  // lib.optionalAttrs (system == "x86_64-linux") (import ./checks/source-isolation {
    inherit pkgs;
    source = self.outPath;
    cli = self.apps.${system}."bloomery:dev".program;
    treefmtNix = self.inputs.treefmt-nix;
  })
  // lib.optionalAttrs (system == "x86_64-linux") (let
    snapshot = file:
      import file {
        inherit pkgs;
        cli = self.apps.${system}."bloomery:dev".program;
      };
  in {
    "planning:cache-push" = snapshot ./checks/source-snapshot/cache-push.nix;
    "planning:snapshot-admission" = snapshot ./checks/source-snapshot/admission.nix;
    "planning:snapshot-checkout" = snapshot ./checks/source-snapshot/checkout.nix;
    "planning:snapshot-reuse" = snapshot ./checks/source-snapshot/reuse.nix;
    "planning:snapshot-source" = snapshot ./checks/source-snapshot/source.nix;
    "planning:snapshot-safety" = snapshot ./checks/source-snapshot/safety.nix;
  })
  // lib.optionalAttrs (system == "x86_64-linux") {
    "planning:scan-work" = import ./checks/scan-work.nix {
      inherit pkgs;
      source = self.outPath;
    };
  }
  // lib.optionalAttrs (system == "x86_64-linux") {
    "planning:ifd" = import ./checks/ifd.nix {
      inherit pkgs;
      cli = self.apps.${system}."bloomery:dev".program;
    };
    "benchmarks:quick" =
      (import ./checks/quick-benchmark.nix {
        inherit system;
      }).check;
  }
  # Budgets are recorded per system; systems without one have no budget check.
  // lib.optionalAttrs (catalogBudgets ? ${system}) {
    "check-catalog:budget" = import ../lib/check-catalog-budget.test.nix {
      budgets = catalogBudgets.${system};
      inherit lib pkgs;
      source = self.outPath;
      treefmtNix = self.inputs.treefmt-nix;
    };
  }
  // {
    "optimization-smoke" = bloomery.tests.optimizedBinarySmoke;
    "naming-public-compatibility" = let
      failures = lib.runTests {
        inherit (bloomery.tests.testCases) testIndexFallbackRequiresExternalTargets testIndexFallbackBuildsContexts;
      };
    in
      assert lib.assertMsg (failures == []) "Index fallback failures: ${builtins.toJSON failures}";
        pkgs.runCommand "bloomery-naming-public-compatibility" {
          passthru.bloomery = ["NIXLIB-GRAPH-NAMING-026"];
        } ''
          ${lib.concatMapStringsSep "\n" (name: "test -e ${self.checks.${system}.${name}}") [
            "basic-workspace:checks"
            "flake-parts-workspace:checks"
            "single-crate-workspace:checks"
            "library-only-workspace:checks"
            "nixlib-workspace:checks"
            "interface:exports"
            "library-names-workspace:checks"
          ]}
          mkdir "$out"
        '';
    "template-workspaces" =
      pkgs.runCommand "bloomery-template-workspaces-check" {
        passthru.bloomery = ["CLI-INIT-TEMPLATES-012"];
      } ''
        ${lib.concatMapStringsSep "\n" (check: "test -e ${check}") templateWorkspaceChecks}
        mkdir "$out"
        echo "passed" > "$out/success"
      '';
  }
