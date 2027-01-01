{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders/default.nix {inherit pkgs lib;};
  fixture = pkgs.runCommand "inherited-output" {} ''
    mkdir -p "$out"/{src,tests}
    cat > "$out/tests/nested.rs" <<'RS'
    #[test]
    fn nested() {
        if std::env::var_os("CHILD").is_none() {
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "nested"]).env("CHILD", "1").status().unwrap().success());
        }
    }
    #[test] fn sibling() { assert!(std::env::var_os("CHILD").is_none()); }
    RS
    cat > "$out/src/lib.rs" <<'RS'
    #[test]
    fn interrupted() {
        assert!(std::process::Command::new("echo").arg("child").status().unwrap().success());
    }
    RS
  '';
  build = soak:
    (builders.testCrateWith {}) {
      inherit soak;
      src = fixture;
      pkg = {
        name = "output";
        crateName = "output";
        version = "1";
      };
      override.test = {
        separateRuns = true;
        singleProgram = true;
      };
      override.env.RUST_TEST_THREADS = "1";
      edition = "2021";
    };
  normal = build 0;
  unit = run: run.replay {BLOOMERY_REPLAY = "unit:output";};
  gate = run:
    pkgs.runCommand "separate-output" {
      passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-105"];
    } (
      if pkgs.stdenv.isLinux
      then "test -s ${run}/test-summary.txt && touch $out"
      else "touch $out"
    );
in {
  "core:separate-nested" = gate (normal.replay {BLOOMERY_REPLAY = "integration:nested";});
  "core:separate-child" = gate (unit normal);
  "core:separate-hunt" = gate (unit (normal.hunt 1));
  "core:separate-soak" = gate (unit (build 1));
}
