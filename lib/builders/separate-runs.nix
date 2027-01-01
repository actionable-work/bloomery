{
  pkgs,
  lib,
  stdenv,
  tools,
  rustc,
  runTools,
  runEnv,
  checkTools,
  override,
  userEnv,
  script,
  singleProgram,
  timeoutSeconds,
  mode,
  pkg,
  src,
  edition,
  isProcMacro,
  attrs,
}: let
  # Leave the ordinary runner's source and derivation identity untouched.
  runner = base:
    base.overrideAttrs (old: {
      postUnpack =
        (old.postUnpack or "")
        + ''
          substituteInPlace src/main.rs --replace-fail 'fn main()' 'fn ordinary()'
          echo 'pub(crate) mod separate;' >> src/single/mod.rs
          cp ${./separate.rs} src/single/separate.rs
          echo 'fn main() -> io::Result<ExitCode> { single::separate::main() }' >> src/main.rs
        '';
    });
  plain = runner tools.bloomery-test-runner;
  original = attrs {programsRunner = plain;};
  requested = tool: builtins.elem tool runTools;
  programs = stdenv.mkDerivation (builtins.removeAttrs original ["BLOOMERY_SCHEDULE" "preCheck" "postCheck" "preInstall" "postInstall" "passthru"]
    // {
      name = "${original.name}-bloomery-test-programs";
      # Both compiler invocations end in -o NAME. Link into the output directly
      # because the sandbox build directory can be on a different filesystem.
      RUSTC = pkgs.writeShellScript "test-output" ''
        set -eu
        target=''${!#}
        mkdir -p "$out/bin"
        ${original.RUSTC} "''${@:1:$#-1}" "$out/bin/$target"
        ln -s "$out/bin/$target" "$target"
      '';
      NIX_NO_SELF_RPATH = "1";
      dontFixup = true;
      installPhase = ":";
    });
  manifest = "${programs}/tests.json";
in
  pkgs.stdenvNoCC.mkDerivation (final: let
    executable =
      if final ? BLOOMERY_SCHEDULE
      then runner tools.seededRunner
      else plain;
  in
    {
      inherit (original) name pname version src CRATE_NAME CARGO_CRATE_NAME PKG_NAME CARGO_PKG_NAME CARGO_PKG_VERSION PKG_VERSION unpackPhase installPhase;
      nativeBuildInputs =
        (override.nativeBuildInputs or [])
        ++ lib.optional (requested "cargo") pkgs.cargo
        ++ lib.optional (requested "rustc") rustc
        ++ lib.optional (requested "cc") stdenv.cc;
      buildInputs = override.buildInputs or [];
      phases = ["unpackPhase" "checkPhase" "installPhase"];
      doCheck = true;
      passthru = {
        inherit programs;
        testRunner = executable;
        testManifest = manifest;
        bloomeryCutoff.inputs = [programs];
        buildScript = script.drv;
        replay = args: final.finalPackage.overrideAttrs args;
        hunt = seed: final.finalPackage.overrideAttrs {BLOOMERY_SCHEDULE = "hunt:${toString seed}";};
      };
      checkPhase = ''
        if [ -f ${programs}/skipped ]; then
          mkdir -p "$out"
          cp ${programs}/skipped "$out/"
          exit 0
        fi
        export CARGO_MANIFEST_DIR="$PWD"
        ${import ./library-metadata.nix {inherit lib;} {inherit pkg src edition isProcMacro;}}
        ${script.consume "tests"}
        for program in ${programs}/bin/*; do
          if [ -f "$program" ]; then ln -s "$program" .; fi
        done
        runHook preCheck
        ${checkTools}tests=()
        for file in tests/*.rs tests/*/main.rs; do
          if [ -f "$file" ]; then tests+=("$file"); fi
        done
        ${lib.optionalString (singleProgram.flag == "") singleProgram.notice}BLOOMERY_TEST_MANIFEST=${manifest} ${script.environment}${executable}/bin/bloomery-test-runner \
          ${toString timeoutSeconds} ${mode}${singleProgram.flag} "''${tests[@]}" --
        runHook postCheck
      '';
    }
    // lib.optionalAttrs (requested "rustc") {inherit (original) RUSTC;}
    // userEnv // runEnv // lib.optionalAttrs (original ? BLOOMERY_SCHEDULE) {inherit (original) BLOOMERY_SCHEDULE;})
