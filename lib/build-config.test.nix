{
  pkgs,
  lib ? pkgs.lib,
}: let
  rawLoader = import ./build-config.nix {inherit pkgs lib;};
  loader =
    rawLoader
    // {
      toWorkspaceArgs = request: let
        config = request.config or {};
      in
        rawLoader.toWorkspaceArgs (request // {config = {version = 4;} // config;});
    };
  options = import ./workspace/options.nix {inherit pkgs lib;};

  eval = config:
    options.evalWorkspaceOptions (loader.toWorkspaceArgs {
      root = ./.;
      inherit config;
    });

  fails = value: !(builtins.tryEval (builtins.deepSeq value true)).success;
in {
  testIntegrationProgramControls = {
    expr = let
      settings = tests: (eval {checks = {inherit tests;};}).checks.tests;
    in [
      (settings {})
      (settings {
        combineFrom = 4;
        verify = true;
        separateRuns = true;
        forbidIgnored = true;
      })
      (fails (settings {combineFrom = 0;}))
      (fails (settings {verify = 1;}))
      (fails (settings {separateRuns = 1;}))
      (fails (settings {forbidIgnored = 1;}))
      (fails (settings {exceptions = [];}))
      (fails (settings {typo = true;}))
    ];
    expected = [
      {
        combineFrom = null;
        verify = false;
        separateRuns = false;
        forbidIgnored = false;
      }
      {
        combineFrom = 4;
        verify = true;
        separateRuns = true;
        forbidIgnored = true;
      }
      true
      true
      true
      true
      true
      true
    ];
  };

  testBuildConfigDefaults = {
    expr = let
      cfg = eval {};
    in {
      cargoToml = cfg.source.cargoToml == ./. + "/Cargo.toml";
      cargoLock = cfg.source.cargoLock == ./. + "/Cargo.lock";
      libPackages = cfg.createLibPackages;
      devPackages = cfg.createDevPackages;
      devShellEnabled = cfg.devShell.enable;
      checksEnabled = cfg.checks.enable;
      includePackageChecks = cfg.checks.includePackageChecks;
      crateCheck = cfg.checks.crateCheck;
      lockFreshness = cfg.checks.throwOnOutOfDate;
      workspaceDependencies = cfg.checks.workspaceDependencies;
      noDefaultFeatures = cfg.checks.noDefaultFeatures;
      unify = cfg.build.unify;
      profileOptLevel = cfg.profile.optLevel;
    };
    expected = {
      cargoToml = true;
      cargoLock = true;
      libPackages = false;
      devPackages = false;
      devShellEnabled = true;
      checksEnabled = false;
      includePackageChecks = false;
      crateCheck = false;
      lockFreshness = false;
      workspaceDependencies = false;
      noDefaultFeatures = false;
      unify = true;
      profileOptLevel = null;
    };
  };

  testBuildTableIsMapped = {
    expr = let
      cfg = eval {
        build = {
          cargoToml = "Cargo.toml";
          cargoLock = "Cargo.lock";
          bloomeryLock = "bloomery.lock";
          members = ["alpha"];
          profileName = "dev";
          libPackages = true;
          devPackages = true;
        };
      };
    in {
      cargoToml = cfg.source.cargoToml;
      cargoLock = cfg.source.cargoLock;
      bloomeryLock = cfg.source.bloomeryLock;
      members = cfg.source.members;
      profileName = cfg.profileName;
      libPackages = cfg.createLibPackages;
      devPackages = cfg.createDevPackages;
    };
    expected = {
      cargoToml = ./. + "/Cargo.toml";
      cargoLock = ./. + "/Cargo.lock";
      bloomeryLock = ./. + "/bloomery.lock";
      members = ["alpha"];
      profileName = "dev";
      libPackages = true;
      devPackages = true;
    };
  };

  testToolchainPackagesResolve = {
    expr = let
      cfg = eval {
        build.toolchain = {
          rustc = "rustc";
          clippy = "clippy";
          cargo = "cargo";
          lld = "lld";
          mold = "mold";
          stdenv = "stdenv";
          linker = "mold";
        };
      };
    in {
      rustc = cfg.toolchain.rustc == pkgs.rustc;
      clippy = cfg.toolchain.clippy == pkgs.clippy;
      cargo = cfg.toolchain.cargo == pkgs.cargo;
      lld = cfg.toolchain.lld == pkgs.lld;
      mold = cfg.toolchain.mold == pkgs.mold;
      stdenv = cfg.toolchain.stdenv == pkgs.stdenv;
      linker = cfg.toolchain.linker;
    };
    expected = {
      rustc = true;
      clippy = true;
      cargo = true;
      lld = true;
      mold = true;
      stdenv = true;
      linker = "mold";
    };
  };

  testProfilesAndFlagsAreMapped = {
    expr = let
      cfg = eval {
        build.profile = {
          release = {
            optLevel = 2;
            lto = "thin";
          };
          dev.optLevel = 1;
          test.debuginfo = 2;
        };
        build.flags = {
          rustc = ["--cfg" "tokio_unstable"];
          doc = ["-Dwarnings"];
        };
      };
    in {
      profileOptLevel = cfg.profile.optLevel;
      profileLto = cfg.profile.lto;
      profileDevOptLevel = cfg.profileDev.optLevel;
      profileTestDebuginfo = cfg.profileTest.debuginfo;
      rustcFlags = cfg.flags.rustc;
      docFlags = cfg.flags.doc;
    };
    expected = {
      profileOptLevel = 2;
      profileLto = "thin";
      profileDevOptLevel = 1;
      profileTestDebuginfo = 2;
      rustcFlags = ["--cfg" "tokio_unstable"];
      docFlags = ["-Dwarnings"];
    };
  };

  testDevShellChecksAndFeaturesAreMapped = {
    expr = let
      cfg = eval {
        devShell = {
          enable = false;
          packages = ["hello"];
          shellHook = "echo hello";
        };
        checks = {
          enable = false;
          packages.enable = false;
          crates.enable = false;
          lockFreshness.enable = true;
          workspaceDependencies.enable = false;
          noDefaultFeatures.enable = false;
        };
        build = {
          unify = false;
        };
        features = {
          cratesIoIndex = "crates-io-index";
        };
      };
    in {
      devShellEnabled = cfg.devShell.enable;
      devShellPackages = cfg.devShell.packages == [pkgs.hello];
      shellHook = cfg.devShell.shellHook;
      checksEnabled = cfg.checks.enable;
      includePackageChecks = cfg.checks.includePackageChecks;
      crateCheck = cfg.checks.crateCheck;
      throwOnOutOfDate = cfg.checks.throwOnOutOfDate;
      workspaceDependencies = cfg.checks.workspaceDependencies;
      noDefaultFeatures = cfg.checks.noDefaultFeatures;
      unify = cfg.build.unify;
      cratesIoIndex = cfg.features.cratesIoIndex;
    };
    expected = {
      devShellEnabled = false;
      devShellPackages = true;
      shellHook = "echo hello";
      checksEnabled = false;
      includePackageChecks = false;
      crateCheck = false;
      throwOnOutOfDate = true;
      workspaceDependencies = false;
      noDefaultFeatures = false;
      unify = false;
      cratesIoIndex = ./. + "/crates-io-index";
    };
  };

  testDependencyPolicyConfigurationIsMapped = {
    expr = let
      cfg = eval {
        checks = {
          enable = true;
          vulnerabilities = {
            enable = true;
            ignoreAdvisories = ["RUSTSEC-2024-0001"];
            informational.unsound = "deny";
          };
          bans = {
            enable = true;
            allow = ["serde" "foo@1.2.3"];
            deny = ["bad-crate"];
            exceptions = ["legacy@0.1.0"];
          };
          licenses = {
            enable = true;
            allow = ["MIT" "Apache-2.0 WITH LLVM-exception"];
            deny = ["GPL-3.0-only"];
            exceptions = ["legacy"];
            overrides."legacy-crate@1.0.0" = "MIT OR Apache-2.0";
          };
        };
      };
    in {
      vulnerabilityEnabled = cfg.checks.vulnerabilities.enable;
      ignoredAdvisories = cfg.checks.vulnerabilities.ignoreAdvisories;
      defaultInformational = cfg.checks.vulnerabilities.informational.unmaintained;
      unsoundOutcome = cfg.checks.vulnerabilities.informational.unsound;
      banAllow = cfg.checks.bans.allow;
      banDeny = cfg.checks.bans.deny;
      banExceptions = cfg.checks.bans.exceptions;
      licenseAllow = cfg.checks.licenses.allow;
      licenseDeny = cfg.checks.licenses.deny;
      licenseExceptions = cfg.checks.licenses.exceptions;
      licenseOverride = cfg.checks.licenses.overrides."legacy-crate@1.0.0";
    };
    expected = {
      vulnerabilityEnabled = true;
      ignoredAdvisories = ["RUSTSEC-2024-0001"];
      defaultInformational = "warn";
      unsoundOutcome = "deny";
      banAllow = ["serde" "foo@1.2.3"];
      banDeny = ["bad-crate"];
      banExceptions = ["legacy@0.1.0"];
      licenseAllow = ["MIT" "Apache-2.0 WITH LLVM-exception"];
      licenseDeny = ["GPL-3.0-only"];
      licenseExceptions = ["legacy"];
      licenseOverride = "MIT OR Apache-2.0";
    };
  };

  testDependencyPolicyConfigurationRejectsInvalidValues = {
    expr = builtins.all (config:
      fails (loader.toWorkspaceArgs {
        root = ./.;
        inherit config;
      })) [
      {checks.vulnerabilities.informational.notice = "fail";}
      {checks.vulnerabilities.ignoreAdvisories = ["CVE-2024-0001"];}
      {checks.bans.allow = ["bad selector@latest"];}
      {checks.licenses.allow = ["MIT OR Apache-2.0"];}
      {checks.licenses.deny = ["MIT WITH OR"];}
      {checks.licenses.overrides."bad selector" = "MIT";}
      {checks.licenses.overrides.legacy = "MIT OR";}
    ];
    expected = true;
  };

  testNonBuildTablesAreIgnored = {
    expr = let
      cfg = eval {
        specs.dir = "specs";
        scanners.rust.enabled = true;
        build.libPackages = true;
      };
    in {
      libPackages = cfg.createLibPackages;
      cargoToml = cfg.source.cargoToml == ./. + "/Cargo.toml";
    };
    expected = {
      libPackages = true;
      cargoToml = true;
    };
  };

  testUnknownBuildKeyFails = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.build.bogus = true;
    });
    expected = true;
  };

  testRemovedRootBuildTablesFail = {
    expr = map fails [
      (loader.toWorkspaceArgs {
        root = ./.;
        config.toolchain.rustc = "rustc";
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.profile.release.optLevel = 2;
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.flags.rustc = ["-Dwarnings"];
      })
    ];
    expected = [true true true];
  };

  testCheckFamiliesRequireTheirOwnEnableTables = {
    expr = map fails [
      (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.crates = true;
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.packages.unknown = true;
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.crateCheck = false;
      })
    ];
    expected = [true true true];
  };

  testWrongTableTypeFails = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.build = "not-a-table";
    });
    expected = true;
  };

  testCodeHealthConfigIsValidatedAndNotPassedToNixChecks = {
    expr = let
      args = loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth = {
          enable = false;
          duplicationFreeRatio = 0.25;
          weights.complexity = 12.5;
          crateSlocLimit = 1500;
          maxCrateSloc = 5000;
          crateExceptions."packages/demo/Cargo.toml".maxCrateSloc = 6000;
        };
      };
    in {
      cliPolicyRemoved = !(args.checks ? codeHealth);
      invalidRatio = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.duplicationFreeRatio = 1.0;
      });
      hardBelowSoft = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth = {
          cyclomaticLimit = 10;
          maxCyclomatic = 9;
        };
      });
      badWindow = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.duplicateMinTokens = 15;
      });
      crateHardBelowSoft = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth = {
          crateSlocLimit = 2000;
          maxCrateSloc = 1500;
        };
      });
      weightPrecision = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.weights.complexity = 12.501;
      });
      zeroWeights = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.weights = {
          complexity = 0;
          size = 0;
          nesting = 0;
          duplication = 0;
          crateSize = 0;
        };
      });
      exceptionBelowSoft = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.crateExceptions."packages/demo/Cargo.toml".maxCrateSloc = 1499;
      });
      exceptionUnknownField = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.crateExceptions."packages/demo/Cargo.toml".maxTokens = 3000;
      });
      exceptionBadPath = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.codeHealth.crateExceptions."../demo/Cargo.toml".maxCrateSloc = 6000;
      });
    };
    expected = {
      cliPolicyRemoved = true;
      invalidRatio = true;
      hardBelowSoft = true;
      badWindow = true;
      crateHardBelowSoft = true;
      weightPrecision = true;
      zeroWeights = true;
      exceptionBelowSoft = true;
      exceptionUnknownField = true;
      exceptionBadPath = true;
    };
  };

  testCliCheckPolicyTablesAreValidatedAndNotPassedToNix = {
    expr = let
      args = loader.toWorkspaceArgs {
        root = ./.;
        config.checks.specifications = {
          enable = true;
          maxTestsPerRequirement = 7;
          maxRequirementsPerTest = 5;
          testExceptions.roundtrip = {
            path = "tests/*.rs";
            name = "roundtrip";
            maxRequirements = 6;
            reason = "Protocol integration";
          };
          requirementExceptions."_DEMO-2D-RULE-0001" = {
            maxTests = 9;
            reason = "Valid identifier grammar";
          };
          notRun = "deny";
          notRunSystems = ["aarch64-linux"];
          untiedTests = "report";
          maxUntiedTests = 2;
          requireCrateOwnership = false;
          requirementExceptions."DEMO-TESTS-RULE-001" = {
            maxTests = 9;
            reason = "Boundary cases";
          };
          untiedExceptions."tests/**/*.rs" = {
            reason = "Infrastructure";
            name = "helper";
          };
          crates."crates/demo/Cargo.toml" = {
            features = ["DEMO/TESTS"];
            minLinkedTests = 0;
          };
        };
        config.checks.clippySuppressions = {
          enable = true;
          allow = ["clippy::unwrap_used"];
        };
        config.checks.unusedDependencies = {
          enable = true;
          exceptions = ["openssl-sys"];
        };
      };
    in {
      policiesRemoved = !(args.checks ? specifications) && !(args.checks ? clippySuppressions);
      badSpecType = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.specifications.enable = "true";
      });
      badSpecLimit = builtins.all (value:
        fails (loader.toWorkspaceArgs {
          root = ./.;
          config.checks.specifications = {
            enable = false;
            maxTestsPerRequirement = value;
          };
        })) [0 (-1) 1.5 true "5"];
      badSpecExceptions = builtins.all (policy:
        fails (loader.toWorkspaceArgs {
          root = ./.;
          config.checks.specifications = policy;
        })) [
        {notRun = "off";}
        {notRunSystems = [false];}
        {untiedTests = "warn";}
        {maxUntiedTests = -1;}
        {maxRequirementsPerTest = 0;}
        {maxRequirementsPerTest = "5";}
        {
          testExceptions.bad = {
            path = "tests/a.rs";
            maxRequirements = 6;
          };
        }
        {
          testExceptions.bad = {
            path = "../a.rs";
            maxRequirements = 6;
            reason = "Invalid";
          };
        }
        {
          testExceptions.bad = {
            path = "tests/a.rs";
            maxRequirements = 0;
            reason = "Invalid";
          };
        }
        {
          testExceptions.bad = {
            path = "tests/a.rs";
            name = "";
            maxRequirements = 6;
            reason = "Invalid";
          };
        }
        {
          testExceptions." " = {
            path = "tests/a.rs";
            maxRequirements = 6;
            reason = "Invalid";
          };
        }
        {requirementExceptions."DEMO-TESTS-RULE-001" = {maxTests = 9;};}
        {untiedExceptions."../tests/*" = {reason = "Invalid path";};}
        {crates."crates/demo/Cargo.toml" = {exclude = true;};}
        {crates."crates/demo/Cargo.toml" = {features = ["DEMO/TESTS" "DEMO/TESTS"];};}
      ];
      badLintName = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.clippySuppressions.allow = ["unwrap_used"];
      });
      duplicateLint = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.clippySuppressions.allow = ["clippy::unwrap_used" "clippy::unwrap_used"];
      });
      badUnusedException = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.unusedDependencies.exceptions = ["serde@1.0.0"];
      });
      duplicateUnusedException = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.unusedDependencies.exceptions = ["serde" "serde"];
      });
      badUnusedEnable = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.checks.unusedDependencies.enable = "true";
      });
    };
    expected = {
      policiesRemoved = true;
      badSpecType = true;
      badSpecLimit = true;
      badSpecExceptions = true;
      badLintName = true;
      duplicateLint = true;
      badUnusedException = true;
      duplicateUnusedException = true;
      badUnusedEnable = true;
    };
  };

  testUnusedDependenciesCompilerMapsToWorkspaceOptions = {
    expr = let
      args = loader.toWorkspaceArgs {
        root = ./.;
        config.checks.unusedDependencies = {
          enable = true;
          compiler = true;
          exceptions = ["openssl-sys"];
        };
      };
      defaults = loader.toWorkspaceArgs {
        root = ./.;
        config.checks.unusedDependencies.enable = true;
      };
    in {
      mapped = args.checks.unusedDependencies;
      defaulted = defaults.checks.unusedDependencies;
    };
    expected = {
      mapped = {
        compiler = true;
        exceptions = ["openssl-sys"];
      };
      defaulted = {
        compiler = false;
        exceptions = [];
      };
    };
  };

  testUnusedDependenciesCompilerRejectsNonBoolean = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.checks.unusedDependencies.compiler = "true";
    });
    expected = true;
  };

  testWrongPathTypeFails = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.build.cargoToml = 1;
    });
    expected = true;
  };

  testUnresolvablePackageFails = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.build.toolchain.rustc = "definitely-not-a-real-package";
    });
    expected = true;
  };

  testMissingConfigurationFileFails = {
    expr = fails (loader.readConfig ./nonexistent-workspace-root);
    expected = true;
  };

  testUnversionedConfigurationFileFails = {
    expr = fails (loader.readConfig ../tests/config-fixtures/unversioned);
    expected = true;
  };

  testConfigVersionValidation = {
    expr = {
      missing = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config = {};
      });
      zero = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = 0;
      });
      negative = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = -1;
      });
      float = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = 2.0;
      });
      string = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = "2";
      });
      boolean = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = true;
      });
      future = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = 5;
      });
      old = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = 1;
      });
      previous = fails (rawLoader.toWorkspaceArgs {
        root = ./.;
        config.version = 2;
      });
      current =
        !fails (rawLoader.toWorkspaceArgs {
          root = ./.;
          config.version = 4;
        });
    };
    expected = {
      missing = true;
      zero = true;
      negative = true;
      float = true;
      string = true;
      boolean = true;
      future = true;
      old = true;
      previous = true;
      current = true;
    };
  };

  testValidConfigurationFileIsRead = {
    expr = let
      config = loader.readConfig ../tests/config-fixtures/valid;
      cfg = options.evalWorkspaceOptions (loader.toWorkspaceArgs {
        root = ../tests/config-fixtures/valid;
        inherit config;
      });
    in {
      version = config.version;
      libPackages = cfg.createLibPackages;
      devPackages = cfg.createDevPackages;
      linker = cfg.toolchain.linker;
      profileOptLevel = cfg.profile.optLevel;
    };
    expected = {
      version = 4;
      libPackages = true;
      devPackages = true;
      linker = "mold";
      profileOptLevel = 2;
    };
  };

  testFormattersTableIsMapped = {
    expr = let
      cfg = eval {
        formatters.toml-sort.enable = false;
        formatters.rustfmt.before = ["alejandra"];
      };
    in {
      tomlSortDisabled = cfg.formatters.toml-sort.enable == false;
      rustfmtBefore = cfg.formatters.rustfmt.before;
    };
    expected = {
      tomlSortDisabled = true;
      rustfmtBefore = ["alejandra"];
    };
  };

  testUnknownFormatterKeyFails = {
    expr = fails (loader.toWorkspaceArgs {
      root = ./.;
      config.formatters.prettier.command = "prettier";
    });
    expected = true;
  };

  testOptimizeTableIsMapped = {
    expr = let
      config = loader.readConfig ../tests/config-fixtures/optimize;
      cfg = options.evalWorkspaceOptions (loader.toWorkspaceArgs {
        root = ../tests/config-fixtures/optimize;
        inherit config;
      });
    in {
      enabled = cfg.optimize.my-server.enable;
      script = cfg.optimize.my-server.script == ../tests/config-fixtures/optimize + "/scripts/train-my-server.sh";
      systemTargetCpu = cfg.optimize.my-server.systems.x86_64-linux.targetCpu;
      pgoEnable = cfg.optimize.my-server.pgo.enable;
      pgoScope = cfg.optimize.my-server.pgo.scope;
      boltEnable = cfg.optimize.my-server.bolt.enable;
      boltFunctions = cfg.optimize.my-server.bolt.functions;
      boltBlocks = cfg.optimize.my-server.bolt.blocks;
      disabledScript = cfg.optimize.disabled-server.script;
      entryCount = builtins.length (builtins.attrNames cfg.optimize);
    };
    expected = {
      enabled = true;
      script = true;
      systemTargetCpu = "x86-64-v4";
      pgoEnable = true;
      pgoScope = "all";
      boltEnable = true;
      boltFunctions = false;
      boltBlocks = true;
      disabledScript = null;
      entryCount = 2;
    };
  };

  testOptimizeInvalidShapesFail = {
    expr = map fails [
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize = "not-a-table";
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = "not-a-table";
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = "yes";
          script = "train.sh";
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          bogus = true;
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          targetCpu = "";
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          systems = "x86_64-linux";
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          systems.x86_64-linux.targetCpu = 5;
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          systems.x86_64-linux.bogus = true;
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          pgo = {scope = "everything";};
        };
      })
      (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "train.sh";
          bolt = {
            functions = false;
            blocks = false;
          };
        };
      })
    ];
    expected = [true true true true true true true true true true];
  };

  testOptimizeScriptValidation = {
    expr = let
      disabledCfg = options.evalWorkspaceOptions (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {enable = false;};
      });
      stagesDisabledCfg = options.evalWorkspaceOptions (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          pgo = {enable = false;};
          bolt = {enable = false;};
        };
      });
    in {
      # Enabled entries with a training stage require a non-empty script.
      enabledWithoutScript = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {enable = true;};
      });
      emptyScript = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "";
        };
      });
      # Scripts must stay inside the workspace root.
      escapingScript = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "../escape.sh";
        };
      });
      absoluteScript = fails (loader.toWorkspaceArgs {
        root = ./.;
        config.optimize.my-server = {
          enable = true;
          script = "/absolute.sh";
        };
      });
      # A disabled entry does not require a script.
      disabledIsAccepted =
        disabledCfg.optimize.my-server.enable
        == false
        && disabledCfg.optimize.my-server.script == null;
      # An entry with every stage disabled needs no script either.
      stagesDisabledAccept =
        stagesDisabledCfg.optimize.my-server.script
        == null
        && stagesDisabledCfg.optimize.my-server.pgo.enable == false
        && stagesDisabledCfg.optimize.my-server.bolt.enable == false;
    };
    expected = {
      enabledWithoutScript = true;
      emptyScript = true;
      escapingScript = true;
      absoluteScript = true;
      disabledIsAccepted = true;
      stagesDisabledAccept = true;
    };
  };

  testFlakeElevationDefaults = {
    expr = let
      flakes = loader.checkFlakes {
        tests-basic.path = "tests/basic-workspace";
      };
    in {
      path = flakes.tests-basic.path;
      packages = flakes.tests-basic.packages;
      apps = flakes.tests-basic.apps;
      checks = flakes.tests-basic.checks;
    };
    expected = {
      path = "tests/basic-workspace";
      packages = false;
      apps = false;
      checks = "none";
    };
  };

  testFlakeInvalidShapesFail = {
    expr = map fails [
      (loader.checkFlakes {x = {packages = true;};})
      (loader.checkFlakes {
        x = {
          path = "tests/x";
          bogus = true;
        };
      })
      (loader.checkFlakes {
        x = {
          path = "tests/x";
          packages = "yes";
        };
      })
      (loader.checkFlakes {
        x = {
          path = "tests/x";
          apps = 1;
        };
      })
      (loader.checkFlakes {
        x = {
          path = "tests/x";
          checks = "always";
        };
      })
      (loader.checkFlakes {x = {path = "../outside";};})
      (loader.checkFlakes {x = {path = "/absolute";};})
    ];
    expected = [true true true true true true true];
  };

  testFlakeMissingDirectoryFails = {
    expr = fails (loader.loadFlakes ../tests/composition-missing-fixture);
    expected = true;
  };

  testCheckProfileIsMapped = {
    expr = {
      default = (eval {}).checks.profile;
      cargo = (eval {checks.profile = "cargo";}).checks.profile;
      release = (eval {checks.profile = "release";}).checks.profile;
    };
    expected = {
      default = "dev";
      cargo = "cargo";
      release = "release";
    };
  };

  testUnknownCheckProfileFails = {
    expr = fails (eval {checks.profile = "fast";});
    expected = true;
  };
}
