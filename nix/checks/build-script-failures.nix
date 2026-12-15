{
  pkgs,
  lib,
  arguments,
  consumers,
  builders,
  source,
}: let
  failing = consumers (arguments
    // {
      src = source "failing-script" ''
        println!("captured output");
        eprintln!("script stderr");
        std::process::exit(42);
      '' "";
    });
  # Nix aborts before starting a consumer of a failed input. Verify every
  # consumer references that input and exercise the failing derivation itself.
  failedScripts = lib.unique (map (drv:
    assert lib.hasInfix (builtins.unsafeDiscardStringContext "${drv.buildScript}/result.json") drv.buildPhase;
      drv.buildScript) (lib.attrValues failing));
  diagnostic = (builders.checkCrateWith {}) (arguments
    // {
      src = source "script-diagnostics" ''
        println!("cargo:warning=visible warning");
        println!("cargo::unknown-key=ignored");
        println!("cargo::error=explicit failure");
      '' "";
    });
  failureLog = drv: "${pkgs.testers.testBuildFailure drv}/testBuildFailure.log";
in
  pkgs.runCommand "build-script-failures" {
    passthru.bloomery = [
      "NIXLIB-GRAPH-SCRIPTS-002"
      "NIXLIB-GRAPH-SCRIPTS-007"
      "NIXLIB-GRAPH-SCRIPTS-008"
    ];
  } ''
    ${lib.concatMapStrings (drv: ''
        grep -q 'script stderr' ${failureLog drv}
        grep -q 'captured output' ${failureLog drv}
      '')
      failedScripts}
    log=${failureLog diagnostic.buildScript}
    grep -q 'warning: visible warning' "$log"
    grep -q 'unknown build script directive unknown-key' "$log"
    grep -q 'error: explicit failure' "$log"
    mkdir "$out"
  ''
