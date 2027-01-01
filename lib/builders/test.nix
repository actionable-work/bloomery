{
  pkgs,
  lib,
  tools ? import ./build-tools.nix {inherit pkgs;},
  rustc ? pkgs.rustc,
  stdenv ? pkgs.stdenv,
  mold ? pkgs.mold,
  lld ? pkgs.lld,
  useMold ? null,
  useLld ? null,
  defaultLinker ? (
    if useLld != null
    then
      (
        if useLld
        then "lld"
        else null
      )
    else if useMold != null
    then
      (
        if useMold
        then "mold"
        else null
      )
    else if stdenv.hostPlatform.isLinux
    then "lld"
    else null
  ),
}: {
  pkg,
  src,
  crateDrv ? null,
  dependencies ? [],
  dependencyBindings ? null,
  buildScriptBindings ? dependencyBindings,
  buildScriptDependencies ? (
    if buildScriptBindings == null
    then dependencies
    else map (binding: binding.dependency) buildScriptBindings
  ),
  features ? [],
  scriptProfile ? "debug",
  override ? {},
  soak ? 0,
  tests ? {},
  evalSrc ? src,
  defaultRustcFlags ? [],
  edition ? null,
  isProcMacro ? null,
}: let
  script = import ./build-script.nix {
    fullManifest = true;
    inherit
      pkgs
      lib
      tools
      rustc
      stdenv
      mold
      lld
      defaultLinker
      pkg
      src
      edition
      dependencies
      buildScriptDependencies
      buildScriptBindings
      override
      features
      scriptProfile
      ;
    rustFlags = extraRustcFlags;
  };
  compilerFlags = import ./compiler-flags.nix {inherit pkgs lib stdenv;};
  pname = pkg.name;
  version = pkg.version;
  crateName = pkg.crateName;

  linkerPackage =
    if defaultLinker == "mold"
    then mold
    else if defaultLinker == "lld"
    then lld
    else null;
  linkerFlags =
    if defaultLinker != null
    then ["-Clink-arg=-fuse-ld=${defaultLinker}"]
    else [];
  runTools = override.test.runTools or [];
  runEnv = override.test.runEnv or {};
  checkTools =
    lib.concatMapStrings (tool: ''
      command -v ${lib.escapeShellArg tool} >/dev/null || {
        echo "bloomery: missing required test.runTools command" ${lib.escapeShellArg tool} >&2
        exit 1
      }
    '')
    runTools;
  nativeBuildInputs = buildingPrograms:
    (override.nativeBuildInputs or [])
    ++ [rustc pkgs.stdenv.cc pkgs.zstd]
    ++ lib.optional (!buildingPrograms && builtins.elem "cargo" runTools) pkgs.cargo
    ++ lib.optional (linkerPackage != null) linkerPackage ++ tailwind.nativeBuildInputs;
  buildInputs = override.buildInputs or [];
  extraRustcFlags = (override.rustcFlags or []) ++ defaultRustcFlags ++ linkerFlags;
  tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
  userEnv = tailwind.env // (override.env or {});
  parallel = let
    value = override.test.parallelIntegrationTests or null;
  in
    if value == null
    then true
    else if builtins.isBool value
    then value
    else throw "bloomery: ${pname} test.parallelIntegrationTests must be a boolean";
  singleProgram = import ./single-program.nix {inherit lib;} {
    inherit pname tests;
    src = evalSrc;
    member = override.test.singleProgram or null;
  };
  mode =
    if parallel
    then "parallel"
    else "serial";
  timeout = override.test.timeoutSeconds or null;
  timeoutSeconds =
    if timeout == null
    then 900
    else if builtins.isInt timeout && timeout > 0
    then timeout
    else throw "bloomery: ${pname} test.timeoutSeconds must be a positive integer";
  separateRuns = let
    member = override.test.separateRuns or null;
  in
    if member == null
    then tests.separateRuns or false
    else member;
  # External wrappers depend on the original compile hooks and _test_* files.
  mkTest = attrs:
    (
      if separateRuns && stdenv.hostPlatform.isLinux && !(builtins.elem (userEnv.__noChroot or false) [true "1" "true"])
      then
        import ./separate-runs.nix {
          inherit pkgs lib stdenv tools rustc runEnv runTools checkTools override userEnv script singleProgram timeoutSeconds mode pkg src edition isProcMacro;
          attrs = attrs singleProgram.flag true;
        }
      else stdenv.mkDerivation (attrs singleProgram.flag false)
    )
    // {
      overrideAttrs = (stdenv.mkDerivation (attrs "" false)).overrideAttrs;
    };
in
  mkTest (flag: buildingPrograms: finalAttrs: let
    # Only --list runs while building programs.
    settings =
      if buildingPrograms
      then "900 parallel"
      else "${toString timeoutSeconds} ${mode}";
    runner =
      if buildingPrograms
      then finalAttrs.programsRunner
      else if finalAttrs ? BLOOMERY_SCHEDULE
      then tools.seededRunner
      else tools.bloomery-test-runner;
  in
    {
      passthru.replay = attrs: finalAttrs.finalPackage.overrideAttrs attrs;
      passthru.hunt = seed: finalAttrs.finalPackage.overrideAttrs {BLOOMERY_SCHEDULE = "hunt:${toString seed}";};
      name = "${pname}-${version}-test";
      inherit pname version src crateDrv;

      nativeBuildInputs = nativeBuildInputs buildingPrograms;
      buildInputs = buildInputs;
      passthru.buildScript = script.drv;
      inherit dependencies buildScriptDependencies;

      RUSTC = "${rustc}/bin/rustc";
      BUILD_RUSTC = "${
        if stdenv.buildPlatform.system == stdenv.hostPlatform.system
        then rustc
        else pkgs.buildPackages.rustc
      }/bin/rustc";
      CRATE_NAME = crateName;
      CARGO_CRATE_NAME = crateName;
      PKG_NAME = pname;
      CARGO_PKG_NAME = pkg.name;
      CARGO_PKG_VERSION = version;
      PKG_VERSION = version;

      doCheck = true;

      unpackPhase = ''
        runHook preUnpack
        mkdir -p src
        if [ -f "$src" ]; then
          tar -xzf "$src" --strip-components=1 -C src
          cd src
        else
          cp -r "$src"/* ./src/ 2>/dev/null || cp -r "$src"/. ./src/
          cd src
          chmod -R u+w .
        fi
        runHook postUnpack
      '';

      configurePhase = ''
        runHook preConfigure

        export CARGO_MANIFEST_DIR="$PWD"
        ${import ./library-metadata.nix {inherit lib;} {
          inherit pkg src edition isProcMacro;
        }}

        ENTRY=""
        CRATE_TYPE="rlib"
        if [ -f "$LIB_PATH" ]; then
          ENTRY="$LIB_PATH"
        elif [ -f src/main.rs ]; then
          ENTRY="src/main.rs"
          CRATE_TYPE="bin"
        elif [ -f main.rs ]; then
          ENTRY="main.rs"
          CRATE_TYPE="bin"
        fi
        PROC_MACRO_FLAGS=()
        if [ "$IS_PROC_MACRO" = "1" ]; then
          CRATE_TYPE="proc-macro"
          PROC_MACRO_FLAGS+=("--extern" "proc_macro")
        fi

        if [ -z "$ENTRY" ] && [ ! -d tests ]; then
          echo "No testable entrypoint or integration tests found for $PKG_NAME"
          mkdir -p $out
          echo "skipped" > $out/skipped
          exit 0
        fi

        ${import ./dependencies.nix {inherit lib tools;} {inherit dependencyBindings;}}
        EXTERN_FLAGS=()
        EXTRA_LINK_FLAGS=()
        resolve_deps EXTERN_FLAGS EXTRA_LINK_FLAGS _deps link $dependencies $crateDrv

        runHook postConfigure
      '';

      buildPhase = ''
        runHook preBuild

        ${script.consume "tests"}

        if [ -n "$ENTRY" ]; then
          echo "Compiling test binary for $CRATE_NAME..."
          ${script.environment}$RUSTC --test "$ENTRY" \
            --crate-name "$CRATE_NAME" \
            --crate-type "$CRATE_TYPE" \
            "''${PROC_MACRO_FLAGS[@]}" \
            $EDITION_FLAG \
            -L dependency=_deps \
            "''${EXTERN_FLAGS[@]}" \
            "''${BUILD_SCRIPT_FLAGS[@]}" \
            "''${EXTRA_LINK_FLAGS[@]}" \
            ${lib.escapeShellArgs (script.featureFlags ++ extraRustcFlags ++ compilerFlags.target)} \
            -o _unit_test_runner
        fi

        runHook postBuild
      '';

      checkPhase = ''
        runHook preCheck

        ${lib.optionalString (!buildingPrograms) checkTools}tests=()
        for file in tests/*.rs tests/*/main.rs; do
          if [ -f "$file" ]; then tests+=("$file"); fi
        done
        ${lib.optionalString (flag == "") singleProgram.notice}${script.environment}${runner}/bin/bloomery-test-runner \
          ${settings}${flag} \
          "''${tests[@]}" -- "$EDITION_FLAG" -L dependency=_deps \
          "''${EXTERN_FLAGS[@]}" "''${BUILD_SCRIPT_FLAGS[@]}" "''${EXTRA_LINK_FLAGS[@]}" \
          ${lib.escapeShellArgs (script.featureFlags ++ extraRustcFlags ++ compilerFlags.target)}

        runHook postCheck
      '';

      installPhase = ''
        runHook preInstall
        mkdir -p $out
        echo "tests passed for $PKG_NAME" > $out/test-summary.txt
        runHook postInstall
      '';
    }
    // userEnv
    // lib.optionalAttrs (!buildingPrograms) runEnv
    // lib.optionalAttrs (soak > 0) {BLOOMERY_SCHEDULE = "soak:${toString soak}";})
