{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders {inherit pkgs lib;};
  crate = name: body: {
    pkg = {
      inherit name;
      crateName = lib.replaceStrings ["-"] ["_"] name;
      version = "1.2.3";
      isWorkspace = true;
    };
    edition = "2021";
    features = [];
    dependencies = [];
    buildScriptDependencies = [];
    defaultRustcFlags = [];
    src = pkgs.runCommand "${name}-source" {} ''
      mkdir -p "$out/src"
      printf '[package]\nname = "${name}"\nversion = "1.2.3"\n' > "$out/Cargo.toml"
      printf '${body}' > "$out/src/lib.rs"
    '';
  };
  # A crate whose type check is covered by clippy has no `:check` derivation,
  # so its compile error must come out of clippy, by crate name.
  planted = (builders.clippyCrateWith {}) (crate "planted-crate" "pub fn answer() -> u32 {\\n    \"forty-two\"\\n}\\n");
  # `cfg(clippy)` is set by clippy-driver only: clippy passes this crate that
  # plain rustc rejects, which is why a crate that mentions the cfg keeps its
  # separate type check.
  hidden = crate "hidden-error" "#[cfg(not(clippy))]\\npub fn bad() -> u32 {\\n    \"x\"\\n}\\n";
  hiddenClippy = (builders.clippyCrateWith {}) hidden;
  hiddenCheck = (builders.checkCrateWith {}) hidden;
  plantedLog = "${pkgs.testers.testBuildFailure planted}/testBuildFailure.log";
  hiddenLog = "${pkgs.testers.testBuildFailure hiddenCheck}/testBuildFailure.log";
in
  pkgs.runCommand "clippy-reports-compile-errors" {
    passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-048"];
    drvName = planted.name;
    inherit hiddenClippy;
  } ''
    grep -q 'error\[E0308\]: mismatched types' ${plantedLog}
    grep -q 'planted_crate' ${plantedLog}
    case "$drvName" in *planted-crate*clippy*) ;; *) echo "derivation name does not name the crate: $drvName"; exit 1;; esac
    grep -q 'error\[E0308\]: mismatched types' ${hiddenLog}
    mkdir "$out"
  ''
