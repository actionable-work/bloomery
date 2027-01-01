{
  pkgs,
  tools ? import ./builders/build-tools.nix {inherit pkgs;},
  lib ? pkgs.lib,
  treefmtNix ? null,
}: let
  rawMkWorkspace = import ./mk-workspace.nix {inherit pkgs lib tools treefmtNix;};
  mkWorkspace = args:
    rawMkWorkspace (args
      // {
        checks =
          {
            enable = true;
            crateCheck = true;
            includePackageChecks = false;
            workspaceDependencies = true;
            noDefaultFeatures = true;
          }
          // (args.checks or {});
      });
  fixtureLock = content: let
    raw = builtins.fromTOML (builtins.readFile ../tests/basic-workspace/bloomery.lock);
    expanded = (import ./workspace/lock-format.nix {inherit lib;}).decode raw;
    base = builtins.removeAttrs (raw
      // {
        packages = expanded.packages;
        contexts = lib.mapAttrs (_: records: {packages = builtins.attrNames records;}) expanded.contexts;
      }) ["cargo-lock-hash"];
  in
    (import ./test-lock.nix {inherit lib;}) (lib.recursiveUpdate base (builtins.fromTOML content));
  library = import ./default.nix {inherit pkgs lib;};
  lockCheckSource = builtins.readFile ./workspace/lock-check.nix;
  manifestCheckSource = builtins.readFile ./workspace/manifest-check.nix;
  workspaceSource = builtins.readFile ./mk-workspace.nix;
  metadataWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.includePackageChecks = true;
    checks.workspaceDependencies = true;
    checks.noDefaultFeatures = true;
  };
  itoa = import ./test-package.nix metadataWorkspace.lock "itoa";
  defaultPackageChecksWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
  };
  workspaceWithoutMetadata = mkWorkspace {
    root = ../tests/single-crate-workspace;
  };
  workspaceWithoutPackageChecks = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.includePackageChecks = false;
  };
  workspaceWithoutCrateCheck = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.crateCheck = false;
  };
  # Extra clippy flags keep the separate type-check derivations.
  typeCheckWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    flags.clippy = ["-Aclippy::all"];
  };
  typeCheckWorkspaceWithoutCrateCheck = mkWorkspace {
    root = ../tests/basic-workspace;
    flags.clippy = ["-Aclippy::all"];
    checks.crateCheck = false;
  };
  workspaceWithChecksDisabled = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.enable = false;
  };
  treefmtCheckSource =
    (import ./formatters.nix {
      inherit pkgs lib treefmtNix;
    }).checkSource {
      root = ../tests/basic-workspace;
      formatterConfig = workspaceWithChecksDisabled.formatterConfig;
    };
  workspaceWithoutWorkspaceDependencyCheck = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.workspaceDependencies = false;
  };
  workspaceWithoutDefaultFeaturesCheck = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.noDefaultFeatures = false;
  };
  crossPkgs =
    if pkgs.stdenv.hostPlatform.system == "aarch64-linux"
    then pkgs.pkgsCross.gnu64
    else pkgs.pkgsCross.aarch64-multiplatform;
  crossLibrary = import ./default.nix {
    pkgs = crossPkgs;
    inherit lib;
  };
  crossWorkspace = crossLibrary.mkWorkspace {
    root = ../tests/basic-workspace;
  };
  sourceMembersWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.members = ["bin-calc" "lib-calc"];
  };
  unknownMemberWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.members = ["does-not-exist"];
  };
  libAliasWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createLibPackages = false;
    packages.createLib = false;
    libPackages = true;
  };
  packageCreateLibWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createLibPackages = false;
    packages.createLib = true;
  };
  createLibToggleWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createLibPackages = true;
  };
  devAliasWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createDevPackages = false;
    packages.createDev = false;
    devPackages = true;
  };
  packageCreateDevWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createDevPackages = false;
    packages.createDev = true;
  };
  createDevToggleWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createDevPackages = true;
  };
  profileWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    createDevPackages = true;
    profile = {
      optLevel = 2;
      lto = "thin";
    };
    profileDev = {optLevel = 0;};
  };
  profileFixtureWorkspace = mkWorkspace {
    root = ../tests/profile-fixture;
  };
  profileFixtureOverrideWorkspace = mkWorkspace {
    root = ../tests/profile-fixture;
    profile.optLevel = 2;
  };
  defaultBinWorkspace = mkWorkspace {
    root = ../tests/default-bin;
  };
  overridesWorkspace = mkWorkspace {
    root = ../tests/overrides-workspace;
  };
  overridesExplicitWorkspace = mkWorkspace {
    root = ../tests/overrides-workspace;
    overrides.bin-calc.env.SHARED_OVERRIDE_VAR = "explicit";
    overrides.bin-calc.test = {
      parallelIntegrationTests = false;
      singleProgram = true;
      timeoutSeconds = 42;
    };
  };
  customDevShellWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    toolchain.linker = "system";
    devShell.packages = [pkgs.hello];
    devShell.shellHook = "echo custom-hook";
  };
  cliDevShellWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    devShell.bloomeryCli = pkgs.hello;
  };
  disabledDevShellWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    devShell.enable = false;
  };
  staleLock = fixtureLock ''
    version = 5
    cargo-lock-hash = "0000000000000000000000000000000000000000000000000000000000000000"

    [packages."bin-calc-0.1.0"]
    features = [ ]
    dependencies = [ ]
      dependency-edges = [  ]

  '';
  staleWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = staleLock;
    checks.throwOnOutOfDate = true;
  };
  staleLaxWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = staleLock;
    checks.throwOnOutOfDate = false;
  };
  missingLockWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = null;
  };
  allPolicyWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = let
      base = builtins.fromTOML (builtins.readFile ../tests/basic-workspace/bloomery.lock);
    in
      (import ./test-lock.nix {inherit lib;}) (base
        // {
          packages =
            base.packages
            // {
              ${itoa.id} = builtins.removeAttrs base.packages.${itoa.id} ["license" "license-file"];
            };
        });
    rustsecAdvisoryDb = ../packages/rust/bins/dependency-policy/src/rustsec-db;
    checks.bans.enable = true;
    checks.licenses.enable = true;
    checks.vulnerabilities.enable = true;
  };
  selectedPolicyWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.members = ["bin-calc"];
    build.unify = false;
    checks.bans.enable = true;
    checks.bans.deny = ["itoa"];
  };
  missingPolicyLockWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = null;
    checks.bans.enable = true;
  };
  stalePolicyLockWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    source.bloomeryLock = staleLock;
    checks.throwOnOutOfDate = false;
    checks.licenses.enable = true;
  };
  missingRustSecWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.vulnerabilities.enable = true;
  };
  disabledPolicyWorkspace = mkWorkspace {
    root = ../tests/basic-workspace;
    checks.enable = false;
    checks.bans.enable = true;
  };
in {
  testNixFormatterOmitsRustfmt = {
    passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-041"];
    expr = let
      ws = mkWorkspace {root = ../tests/template-nix;};
    in
      treefmtNix == null || (!(builtins.elem "rustfmt" ws.formatterOrder) && !(ws.formatterConfig.settings.formatter ? rustfmt));
    expected = true;
  };

  testShellBeforeFirstSync = {
    passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-039" "NIXLIB-FLAKE-OUTPUTS-040"];
    expr = let
      ws = mkWorkspace {
        root = ../tests/single-crate-workspace;
        source.cargoLock = ../tests/single-crate-workspace + "/missing-Cargo.lock";
        source.bloomeryLock = null;
        devShell.enable = true;
      };
    in
      !(ws.packages ? default)
      && ws.packages ? single-crate-app
      && !(builtins.tryEval ws.packages.single-crate-app).success
      && ws.apps ? single-crate-app
      && !(builtins.tryEval ws.apps.single-crate-app).success
      && builtins.isString ws.devShell.drvPath
      && builtins.elem pkgs.cargo ws.devShell.nativeBuildInputs;
    expected = true;
  };

  testMkWorkspaceOmitsRecursiveCheckRegardlessOfMetadata = {
    expr = {
      hasCheckWithMetadata = builtins.hasAttr "bloomery:check" metadataWorkspace.checks;
      hasCheckWithoutMetadata = builtins.hasAttr "bloomery:check" workspaceWithoutMetadata.checks;
      hasLocalBloomeryBinary = builtins.hasAttr "bloomery" metadataWorkspace.packages;
    };
    expected = {
      hasCheckWithMetadata = false;
      hasCheckWithoutMetadata = false;
      hasLocalBloomeryBinary = false;
    };
  };

  testCrateCheckIsGatedIndependently = {
    expr = {
      hasCheck = builtins.hasAttr "bin-calc:check" typeCheckWorkspace.checks;
      omitsCheckWhenDisabled = !(builtins.hasAttr "bin-calc:check" typeCheckWorkspaceWithoutCrateCheck.checks);
      keepsUnitCheckWhenDisabled = builtins.hasAttr "bin-calc:test" workspaceWithoutCrateCheck.checks;
      keepsClippyWhenDisabled = builtins.hasAttr "bin-calc:clippy" workspaceWithoutCrateCheck.checks;
    };
    expected = {
      hasCheck = true;
      omitsCheckWhenDisabled = true;
      keepsUnitCheckWhenDisabled = true;
      keepsClippyWhenDisabled = true;
    };
  };

  testMkWorkspacePreservesOtherGeneratedChecksAndOptions = {
    expr = {
      hasWorkspaceLock = builtins.hasAttr "workspace:lock" metadataWorkspace.checks;
      hasPackageBuild = builtins.hasAttr "bin-calc:bin" metadataWorkspace.checks;
      keepsUnitChecksWhenPackageChecksAreDisabled = builtins.hasAttr "bin-calc:test" workspaceWithoutPackageChecks.checks;
      omitsPackageChecksWhenDisabled = !(builtins.hasAttr "bin-calc:bin" workspaceWithoutPackageChecks.checks);
      keepsLockCheckWhenPackageChecksAreDisabled = builtins.hasAttr "workspace:lock" workspaceWithoutPackageChecks.checks;
      disablesRustChecks =
        !(lib.any (name: name != "core:treefmt-check")
          (builtins.attrNames workspaceWithChecksDisabled.checks));
    };
    expected = {
      hasWorkspaceLock = true;
      hasPackageBuild = true;
      keepsUnitChecksWhenPackageChecksAreDisabled = true;
      omitsPackageChecksWhenDisabled = true;
      keepsLockCheckWhenPackageChecksAreDisabled = true;
      disablesRustChecks = true;
    };
  };

  testDependencyPolicyOutputsArePerSelectedMemberAndFamily = {
    expr = {
      allFamilies = lib.filter (name: builtins.any (family: lib.hasSuffix ":${family}" name) ["bans" "licenses" "vulnerabilities"]) (builtins.attrNames allPolicyWorkspace.checks);
      selectedMemberHasBan = builtins.hasAttr "bin-calc:bans" selectedPolicyWorkspace.checks;
      selectedMemberOmitsUnselected = !(builtins.hasAttr "lib-calc:bans" selectedPolicyWorkspace.checks);
      unifiedAndNonUnifiedContextsRemainLockDriven = selectedPolicyWorkspace.lockContexts == metadataWorkspace.lockContexts;
    };
    expected = {
      allFamilies = [
        "bin-calc:bans"
        "bin-calc:licenses"
        "bin-calc:vulnerabilities"
        "bin-report:bans"
        "bin-report:licenses"
        "bin-report:vulnerabilities"
        "lib-calc:bans"
        "lib-calc:licenses"
        "lib-calc:vulnerabilities"
        "lib-core:bans"
        "lib-core:licenses"
        "lib-core:vulnerabilities"
        "lib-msg:bans"
        "lib-msg:licenses"
        "lib-msg:vulnerabilities"
      ];
      selectedMemberHasBan = true;
      selectedMemberOmitsUnselected = true;
      unifiedAndNonUnifiedContextsRemainLockDriven = true;
    };
  };

  testPolicyToolsReceiveMemberInputs = let
    inputs = family: builtins.fromJSON (builtins.unsafeDiscardStringContext allPolicyWorkspace.checks."bin-calc:${family}".policyJSON);
    license = inputs "licenses";
    vulnerability = inputs "vulnerabilities";
    dependency = input: lib.findFirst (entry: entry.name == "itoa") null input.entries;
  in {
    expr = {
      inherit (license) member;
      inherit (dependency license) name version license pathText isWorkspace;
      inherit (dependency vulnerability) source;
      families = [license.policy.family vulnerability.policy.family];
      hasDatabase = lib.hasSuffix "rustsec-db" vulnerability.policy.config.database;
    };
    expected = {
      member = "bin-calc-0.1.0";
      name = "itoa";
      version = itoa.version;
      license = null;
      isWorkspace = false;
      pathText = "bin-calc (0.1.0) -> lib-core (0.1.0) -> itoa (${itoa.version})";
      source = "registry+https://github.com/rust-lang/crates.io-index";
      families = ["licenses" "vulnerabilities"];
      hasDatabase = true;
    };
  };

  testDependencyPolicyRequiresFreshVersionThreeLockAndRustSecInput = {
    expr = {
      missingLockFails = !(builtins.tryEval (builtins.deepSeq missingPolicyLockWorkspace.checks."bin-calc:bans".drvPath true)).success;
      staleLockFailsEvenWithoutOrdinaryFreshness = !(builtins.tryEval (builtins.deepSeq stalePolicyLockWorkspace.checks."bin-calc:licenses".drvPath true)).success;
      missingAdvisoryInputFails = !(builtins.tryEval (builtins.deepSeq missingRustSecWorkspace.checks."bin-calc:vulnerabilities".drvPath true)).success;
      disabledChecksOmitPolicyOutputs = !(builtins.any (name: lib.hasSuffix ":bans" name) (builtins.attrNames disabledPolicyWorkspace.checks));
    };
    expected = {
      missingLockFails = true;
      staleLockFailsEvenWithoutOrdinaryFreshness = true;
      missingAdvisoryInputFails = true;
      disabledChecksOmitPolicyOutputs = true;
    };
  };

  testNativeTreefmtCheckExistsWhenWorkspaceChecksAreDisabled = {
    expr =
      if treefmtNix == null
      then true
      else
        builtins.hasAttr "core:treefmt-check" workspaceWithChecksDisabled.checks
        && workspaceWithChecksDisabled.config.checks.enable == false;
    expected = true;
  };

  testNativeTreefmtCheckUsesFormatterFilesAndProjectConfiguration = {
    expr =
      if treefmtNix == null
      then true
      else let
        src = treefmtCheckSource;
        projectRootFile = workspaceWithChecksDisabled.formatterConfig.projectRootFile;
      in {
        includesCargoManifest = builtins.pathExists (src + "/Cargo.toml");
        includesRustSource = builtins.pathExists (src + "/crates/bin-calc/src/main.rs");
        includesNixSource = builtins.pathExists (src + "/flake.nix");
        excludesUnformattedLockfile = !(builtins.pathExists (src + "/flake.lock"));
        includesProjectConfiguration = builtins.pathExists (src + "/" + projectRootFile);
      };
    expected = {
      includesCargoManifest = true;
      includesRustSource = true;
      includesNixSource = true;
      excludesUnformattedLockfile = true;
      includesProjectConfiguration = true;
    };
  };

  testPackageChecksAreOmittedByDefault = {
    expr = {
      omitsBin = !(builtins.hasAttr "bin-calc:bin" defaultPackageChecksWorkspace.checks);
      omitsLib = !(builtins.hasAttr "lib-calc:lib" defaultPackageChecksWorkspace.checks);
      keepsTest = builtins.hasAttr "bin-calc:test" defaultPackageChecksWorkspace.checks;
      keepsLock = builtins.hasAttr "workspace:lock" defaultPackageChecksWorkspace.checks;
    };
    expected = {
      omitsBin = true;
      omitsLib = true;
      keepsTest = true;
      keepsLock = true;
    };
  };

  testManifestChecksAreGeneratedAndGated = {
    expr = {
      hasWorkspaceDependencies = builtins.hasAttr "workspace:dependencies" metadataWorkspace.checks;
      hasDefaultFeatures = builtins.hasAttr "workspace:default-features" metadataWorkspace.checks;
      omitsWorkspaceDependenciesWhenDisabled = !(builtins.hasAttr "workspace:dependencies" workspaceWithoutWorkspaceDependencyCheck.checks);
      keepsDefaultFeaturesWhenWorkspaceDependenciesDisabled = builtins.hasAttr "workspace:default-features" workspaceWithoutWorkspaceDependencyCheck.checks;
      omitsDefaultFeaturesWhenDisabled = !(builtins.hasAttr "workspace:default-features" workspaceWithoutDefaultFeaturesCheck.checks);
      keepsWorkspaceDependenciesWhenDefaultFeaturesDisabled = builtins.hasAttr "workspace:dependencies" workspaceWithoutDefaultFeaturesCheck.checks;
      disablesAllChecks =
        !(builtins.hasAttr "workspace:dependencies" workspaceWithChecksDisabled.checks)
        && !(builtins.hasAttr "workspace:default-features" workspaceWithChecksDisabled.checks);
    };
    expected = {
      hasWorkspaceDependencies = true;
      hasDefaultFeatures = true;
      omitsWorkspaceDependenciesWhenDisabled = true;
      keepsDefaultFeaturesWhenWorkspaceDependenciesDisabled = true;
      omitsDefaultFeaturesWhenDisabled = true;
      keepsWorkspaceDependenciesWhenDefaultFeaturesDisabled = true;
      disablesAllChecks = true;
    };
  };

  testUnusedDependencyChecksAreGeneratedAndGated = let
    unusedWorkspace = checks:
      rawMkWorkspace {
        root = ../tests/unused-deps-workspace;
        inherit checks;
      };
    enabled = unusedWorkspace {
      enable = true;
      unusedDependencies.compiler = true;
    };
    byDefault = unusedWorkspace {enable = true;};
    checksDisabled = unusedWorkspace {
      enable = false;
      unusedDependencies.compiler = true;
    };
  in {
    expr = {
      perMember = builtins.all (name: builtins.hasAttr "${name}:unused-dependencies" enabled.checks) ["app" "dep-lib" "dep-unused"];
      offByDefault = builtins.any (lib.hasSuffix ":unused-dependencies") (builtins.attrNames byDefault.checks);
      offWithChecks = builtins.any (lib.hasSuffix ":unused-dependencies") (builtins.attrNames checksDisabled.checks);
    };
    expected = {
      perMember = true;
      offByDefault = false;
      offWithChecks = false;
    };
  };

  testUnusedDependencyChecksDeclareEdgesAndTargets = let
    app =
      (rawMkWorkspace {
        root = ../tests/unused-deps-workspace;
        checks = {
          enable = true;
          unusedDependencies = {
            compiler = true;
            exceptions = ["dep-ignored"];
          };
        };
      }).checks."app:unused-dependencies";
  in {
    expr = {
      renamedNormal = lib.hasInfix "normal core_lib dep-lib\n" app.DECLARATIONS;
      dev = lib.hasInfix "dev dep_example dep-example\n" app.DECLARATIONS;
      build = lib.hasInfix "build dep_build dep-build\n" app.DECLARATIONS;
      exceptionSkipped = lib.hasInfix "dep-ignored" app.DECLARATIONS;
      exceptionStillLinked = lib.hasInfix "dep_ignored" app.NORMAL_EXTERNS;
      example = lib.hasInfix "example demo 1 bin 1 examples/demo.rs\n" app.TARGETS;
      libraryExample = lib.hasInfix "example plugin 1 lib 1 examples/plugin.rs\n" app.TARGETS;
      binary = lib.hasInfix "bin tool 1 bin 1 src/bin/tool.rs\n" app.TARGETS;
    };
    expected = {
      renamedNormal = true;
      dev = true;
      build = true;
      exceptionSkipped = false;
      exceptionStillLinked = true;
      example = true;
      libraryExample = true;
      binary = true;
    };
  };

  # Without bloomery.lock, edges name only renamed externs and features come
  # from the manifest resolution.
  testUnusedDependencyChecksResolveWithoutLock = let
    app =
      (rawMkWorkspace {
        root = ../tests/unused-deps-workspace;
        source.bloomeryLock = null;
        features.cratesIoIndex = ../tests/crates-index;
        checks = {
          enable = true;
          unusedDependencies.compiler = true;
        };
      }).checks."app:unused-dependencies";
  in {
    expr = {
      renamedNormal = lib.hasInfix "normal core_lib dep-lib\n" app.DECLARATIONS;
      intrinsicNormal = lib.hasInfix "normal dep_unused dep-unused\n" app.DECLARATIONS;
      intrinsicExtern = lib.hasInfix "dep_bin" app.NORMAL_EXTERNS;
      defaultFeatures = lib.hasInfix "feature=\"default\"" app.buildPhase;
    };
    expected = {
      renamedNormal = true;
      intrinsicNormal = true;
      intrinsicExtern = true;
      defaultFeatures = true;
    };
  };

  testManifestChecksAreReadOnlyAndExplainRepairs = {
    expr = {
      hasWriteOperation = lib.hasInfix "builtins.writeFile" manifestCheckSource;
      hasWorkspaceDependencyRepair =
        lib.hasInfix "workspace = true" workspaceSource
        && lib.hasInfix "[workspace.dependencies]" workspaceSource;
      hasDefaultFeaturesRepair = lib.hasInfix "default-features = false" workspaceSource;
    };
    expected = {
      hasWriteOperation = false;
      hasWorkspaceDependencyRepair = true;
      hasDefaultFeaturesRepair = true;
    };
  };

  testCrossContextCrateDiffersFromNative = {
    expr =
      crossWorkspace.contextCrates."lib-calc-0.1.0"."lib-core-0.1.0".drvPath
      != metadataWorkspace.contextCrates."lib-calc-0.1.0"."lib-core-0.1.0".drvPath;
    expected = true;
  };

  testMkWorkspaceOmitsRecursiveCheckOnCrossSystems = {
    expr = builtins.hasAttr "bloomery:check" crossWorkspace.checks;
    expected = false;
  };

  testMkWorkspaceOmitsLegacyAndReplacementSyncApps = {
    expr = {
      hasLockApp = builtins.hasAttr "lock" metadataWorkspace.apps;
      hasSyncApp = builtins.hasAttr "sync" metadataWorkspace.apps;
      hasBinaryApp = builtins.hasAttr "bin-calc" metadataWorkspace.apps;
      hasDefaultApp = builtins.hasAttr "default" metadataWorkspace.apps;
    };
    expected = {
      hasLockApp = false;
      hasSyncApp = false;
      hasBinaryApp = true;
      hasDefaultApp = true;
    };
  };

  testMkLibDoesNotExportLockGeneratorTools = {
    expr = {
      hasLockTools = builtins.hasAttr "lock" library;
      hasAppsAlias = builtins.hasAttr "apps" library;
      keepsPureLockParser = builtins.hasAttr "parseLock" library;
    };
    expected = {
      hasLockTools = false;
      hasAppsAlias = false;
      keepsPureLockParser = true;
    };
  };

  testLockValidationStaysReadOnlyAndRepairsUseSync = {
    expr = {
      hasSyncRepairGuidance = lib.hasInfix "Run 'bloomery sync'" lockCheckSource;
      hasOldLockAppGuidance = lib.hasInfix "nix run <bloomery>#lock" lockCheckSource;
      hasWriteOperation = lib.hasInfix "builtins.writeFile" lockCheckSource;
      hasLockScriptExport = lib.hasInfix "lockScript" workspaceSource;
      hasDigestMismatch = lib.hasInfix "bloomery.lock is out of date with Cargo.lock" lockCheckSource;
      hasDigestComparison = lib.hasInfix "recordedCargoHash != cargoLockHash" lockCheckSource;
      hasCompletenessCheck = lib.hasInfix "missing from bloomery.lock" lockCheckSource;
      hasMemberVersionCheck = lib.hasInfix "does not match Cargo.lock" lockCheckSource;
    };
    expected = {
      hasSyncRepairGuidance = true;
      hasOldLockAppGuidance = false;
      hasWriteOperation = false;
      hasLockScriptExport = false;
      hasDigestMismatch = true;
      hasDigestComparison = true;
      hasCompletenessCheck = true;
      hasMemberVersionCheck = true;
    };
  };

  testAppEntryShape = {
    expr = let
      app = metadataWorkspace.apps."bin-calc";
    in {
      type = app.type;
      programIsString = builtins.isString app.program;
      programHasBinaryName = lib.hasSuffix "/bin/bin-calc" app.program;
    };
    expected = {
      type = "app";
      programIsString = true;
      programHasBinaryName = true;
    };
  };

  testSourceMembersRestrictWorkspace = {
    expr = {
      hasSelectedPackage = builtins.hasAttr "bin-calc" sourceMembersWorkspace.packages;
      omitsUnselectedPackage = !(builtins.hasAttr "bin-report" sourceMembersWorkspace.packages);
      hasSelectedCheck = builtins.hasAttr "bin-calc:test" sourceMembersWorkspace.checks;
      omitsUnselectedCheck = !(builtins.hasAttr "lib-core:clippy" sourceMembersWorkspace.checks);
      retainsDependencyCrate = builtins.hasAttr "lib-core-0.1.0" sourceMembersWorkspace.crates;
    };
    expected = {
      hasSelectedPackage = true;
      omitsUnselectedPackage = true;
      hasSelectedCheck = true;
      omitsUnselectedCheck = true;
      retainsDependencyCrate = true;
    };
  };

  testSourceMembersRejectUnknownNames = {
    expr = (builtins.tryEval (builtins.deepSeq unknownMemberWorkspace.packages true)).success;
    expected = false;
  };

  testLibraryVisibilityAliasPrecedence = {
    expr = {
      libAliasWins = builtins.hasAttr "lib-calc:lib" libAliasWorkspace.packages;
      packageCreateLibUsed = builtins.hasAttr "lib-calc:lib" packageCreateLibWorkspace.packages;
      createLibToggleUsed = builtins.hasAttr "lib-calc:lib" createLibToggleWorkspace.packages;
    };
    expected = {
      libAliasWins = true;
      packageCreateLibUsed = true;
      createLibToggleUsed = true;
    };
  };

  testDevVisibilityAliasPrecedence = {
    expr = {
      devAliasWins = builtins.hasAttr "bin-calc:dev" devAliasWorkspace.apps;
      packageCreateDevUsed = builtins.hasAttr "bin-calc:dev" packageCreateDevWorkspace.apps;
      createDevToggleUsed = builtins.hasAttr "bin-calc:dev" createDevToggleWorkspace.apps;
    };
    expected = {
      devAliasWins = true;
      packageCreateDevUsed = true;
      createDevToggleUsed = true;
    };
  };

  testReleaseAndDevProfileFlags = {
    expr = {
      releaseBinaryOpt = lib.hasInfix "-Copt-level=2" profileWorkspace.packages."bin-calc".buildPhase;
      releaseBinaryLto = lib.hasInfix "-Clto=thin" profileWorkspace.packages."bin-calc".buildPhase;
      releaseCrateUsesProfile = lib.hasInfix "-Copt-level=2" profileWorkspace.crates."lib-calc-0.1.0".buildPhase;
      devCrateOpt = lib.hasInfix "-Copt-level=0" profileWorkspace.devCrates."lib-calc-0.1.0".buildPhase;
      devCrateCodegen = lib.hasInfix "-Ccodegen-units=256" profileWorkspace.devCrates."lib-calc-0.1.0".buildPhase;
    };
    expected = {
      releaseBinaryOpt = true;
      releaseBinaryLto = true;
      releaseCrateUsesProfile = true;
      devCrateOpt = true;
      devCrateCodegen = true;
    };
  };

  testManifestProfileProvidesBase = {
    expr = {
      manifestBase = lib.hasInfix "-Copt-level=1" profileFixtureWorkspace.packages."profile-app".buildPhase;
      explicitOverrides = lib.hasInfix "-Copt-level=2" profileFixtureOverrideWorkspace.packages."profile-app".buildPhase;
      explicitDropsBase = !(lib.hasInfix "-Copt-level=1" profileFixtureOverrideWorkspace.packages."profile-app".buildPhase);
    };
    expected = {
      manifestBase = true;
      explicitOverrides = true;
      explicitDropsBase = true;
    };
  };

  testDefaultPackagePrefersDefaultBinary = {
    expr = {
      defaultIsNamedDefault = defaultBinWorkspace.packages.default.name == "default-0.1.0";
      hasSiblingBinary = builtins.hasAttr "host-app" defaultBinWorkspace.packages;
      fallbackUsesFirstBinary = metadataWorkspace.packages.default.name == "bin-calc-0.1.0";
    };
    expected = {
      defaultIsNamedDefault = true;
      hasSiblingBinary = true;
      fallbackUsesFirstBinary = true;
    };
  };

  testWorkspaceLockAndConfigOutputs = {
    expr = {
      lockHasBinCalc = metadataWorkspace.lock.byId ? "bin-calc-0.1.0";
      configRoot = metadataWorkspace.config.root == ../tests/basic-workspace;
    };
    expected = {
      lockHasBinCalc = true;
      configRoot = true;
    };
  };

  testDevShellContentsAndDisabled = {
    expr = let
      shell = customDevShellWorkspace.devShell;
      inputs = shell.nativeBuildInputs or [];
    in {
      isDerivation = shell.type or null == "derivation";
      shellHook = lib.hasInfix "echo custom-hook" (shell.shellHook or "");
      packages = lib.sort builtins.lessThan (map lib.getName inputs);
      disabledIsNull = disabledDevShellWorkspace.devShell == null;
    };
    expected = {
      isDerivation = true;
      shellHook = true;
      packages = ["cargo" "clippy" "hello" "rustc"];
      disabledIsNull = true;
    };
  };

  testDevShellIncludesConfiguredCli = {
    expr = lib.elem pkgs.hello cliDevShellWorkspace.devShell.nativeBuildInputs;
    expected = true;
  };

  testDevShellOmitsUnconfiguredCli = {
    expr =
      lib.any (p: (p.pname or "") == "bloomery")
      metadataWorkspace.devShell.nativeBuildInputs;
    expected = false;
  };

  testPackageChecksReuseReleaseDerivations = {
    expr = {
      binReuse = metadataWorkspace.checks."bin-calc:bin".drvPath == metadataWorkspace.packages."bin-calc".drvPath;
      libReuse = metadataWorkspace.checks."lib-calc:lib".drvPath == metadataWorkspace.crates."lib-calc-0.1.0".drvPath;
    };
    expected = {
      binReuse = true;
      libReuse = true;
    };
  };

  testOverrideMergePrecedence = {
    expr = {
      colocatedEnv = overridesWorkspace.packages."bin-calc".COLOCATED_OVERRIDE_VAR == "injected_from_member_override";
      sharedColocated = overridesWorkspace.packages."bin-calc".SHARED_OVERRIDE_VAR == "colocated";
      sharedExplicit = overridesExplicitWorkspace.packages."bin-calc".SHARED_OVERRIDE_VAR == "explicit";
      serial = lib.hasInfix "42 serial" overridesExplicitWorkspace.checks."bin-calc:test".checkPhase;
      single = lib.hasInfix "42 serial --single-program" overridesExplicitWorkspace.checks."bin-calc:test".checkPhase;
      timeout = lib.hasInfix "42 " overridesExplicitWorkspace.checks."bin-calc:test".checkPhase;
    };
    expected = {
      colocatedEnv = true;
      sharedColocated = true;
      sharedExplicit = true;
      serial = true;
      single = true;
      timeout = true;
    };
  };

  testStaleLockBehavior = {
    expr = {
      throwsWhenConfigured = !(builtins.tryEval (staleWorkspace.packages."bin-calc".drvPath != "")).success;
      toleratesWhenLax = (builtins.tryEval (staleLaxWorkspace.packages."bin-calc".drvPath != "")).success;
    };
    expected = {
      throwsWhenConfigured = true;
      toleratesWhenLax = true;
    };
  };

  testMissingLockFailsWithSyncGuidance = {
    expr = {
      fails = !(builtins.tryEval (missingLockWorkspace.packages."bin-calc".drvPath != "")).success;
      guidance = lib.hasInfix "Please run 'bloomery sync'" workspaceSource;
    };
    expected = {
      fails = true;
      guidance = true;
    };
  };

  # NIXLIB-FLAKE-OUTPUTS-042 to NIXLIB-FLAKE-OUTPUTS-045: a library without documentation examples has no
  # doctest derivation, and anything the scan cannot judge keeps one.
  testDoctestScanJudgesThousandsOfSourcesConservatively = let
    scan = (import ./workspace/doctests.nix {inherit lib;}).mayHoldDoctest;
    plain = i: "pub fn f${toString i}() -> u32 {\n    // ordinary comment\n    ${toString i}\n}\n";
    unsure = [
      "//! Example:\n//!\n//! ```\n//! f();\n//! ```\n"
      "/// Text\n///\n///     indented code\npub fn f() {}\n"
      "/// Tab\n///\t\tcode\npub fn f() {}\n"
      "/// Space then tab\n/// \tcode\npub fn f() {}\n"
      "/// Quote\n///\n/// >     code\npub fn f() {}\n"
      "/// List\n///\n/// -     code\npub fn f() {}\n"
      "//! Inner\n//!\n//! -     code\n"
      "/// ${builtins.concatStringsSep "" (builtins.genList (_: "word ") 60)}\npub fn f() {}\n"
      "/** block docs\n\n    f();\n*/\npub fn f() {}\n"
      "#![doc = include_str!(\"../README.md\")]\n"
      "#[cfg_attr(docsrs, doc = generated!())]\npub fn f() {}\n"
      "include!(\"../generated.rs\");\n"
      "#[path = \"../other.rs\"]\nmod other;\n"
      "#[cfg_attr(unix, path = \"../other.rs\")]\nmod other;\n"
      "#[cfg_attr(unix, path=\"../other.rs\")]\nmod other;\n"
      "macro_rules! m { () => { #[doc = $d] pub fn f() {} } }\n"
    ];
    range = lib.range 0 999;
  in {
    expr = {
      plainWithoutDoctest = builtins.length (builtins.filter (i: !(scan (plain i))) range);
      unsureWithDoctest = builtins.length (builtins.filter scan (lib.concatMap (_: unsure) range));
      unsureKinds = builtins.length unsure;
      eachUnsureKept = builtins.all scan unsure;
    };
    expected = {
      plainWithoutDoctest = 1000;
      unsureWithDoctest = 16000;
      unsureKinds = 16;
      eachUnsureKept = true;
    };
  };
  testDoctestChecksExistOnlyForLibrariesWithExamples = let
    doctestNames = root: doctestNamesWith {inherit root;};
    doctestNamesWith = args:
      builtins.sort builtins.lessThan (map (lib.removeSuffix ":doctest") (
        builtins.filter (lib.hasSuffix ":doctest") (builtins.attrNames (mkWorkspace args).checks)
      ));
    libraryNames = root:
      map (lib.removeSuffix ":clippy") (
        builtins.filter (lib.hasSuffix ":clippy") (builtins.attrNames (mkWorkspace {inherit root;}).checks)
      );
  in {
    expr = {
      basic = doctestNames ../tests/basic-workspace;
      names = doctestNames ../tests/library-names-workspace;
      namesLibraries = builtins.length (libraryNames ../tests/library-names-workspace);
      # A replaced source is not the scanned tree, so the check stays.
      replacedSource = doctestNamesWith {
        root = ../tests/basic-workspace;
        overrides.lib-msg.src = ../tests/basic-workspace/crates/lib-msg;
      };
      alwaysForWorkspace = builtins.length (doctestNamesWith {
        root = ../tests/library-names-workspace;
        checks.alwaysDoctests = true;
      });
      alwaysForCrate = doctestNamesWith {
        root = ../tests/basic-workspace;
        overrides.lib-msg.alwaysDoctest = true;
      };
    };
    expected = {
      basic = ["lib-calc" "lib-core"];
      names = ["consumer-package" "renamed-consumer"];
      namesLibraries = 7;
      replacedSource = ["lib-calc" "lib-core" "lib-msg"];
      alwaysForWorkspace = 7;
      alwaysForCrate = ["lib-calc" "lib-core" "lib-msg"];
    };
  };

  # NIXLIB-FLAKE-OUTPUTS-044: a library keeps its doctest check when a
  # workspace crate it depends on, directly or not, is a procedural macro,
  # exports macros with examples or has a replaced source, even though it has no example.
  testDoctestChecksStayForCratesThatDependOnWorkspaceMacros = let
    fixtureLock = builtins.toFile "doctest-macros-Cargo.lock" ''
      version = 4

      [[package]]
      name = "carrier"
      version = "0.1.0"

      [[package]]
      name = "indirect"
      version = "0.1.0"
      dependencies = ["uses-macros"]

      [[package]]
      name = "macros"
      version = "0.1.0"

      [[package]]
      name = "plain"
      version = "0.1.0"

      [[package]]
      name = "uses-carrier"
      version = "0.1.0"
      dependencies = ["carrier"]

      [[package]]
      name = "uses-macros"
      version = "0.1.0"
      dependencies = ["macros"]

      [[package]]
      name = "uses-plain"
      version = "0.1.0"
      dependencies = ["plain"]
    '';
    doctestNames = overrides:
      builtins.sort builtins.lessThan (map (lib.removeSuffix ":doctest") (
        builtins.filter (lib.hasSuffix ":doctest") (builtins.attrNames (mkMacroWorkspace {inherit overrides;}).checks)
      ));
    mkMacroWorkspace = args:
      mkWorkspace ({
          root = ../tests/doctest-macros-workspace;
          source.cargoLock = fixtureLock;
          source.bloomeryLock = null;
          features.cratesIoIndex = ../tests/crates-index;
          devShell.enable = false;
        }
        // args);
  in {
    expr = {
      plain = doctestNames {};
      replacedSource = doctestNames {plain.src = ../tests/doctest-macros-workspace/crates/plain;};
    };
    expected = {
      # `macros` and `carrier` can add docs, the export of `plain` cannot.
      plain = ["carrier" "indirect" "uses-carrier" "uses-macros"];
      replacedSource = ["carrier" "indirect" "plain" "uses-carrier" "uses-macros" "uses-plain"];
    };
  };

  # NIXLIB-FLAKE-OUTPUTS-046 / NIXLIB-FLAKE-OUTPUTS-047: a crate's type
  # check is its own derivation only where clippy does not compile the same unit.
  testTypeCheckDerivationsExistOnlyWhereClippyDoesNotCoverThem = let
    checkNames = workspace:
      builtins.filter (lib.hasSuffix ":check") (builtins.attrNames workspace.checks);
    clippyNames = workspace:
      builtins.filter (lib.hasSuffix ":clippy") (builtins.attrNames workspace.checks);
    root = ../tests/library-names-workspace;
    covered = mkWorkspace {inherit root;};
    uncovered = mkWorkspace {
      inherit root;
      flags.clippy = ["-Aclippy::all"];
    };
    forced = mkWorkspace {
      inherit root;
      checks.alwaysCrateCheck = true;
    };
    forcedCrate = mkWorkspace {
      inherit root;
      overrides.other-package.alwaysCrateCheck = true;
    };
  in {
    expr = {
      coveredChecks = builtins.length (checkNames covered);
      coveredClippy = builtins.length (clippyNames covered);
      uncoveredChecks = builtins.length (checkNames uncovered);
      uncoveredClippy = builtins.length (clippyNames uncovered);
      forcedChecks = builtins.length (checkNames forced);
      forcedCrate = checkNames forcedCrate;
    };
    expected = {
      coveredChecks = 0;
      coveredClippy = 7;
      uncoveredChecks = 7;
      uncoveredClippy = 7;
      forcedChecks = 7;
      forcedCrate = ["other-package:check"];
    };
  };

  # NIXLIB-FLAKE-OUTPUTS-047: the clippy cfg is seen by clippy-driver only, so
  # a crate keeps its type check when it, or a workspace crate it depends on
  # (a macro there can expand to code behind `not(clippy)`), mentions the cfg
  # or has a replaced source.
  testTypeCheckStaysForCratesThatSeeTheClippyCfg = let
    fixtureLock = builtins.toFile "clippy-cfg-Cargo.lock" ''
      version = 4

      [[package]]
      name = "carrier"
      version = "0.1.0"

      [[package]]
      name = "indirect"
      version = "0.1.0"
      dependencies = ["uses-macros"]

      [[package]]
      name = "macros"
      version = "0.1.0"

      [[package]]
      name = "plain"
      version = "0.1.0"

      [[package]]
      name = "uses-carrier"
      version = "0.1.0"
      dependencies = ["carrier"]

      [[package]]
      name = "uses-macros"
      version = "0.1.0"
      dependencies = ["macros"]

      [[package]]
      name = "uses-plain"
      version = "0.1.0"
      dependencies = ["plain"]
    '';
    checkNames = args:
      builtins.sort builtins.lessThan (map (lib.removeSuffix ":check") (
        builtins.filter (lib.hasSuffix ":check") (builtins.attrNames
          (mkWorkspace ({
              root = ../tests/doctest-macros-workspace;
              source.cargoLock = fixtureLock;
              source.bloomeryLock = null;
              features.cratesIoIndex = ../tests/crates-index;
              devShell.enable = false;
            }
            // args)).checks)
      ));
  in {
    expr = {
      covered = checkNames {};
      replacedSource = checkNames {overrides.plain.src = ../tests/doctest-macros-workspace/crates/plain;};
      forcedCrate = checkNames {overrides.indirect.alwaysCrateCheck = true;};
    };
    expected = {
      # `carrier` mentions the cfg in a macro it exports; `uses-carrier` does not.
      covered = ["carrier" "uses-carrier"];
      replacedSource = ["carrier" "plain" "uses-carrier" "uses-plain"];
      forcedCrate = ["carrier" "indirect" "uses-carrier"];
    };
  };

  testClippyCfgScanRecognisesEveryWayToWriteTheCfg = let
    uses = (import ./workspace/doctests.nix {inherit lib;}).usesClippyCfg;
    mentions = [
      "#[cfg(not(clippy))]\nfn f() {}\n"
      "#[cfg(clippy)]\nfn f() {}\n"
      "#[cfg_attr(clippy, allow(dead_code))]\nfn f() {}\n"
      "#[cfg(all(test, clippy))]\nfn f() {}\n"
      "cfg_select! {\n    clippy => {}\n    _ => { fn f() {} }\n}\n"
      "cfg_select! { clippy=> {} _ => {} }\n"
      "cfg_select! {\n    clippy\n        =>\n    {}\n    _ => {}\n}\n"
      "if cfg!(clippy ) {}\n"
    ];
    others = [
      "#![allow(clippy::all)]\n"
      "#[allow(clippy::needless_return)]\nfn f() {}\n"
      "// run cargo clippy before pushing\n"
      "fn f() {}\n"
    ];
  in {
    expr = {
      mentions = map uses mentions;
      others = map uses others;
    };
    expected = {
      mentions = map (_: true) mentions;
      others = map (_: false) others;
    };
  };
}
