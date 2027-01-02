{
  pkgs,
  tools ? import ./builders/build-tools.nix {inherit pkgs;},
  lib ? pkgs.lib,
  treefmtNix ? null,
  flakeParts ? null,
  repository ? null,
}: let
  bloomeryLib = args:
    assert lib.assertMsg (args.pkgs ? bloomeryTestTools) "Shared build tools require the test package set";
      import ./default.nix (args
        // {
          tools = args.pkgs.bloomeryTestTools;
          inherit treefmtNix;
        });
  bloomeryApi = {inherit mkFlake;};
  mkFlake = import ./mk-flake.nix {
    inherit bloomeryLib;
    defaultInputs = {bloomery = bloomeryApi;};
  };
  mkFlakeWithCli = import ./mk-flake.nix {
    inherit bloomeryLib;
    bloomeryCli = {pkgs, ...}: pkgs.hello;
    defaultInputs = {bloomery = bloomeryApi;};
  };

  # Standalone library tests supply the inputs needed by composed fixtures.
  compositionSelf = {
    inputs =
      {
        bloomery = {inherit mkFlake;};
      }
      // lib.optionalAttrs (flakeParts != null) {flake-parts = flakeParts;};
  };
  mockNixpkgs = {
    inherit lib;
    legacyPackages = {
      ${pkgs.system} = pkgs // {bloomeryTestTools = tools;};
    };
  };
  repositoryOutputs =
    if repository != null
    then repository
    else
      mkFlake {
        nixpkgs = mockNixpkgs;
        systems = [pkgs.system];
        root = ../.;
        self = compositionSelf;
      };
  fixtureOutputs = root:
    mkFlake {
      nixpkgs = mockNixpkgs;
      systems = [pkgs.system];
      inherit root;
    };
  basicOutputs = fixtureOutputs ../tests/basic-workspace;
  defaultBinOutputs = fixtureOutputs ../tests/default-bin;
  compositionOutputs = fixtureOutputs ../tests/composition-fixture;
  mockNixpkgsTwoSystems = {
    inherit lib;
    legacyPackages = {
      aarch64-linux = pkgs // {bloomeryTestTools = tools;};
      x86_64-linux = pkgs // {bloomeryTestTools = tools;};
    };
  };

  formatterTests = lib.optionalAttrs (treefmtNix != null) {
    testNixWorkspace = {
      passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-037" "NIXLIB-FLAKE-OUTPUTS-038"];
      expr = let
        outputs = (import ../tests/template-nix/flake.nix).outputs {
          nixpkgs = mockNixpkgs;
          bloomery = bloomeryApi;
        };
        system = pkgs.system;
      in
        outputs.packages.${system}
        == {}
        && outputs.apps.${system} == {}
        && outputs.healthSources.${system} == {}
        && lib.isDerivation outputs.formatter.${system}
        && lib.isDerivation outputs.devShells.${system}.default
        && builtins.attrNames outputs.checks.${system} == ["core:treefmt-check" "greeting"]
        && lib.all lib.isDerivation (lib.attrValues outputs.checks.${system});
      expected = true;
    };

    testMkFlakeExposesFormatter = {
      expr = let
        flakeOutputs = basicOutputs;
      in
        builtins.hasAttr pkgs.system flakeOutputs.formatter
        && builtins.isAttrs flakeOutputs.formatter.${pkgs.system};
      expected = true;
    };

    testMkFlakeAcceptsExtraFormatters = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          extraFormatters.prettier = {
            package = pkgs.hello;
            includes = ["*.ts"];
          };
        };
      in
        builtins.isAttrs flakeOutputs.formatter.${pkgs.system};
      expected = true;
    };
  };
in
  {
    testMkFlakeBasicWorkspace = {
      expr = let
        flakeOutputs = basicOutputs;
      in {
        hasBinCalcPackage = builtins.hasAttr "bin-calc" flakeOutputs.packages.${pkgs.system};
        hasLibCalcLibPackage = builtins.hasAttr "lib-calc:lib" flakeOutputs.packages.${pkgs.system};
        hasBinCalcDevApp = builtins.hasAttr "bin-calc:dev" flakeOutputs.apps.${pkgs.system};
        hasDefaultApp = builtins.hasAttr "default" flakeOutputs.apps.${pkgs.system};
        hasDefaultPackage = builtins.hasAttr "default" flakeOutputs.packages.${pkgs.system};
        hasDevShell = builtins.hasAttr "default" flakeOutputs.devShells.${pkgs.system};
        hasChecks = builtins.hasAttr pkgs.system flakeOutputs.checks;
        hasBloomeryCheck = builtins.hasAttr "bloomery:check" flakeOutputs.checks.${pkgs.system};
        hasNativeTreefmtCheck =
          if treefmtNix == null
          then true
          else builtins.hasAttr "core:treefmt-check" flakeOutputs.checks.${pkgs.system};
      };
      expected = {
        hasBinCalcPackage = true;
        hasLibCalcLibPackage = true;
        hasBinCalcDevApp = true;
        hasDefaultApp = true;
        hasDefaultPackage = true;
        hasDevShell = true;
        hasChecks = true;
        hasBloomeryCheck = false;
        hasNativeTreefmtCheck = true;
      };
    };

    testMkFlakeZeroVisibilityDefaults = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/single-crate-workspace;
        };
        packages = flakeOutputs.packages.${pkgs.system};
        apps = flakeOutputs.apps.${pkgs.system};
      in {
        hasMainPackage = builtins.hasAttr "single-crate-app" packages;
        hasLibPackage = builtins.hasAttr "single-crate-app:lib" packages;
        hasDevApp = builtins.hasAttr "single-crate-app:dev" apps;
        hasDevShell = builtins.hasAttr "default" flakeOutputs.devShells.${pkgs.system};
      };
      expected = {
        hasMainPackage = true;
        hasLibPackage = false;
        hasDevApp = false;
        hasDevShell = true;
      };
    };

    testMkFlakeExplicitMainBinary = {
      expr = let
        packages = repositoryOutputs.packages.${pkgs.system};
      in {
        hasExplicitBinary = builtins.hasAttr "bloomery" packages;
        hasDuplicateImplicitBinary = builtins.hasAttr "bloomery-cli" packages;
        hasBloomeryCheck = builtins.hasAttr "bloomery:check" repositoryOutputs.checks.${pkgs.system};
      };
      expected = {
        hasExplicitBinary = true;
        hasDuplicateImplicitBinary = false;
        hasBloomeryCheck = false;
      };
    };

    testMkFlakeExtraOutputs = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          extraOutputs = {eachSystem, ...}: {
            customAttr = eachSystem (system: "hello-${system}");
          };
        };
      in
        flakeOutputs.customAttr.${pkgs.system};
      expected = "hello-${pkgs.system}";
    };

    testMkFlakeDefaultsSystems = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          root = ../tests/basic-workspace;
        };
      in
        builtins.attrNames flakeOutputs.packages;
      expected = ["aarch64-darwin" "aarch64-linux" "x86_64-linux"];
    };

    testMkFlakeEvaluatesSelectedSystems = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgsTwoSystems;
          systems = ["x86_64-linux" "aarch64-linux"];
          root = ../tests/basic-workspace;
        };
        packages = flakeOutputs.packages;
      in {
        hasBothSystems = builtins.attrNames packages == ["aarch64-linux" "x86_64-linux"];
        evaluatesEachSystem =
          builtins.all (system: builtins.isString packages.${system}.default.drvPath) ["aarch64-linux" "x86_64-linux"];
      };
      expected = {
        hasBothSystems = true;
        evaluatesEachSystem = true;
      };
    };

    testMkFlakeDisabledDevShell = {
      expr = let
        flakeOutputs = defaultBinOutputs;
      in {
        hasDefaultShell = builtins.hasAttr "default" flakeOutputs.devShells.${pkgs.system};
        keepsPackages = builtins.hasAttr "default" flakeOutputs.packages.${pkgs.system};
      };
      expected = {
        hasDefaultShell = false;
        keepsPackages = true;
      };
    };

    testMkFlakeInjectsCliIntoDevShell = {
      expr = let
        flakeOutputs = mkFlakeWithCli {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
        };
      in
        lib.elem pkgs.hello flakeOutputs.devShells.${pkgs.system}.default.nativeBuildInputs;
      expected = true;
    };

    testMkFlakeOmitsCliWithoutBuilder = {
      expr = let
        flakeOutputs = basicOutputs;
      in
        lib.any (p: (p.pname or "") == "bloomery")
        flakeOutputs.devShells.${pkgs.system}.default.nativeBuildInputs;
      expected = false;
    };

    testMkFlakeExtraOutputsChecksAreAdditive = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/composition-fixture;
          extraOutputs = {eachSystem, ...}: {
            checks = eachSystem (_system: {extra = pkgs.hello;});
          };
        };
      in {
        keepsSubFlakeCheck = builtins.hasAttr "complete:complete:check" flakeOutputs.checks.${pkgs.system};
        addsExtraCheck = builtins.hasAttr "extra" flakeOutputs.checks.${pkgs.system};
        keepsNativeTreefmtCheck =
          if treefmtNix == null
          then true
          else builtins.hasAttr "core:treefmt-check" flakeOutputs.checks.${pkgs.system};
      };
      expected = {
        keepsSubFlakeCheck = true;
        addsExtraCheck = true;
        keepsNativeTreefmtCheck = true;
      };
    };

    testMkFlakeExtraOutputsAppsMerge = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          extraOutputs = {
            eachSystem,
            perSystemWorkspace,
            ...
          }: {
            apps = eachSystem (
              system:
                perSystemWorkspace.${system}.apps
                // {
                  bench = {
                    type = "app";
                    program = "${pkgs.hello}/bin/hello";
                  };
                }
            );
          };
        };
        apps = flakeOutputs.apps.${pkgs.system};
      in {
        keepsWorkspaceApp = builtins.hasAttr "bin-calc:dev" apps;
        addsBenchApp = apps.bench.type == "app";
      };
      expected = {
        keepsWorkspaceApp = true;
        addsBenchApp = true;
      };
    };

    testMkFlakeExtraOutputsWorkspaceContext = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          extraOutputs = {
            eachSystem,
            perSystemWorkspace,
          }: {
            eachSystemProbe = eachSystem (system: "probe-${system}");
            workspaceCrateIds = builtins.attrNames perSystemWorkspace.${pkgs.system}.crates;
            workspaceLockVersion = perSystemWorkspace.${pkgs.system}.lock.version;
          };
        };
      in {
        probe = flakeOutputs.eachSystemProbe.${pkgs.system};
        hasLocalCrate = builtins.elem "bin-calc-0.1.0" flakeOutputs.workspaceCrateIds;
        lockVersion = flakeOutputs.workspaceLockVersion;
      };
      expected = {
        probe = "probe-${pkgs.system}";
        hasLocalCrate = true;
        lockVersion = 4;
      };
    };

    testMkFlakeExtraOutputsOverride = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          extraOutputs = _: {
            packages = {"override-marker" = "kept";};
          };
        };
      in
        flakeOutputs.packages;
      expected = {"override-marker" = "kept";};
    };

    testMkFlakeOverridesArgument = {
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          overrides.bin-calc.env.FLAKE_OVERRIDE = "yes";
        };
      in
        flakeOutputs.packages.${pkgs.system}."bin-calc".FLAKE_OVERRIDE;
      expected = "yes";
    };

    testMkFlakeRequiresConfiguration = {
      expr =
        !(builtins.tryEval (
          builtins.deepSeq (mkFlake {
            nixpkgs = mockNixpkgs;
            systems = [pkgs.system];
            root = ../nix;
          })
          true
        )).success;
      expected = true;
    };

    testMkFlakeArgumentSurface = {
      expr = builtins.attrNames (builtins.functionArgs mkFlake);
      expected = ["billets" "extraFormatters" "extraOutputs" "nixpkgs" "overrides" "root" "rustsecAdvisoryDb" "self" "systems"];
    };

    testMkFlakePassesPinnedRustSecDatabaseToWorkspace = {
      expr = let
        database = ../packages/rust/bins/dependency-policy/src/rustsec-db;
        outputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/basic-workspace;
          rustsecAdvisoryDb = database;
          extraOutputs = {
            eachSystem,
            perSystemWorkspace,
          }: {
            probe = eachSystem (system: perSystemWorkspace.${system}.config.rustsecAdvisoryDb);
          };
        };
      in
        outputs.probe.${pkgs.system} == ../packages/rust/bins/dependency-policy/src/rustsec-db;
      expected = true;
    };

    testMkFlakeCompositionOffByDefault = {
      expr = let
        flakeOutputs = defaultBinOutputs;
      in {
        packages = builtins.attrNames flakeOutputs.packages.${pkgs.system};
        apps = builtins.attrNames flakeOutputs.apps.${pkgs.system};
      };
      expected = {
        packages = ["default" "host-app"];
        apps = ["default" "host-app" "host-app:doc"];
      };
    };

    testMkFlakeElevatesPackagesAndApps = {
      expr = let
        flakeOutputs = compositionOutputs;
        packages = flakeOutputs.packages.${pkgs.system};
        apps = flakeOutputs.apps.${pkgs.system};
      in {
        hasMainPackage = builtins.hasAttr "default" packages;
        hasMainApp = builtins.hasAttr "default" apps;
        hasSubPackage = builtins.hasAttr "complete:complete-pkg" packages;
        hasOnlyPackage = builtins.hasAttr "packages-only:only-pkg" packages;
        hasSubApp = builtins.hasAttr "complete:complete-app" apps;
        subAppIsApp = apps."complete:complete-app".type == "app";
        offContributesNothing = !(lib.any (name: lib.hasPrefix "off:" name) (builtins.attrNames packages ++ builtins.attrNames apps));
      };
      expected = {
        hasMainPackage = true;
        hasMainApp = true;
        hasSubPackage = true;
        hasOnlyPackage = true;
        hasSubApp = true;
        subAppIsApp = true;
        offContributesNothing = true;
      };
    };

    testBenchmarkIncludesComponents = let
      component = id: pkgs.hello // {bloomery = [id];};
      check = import ../nix/checks/quick/edits.nix {
        inherit pkgs lib;
        tool = component "tool";
        matrix = component "matrix";
        components = [(component "fixture") (component "decision")];
      };
    in {
      passthru.bloomery = ["CLI-SPEC-TRACE-024"];
      expr = lib.all (id: builtins.elem id check.bloomery) ["tool" "matrix" "fixture" "decision"];
      expected = true;
    };

    testUnitCheckExtendsSuite = let
      ids = builtins.genList (i: "suite-${toString i}") 400;
      wrapped = import ../nix/checks/unit-tests.nix {
        bloomery.tests.testCases.testCase.passthru.bloomery = ["CLI-SPEC-TRACE-024"];
        bloomery.tests.check = pkgs.runCommand "suite" {passthru.bloomery = ids;} "mkdir $out";
      };
    in {
      passthru.bloomery = ["CLI-SPEC-TRACE-024"];
      expr = lib.all (id: builtins.elem id wrapped.bloomery) (ids ++ ["CLI-CHECK-NIX-004" "CLI-SPEC-TRACE-024"]);
      expected = true;
    };

    testEvidenceProjections = let
      checks = {
        vm = {
          drvPath = pkgs.hello.drvPath;
          bloomery = ["vm"];
          bloomeryRunsIgnored = ["vm-crate"];
          bloomeryRunsIgnoredFrom = [
            {
              flake = "a:b";
              check = "a:b:vm";
              crates = ["deep" "deep"];
            }
          ];
        };
        shell = {
          drvPath = pkgs.hello.drvPath;
          passthru = {
            bloomery = ["CLI-SPEC-TRACE-025"];
            bloomeryRunsIgnored = ["shell-crate"];
          };
        };
        misdeclared = {
          drvPath = pkgs.hello.drvPath;
          bloomeryRunsIgnored = "crate";
        };
        inner = {
          drvPath = pkgs.hello.drvPath;
          bloomeryRunsIgnoredFrom = [
            {
              flake = "a";
              check = "a:vm";
              crates = [1];
            }
          ];
        };
        invalid = {
          drvPath = pkgs.hello.drvPath;
          bloomery = [42];
        };
        broken = {
          drvPath = pkgs.hello.drvPath;
          bloomery = [(throw "broken")];
        };
      };
      catalog = import ./check-catalog.nix {inherit lib;};
      selected = import ../packages/rust/libs/cli/check-catalog/src/nix/plan.nix;
      project = p: [(p.vm.bloomery or []) (p.shell.bloomery or []) (p.vm.runsIgnored or []) (p.shell.runsIgnored or []) p.invalid.success p.misdeclared.invalidEvidence p.inner.invalidEvidence p.broken.success];
      expected = [
        ["vm"]
        ["CLI-SPEC-TRACE-025"]
        [["" "vm-crate" ""] ["a:b" "deep" "a:b:vm"] ["a:b" "deep" "a:b:vm"]]
        [["" "shell-crate" ""]]
        false
        "bloomeryRunsIgnored"
        "bloomeryRunsIgnored of check a:vm"
        false
      ];
    in {
      passthru.bloomery = ["CLI-SPEC-TRACE-025"];
      expr = map project [
        (builtins.fromJSON (builtins.unsafeDiscardStringContext
          (catalog.plan {
            inherit checks;
            inherit (pkgs) system;
          }).plan)).plan
        (selected (builtins.attrNames checks) checks).plan
      ];
      expected = [expected expected];
    };

    testMkFlakeElevatesIndividualChecksAndAggregate = {
      passthru.bloomery = ["CLI-SPEC-TRACE-033"];
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/composition-fixture;
          self = compositionSelf;
        };
        checks = flakeOutputs.checks.${pkgs.system};
        aggregate = checks."aggregate:checks";
      in {
        hasCheck = builtins.hasAttr "complete:complete:check" checks;
        hasOther = builtins.hasAttr "complete:complete:other" checks;
        hasAggregate = builtins.hasAttr "aggregate:checks" checks;
        evidence = (builtins.fromJSON (builtins.unsafeDiscardStringContext flakeOutputs.bloomeryPlan.${pkgs.system}.plan)).plan."aggregate:checks".bloomery or [];
        nestedTests = aggregate.bloomeryTests or [];
        runsIgnored = aggregate.bloomeryRunsIgnoredFrom or [];
        aggregateIsDerivation = aggregate.type == "derivation";
        mainChecksDisabled = !(builtins.hasAttr "workspace:lock" checks);
      };
      expected = {
        hasCheck = true;
        hasOther = true;
        hasAggregate = true;
        evidence = ["CLI-SPEC-TRACE-024"];
        nestedTests = ["demo:test"];
        runsIgnored = [
          {
            flake = "aggregate";
            check = "aggregate:complete:check";
            crates = ["demo"];
          }
          {
            flake = "aggregate";
            check = "aggregate:complete:other";
            crates = ["demo"];
          }
        ];
        aggregateIsDerivation = true;
        mainChecksDisabled = true;
      };
    };

    testMkFlakeSkipsMissingSubFlakeFamilies = {
      expr = let
        flakeOutputs = compositionOutputs;
        apps = flakeOutputs.apps.${pkgs.system};
        checks = flakeOutputs.checks.${pkgs.system};
      in {
        noMissingApps = !(lib.any (name: lib.hasPrefix "packages-only:" name) (builtins.attrNames apps));
        noMissingChecks = !(lib.any (name: lib.hasPrefix "packages-only:" name) (builtins.attrNames checks));
      };
      expected = {
        noMissingApps = true;
        noMissingChecks = true;
      };
    };

    testMkFlakeCompositionEvaluatesPurely = {
      expr =
        (builtins.tryEval (
          builtins.attrNames
          compositionOutputs.checks.${pkgs.system}
        )).success;
      expected = true;
    };

    testMkFlakeElevatedCollisionFails = {
      expr =
        !(builtins.tryEval (
          builtins.attrNames
          (mkFlake {
            nixpkgs = mockNixpkgs;
            systems = [pkgs.system];
            root = ../tests/composition-collision-fixture;
          }).checks.${
            pkgs.system
          }
        )).success;
      expected = true;
    };

    testMkFlakeRepositoryComposition = {
      expr = let
        checks = repositoryOutputs.checks.${pkgs.system};
        names = builtins.attrNames checks;
      in {
        hasBasicCheck = lib.any (name: lib.hasPrefix "basic-workspace:" name) names;
        hasAxumCheck = lib.any (name: lib.hasPrefix "axum-workspace:" name) names;
      };
      expected = {
        hasBasicCheck = true;
        hasAxumCheck = true;
      };
    };

    testMkFlakeNestedComposition = {
      passthru.bloomery = ["CLI-SPEC-TRACE-033"];
      expr = let
        flakeOutputs = mkFlake {
          nixpkgs = mockNixpkgs;
          systems = [pkgs.system];
          root = ../tests/nested-composition-fixture;
        };
        checks = flakeOutputs.checks.${pkgs.system};
        names = builtins.attrNames checks;
      in {
        hasLevelOne = lib.any (name: lib.hasPrefix "level-one:" name) names;
        hasNestedLevelTwo = builtins.hasAttr "level-one:level-two:check" checks;
        declarations = map (name: checks.${name}.bloomeryRunsIgnoredFrom) [
          "level-one:level-two:check"
          "level-one:bundle:checks"
        ];
      };
      expected = {
        hasLevelOne = true;
        hasNestedLevelTwo = true;
        declarations = map (flake: [
          {
            flake = "level-one:${flake}";
            check = "level-one:${flake}:check";
            crates = ["deep"];
          }
        ]) ["level-two" "bundle"];
      };
    };
  }
  // formatterTests
