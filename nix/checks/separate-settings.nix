{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders/default.nix {inherit pkgs lib;};
  src = pkgs.runCommand "test-settings" {} ''
    mkdir -p "$out/src"
    cat > "$out/src/lib.rs" <<'RS'
    #[test]
    fn environment() {
        assert_eq!(env!("COMPILE_VALUE"), std::env::var("COMPILE_VALUE").unwrap());
        assert_eq!(option_env!("RUN_VALUE"), None);
        assert_eq!(std::env::var("RUN_VALUE").unwrap(), "yes");
        for tool in ["cargo", "rustc", "cc"] {
            assert!(std::process::Command::new(tool).arg("--version").status().unwrap().success());
        }
        assert!(std::path::Path::new(&std::env::var_os("RUSTC").unwrap()).is_file());
    }
    RS
  '';
  build = test: value:
    (builders.testCrateWith {}) {
      inherit src;
      pkg = {
        name = "settings";
        crateName = "settings";
        version = "1";
      };
      tests.separateRuns = true;
      override = {
        inherit test;
        env.COMPILE_VALUE = value;
      };
      edition = "2021";
    };
  base = build {} "one";
  changed = settings: let
    run = build settings "one";
  in
    run.drvPath != base.drvPath && run.programs.drvPath == base.programs.drvPath;
  tools = {
    runTools = ["cargo" "rustc" "cc"];
    runEnv.RUN_VALUE = "yes";
  };
  gate = metadata: script:
    pkgs.runCommand "separate-settings" metadata (lib.optionalString pkgs.stdenv.isLinux script + "\ntouch $out");
in {
  "core:separate-tools" = gate {passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-106"];} ''
    test -s ${build tools "one"}/test-summary.txt
  '';
  "core:separate-identity" = gate {passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-107"];} ''
    test "${lib.boolToString (lib.all changed [{timeoutSeconds = 2;} {parallelIntegrationTests = false;} {runEnv.RUN_VALUE = "yes";}] && (build {} "two").programs.drvPath != base.programs.drvPath)}" = true
  '';
}
