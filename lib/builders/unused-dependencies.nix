# Compiler-backed unused dependency check for one workspace member. Every
# Cargo target is compiled to metadata with rustc's `unused_crate_dependencies`
# lint, and a declaration passes when at least one target that can see it
# uses it:
#   * normal dependencies: library and binary targets built without `--test`,
#   * dev-dependencies: library and binary unit tests, integration tests,
#     examples, and benchmarks,
#   * build-dependencies: the build script.
{
  pkgs,
  lib,
  tools ? import ./build-tools.nix {inherit pkgs;},
  rustc ? pkgs.rustc,
  stdenv ? pkgs.stdenv,
  mold ? pkgs.mold,
  lld ? pkgs.lld,
  defaultLinker ? null,
}: {
  pkg,
  src,
  # The member's own library, which binaries and test targets link against.
  crateDrv ? null,
  dependencies ? [],
  dependencyBindings ? null,
  buildScriptBindings ? null,
  buildScriptDependencies ? [],
  # `{ kind, name, path, harness }` records from `workspace/cargo-targets.nix`.
  targets ? [],
  # `{ kind, externName }` for every selected normal, dev, and build edge.
  externs ? [],
  # `{ kind, externName, package }` edges that must be used; exceptions are
  # already removed.
  declarations ? [],
  features ? [],
  scriptProfile ? "debug",
  override ? {},
  defaultRustcFlags ? [],
  edition ? null,
}: let
  analyzer = tools.bloomery-unused-analyzer;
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
  linker = (import ./linker.nix {inherit pkgs lib;}).resolve {inherit defaultLinker mold lld;};
  pname = pkg.name;
  version = pkg.version;
  tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
  userEnv = tailwind.env // (override.env or {});
  extraRustcFlags = (override.rustcFlags or []) ++ defaultRustcFlags;
  featureFlags = map (feature: "--cfg=feature=\"${feature}\"") features;
  # `--force-warn` overrides source-level `allow` attributes; the cap keeps
  # `-Dwarnings` and source `deny` attributes from failing the analysis.
  lintFlags = ["--error-format=json" "--force-warn" "unused-crate-dependencies" "--cap-lints=warn"];
  externNames = kind: lib.unique (map (edge: edge.externName) (builtins.filter (edge: edge.kind == kind) externs));
  # One `kind name harness crate-type enabled path` line per target; the path
  # is last so it may contain spaces.
  flag = value:
    if value
    then "1"
    else "0";
  targetLine = target: "${target.kind} ${target.name} ${flag target.harness} ${target.crateType or "bin"} ${flag (target.enabled or true)} ${target.path}\n";
  runsDoctests = lib.any (target: builtins.elem target.kind ["lib" "proc-macro"] && (target.doctest or true)) targets;
  targetLines = lib.concatMapStrings targetLine targets;
  declarationLines = lib.concatMapStrings (edge: "${edge.kind} ${edge.externName} ${edge.package}\n") declarations;
in
  stdenv.mkDerivation (_finalAttrs:
    {
      name = "${pname}-${version}-unused-dependencies";
      inherit pname version src crateDrv;

      nativeBuildInputs = (override.nativeBuildInputs or []) ++ [rustc pkgs.stdenv.cc pkgs.zstd] ++ lib.optional (linker.package != null) linker.package ++ tailwind.nativeBuildInputs;
      buildInputs = override.buildInputs or [];
      passthru.buildScript = script.drv;
      inherit dependencies buildScriptDependencies;

      RUSTC = "${rustc}/bin/rustc";
      BUILD_RUSTC = "${
        if stdenv.buildPlatform.system == stdenv.hostPlatform.system
        then rustc
        else pkgs.buildPackages.rustc
      }/bin/rustc";
      PKG_NAME = pname;
      PKG_VERSION = version;
      CARGO_PKG_NAME = pname;
      CARGO_PKG_VERSION = version;
      TARGETS = targetLines;
      DOCTESTS = flag runsDoctests;
      DECLARATIONS = declarationLines;
      NORMAL_EXTERNS = lib.concatStringsSep " " (externNames "normal");
      DEV_EXTERNS = lib.concatStringsSep " " (externNames "dev");

      unpackPhase = ''
        runHook preUnpack
        mkdir -p src
        if [ -f "$src" ]; then
          tar -xzf "$src" --strip-components=1 -C src
        else
          cp -r "$src"/. ./src/
          chmod -R u+w src
        fi
        cd src
        runHook postUnpack
      '';

      configurePhase = ''
        runHook preConfigure

        export CARGO_MANIFEST_DIR="$PWD"
        ${import ./library-metadata.nix {inherit lib;} {
          inherit pkg src edition;
        }}

        ${import ./dependencies.nix {inherit lib tools;} {inherit dependencyBindings buildScriptBindings;}}
        STAGED_EXTERN_FLAGS=()
        STAGED_LINK_FLAGS=()
        resolve_deps STAGED_EXTERN_FLAGS STAGED_LINK_FLAGS _deps meta $dependencies
        SELF_EXTERN_FLAGS=()
        if [ -n "''${crateDrv:-}" ]; then
          resolve_deps SELF_EXTERN_FLAGS STAGED_LINK_FLAGS _deps meta $crateDrv
        fi
        BUILD_SCRIPT_EXTERN_FLAGS=()
        BUILD_SCRIPT_DEP_LINK_FLAGS=()
        resolve_deps BUILD_SCRIPT_EXTERN_FLAGS BUILD_SCRIPT_DEP_LINK_FLAGS _deps_bs link $buildScriptDependencies

        # Production targets see normal dependencies; test targets also see
        # dev-dependencies.
        select_externs() {
          local -n selected="$1"
          shift
          local index alias
          selected=()
          for ((index = 0; index < ''${#STAGED_EXTERN_FLAGS[@]}; index += 2)); do
            alias="''${STAGED_EXTERN_FLAGS[index + 1]%%=*}"
            if [[ " $* " == *" $alias "* ]]; then
              selected+=("--extern" "''${STAGED_EXTERN_FLAGS[index + 1]}")
            fi
          done
        }
        PRODUCTION_EXTERN_FLAGS=()
        TEST_EXTERN_FLAGS=()
        select_externs PRODUCTION_EXTERN_FLAGS $NORMAL_EXTERNS
        select_externs TEST_EXTERN_FLAGS $NORMAL_EXTERNS $DEV_EXTERNS

        runHook postConfigure
      '';

      buildPhase = ''
        runHook preBuild

        ANALYSIS=()
        UNIT=0
        mkdir -p _unused

        sources=()
        # Queue one unit with the lint and record every extern of `kind`
        # (normal, dev, or build) that it uses.
        analyze() {
          local label="$1" kind="$2" names="$3"
          shift 3
          local log
          UNIT=$((UNIT + 1))
          log="_unused/$UNIT.json"
          mkdir -p "_unused/$UNIT"
          echo "Analyzing $label..."
          # The script itself compiles without the OUT_DIR exported by consume.
          if [[ "$kind" == build && ! -v OUT_DIR ]]; then
            set -- env -u OUT_DIR "$@"
          fi
          sources+=("$path")
          printf '%s\0' "$label" "$CARGO_CRATE_NAME" "''${CARGO_BIN_NAME:-}" "$@" > "_unused/$UNIT.args"
          ANALYSIS+=(unit "$kind" "$log" "$names")
        }

        skipped() {
          ANALYSIS+=(skipped "$1" "$2" "$3")
        }

        while read -r kind name harness crate_type enabled path; do
          if [ "$kind" != build ]; then continue; fi
          if [ "$enabled" = 0 ] || [ ! -f "$path" ]; then
            skipped "$kind" "$path" "$enabled"
            continue
          fi
          BUILD_SCRIPT_NAMES=""
          for ((index = 0; index < ''${#BUILD_SCRIPT_EXTERN_FLAGS[@]}; index += 2)); do
            BUILD_SCRIPT_NAMES+=" ''${BUILD_SCRIPT_EXTERN_FLAGS[index + 1]%%=*}"
          done
          CARGO_CRATE_NAME=build_script_build analyze "build script $path" build "$BUILD_SCRIPT_NAMES" \
            $BUILD_RUSTC "$path" \
            ${lib.escapeShellArgs compilerFlags.buildScript} \
            --crate-name build_script_build --crate-type bin $EDITION_FLAG \
            -L dependency=_deps_bs "''${BUILD_SCRIPT_EXTERN_FLAGS[@]}" \
            ${lib.escapeShellArgs (linker.flags ++ featureFlags)} --emit=metadata
        done <<< "$TARGETS"

        ${script.consume "metadata"}
        COMMON_FLAGS=(
          $EDITION_FLAG --emit=metadata -L dependency=_deps
          "''${BUILD_SCRIPT_FLAGS[@]}"
          ${lib.escapeShellArgs (featureFlags ++ extraRustcFlags ++ compilerFlags.target)}
        )
        while read -r kind name harness crate_type enabled path; do
          if [ -z "$kind" ] || [ "$kind" = build ]; then continue; fi
          if [ "$enabled" = 0 ] || [ ! -f "$path" ]; then
            skipped "$kind" "$path" "$enabled"
            continue
          fi
          case "$kind" in
            lib | proc-macro)
              CRATE_FLAGS=(--crate-name "$name" --crate-type rlib)
              if [ "$kind" = proc-macro ]; then
                CRATE_FLAGS=(--crate-name "$name" --crate-type proc-macro --extern proc_macro)
              fi
              CARGO_CRATE_NAME="$name" analyze "library $path" normal "$NORMAL_EXTERNS" \
                ${script.environment}$RUSTC "$path" "''${CRATE_FLAGS[@]}" "''${PRODUCTION_EXTERN_FLAGS[@]}" "''${COMMON_FLAGS[@]}"
              CARGO_CRATE_NAME="$name" analyze "library unit tests $path" dev "$DEV_EXTERNS" \
                ${script.environment}$RUSTC --test "$path" "''${CRATE_FLAGS[@]}" "''${TEST_EXTERN_FLAGS[@]}" "''${COMMON_FLAGS[@]}"
              ;;
            bin)
              CARGO_CRATE_NAME="$name" CARGO_BIN_NAME="$name" analyze "binary $path" normal "$NORMAL_EXTERNS" \
                ${script.environment}$RUSTC "$path" --crate-name "$name" --crate-type bin \
                "''${PRODUCTION_EXTERN_FLAGS[@]}" "''${SELF_EXTERN_FLAGS[@]}" "''${COMMON_FLAGS[@]}"
              CARGO_CRATE_NAME="$name" CARGO_BIN_NAME="$name" analyze "binary unit tests $path" dev "$DEV_EXTERNS" \
                ${script.environment}$RUSTC --test "$path" --crate-name "$name" \
                "''${TEST_EXTERN_FLAGS[@]}" "''${SELF_EXTERN_FLAGS[@]}" "''${COMMON_FLAGS[@]}"
              ;;
            test | bench | example)
              MODE_FLAGS=(--test)
              if [ "$kind" = example ] && [ "$crate_type" = lib ]; then
                MODE_FLAGS=(--crate-type rlib)
              elif [ "$kind" = example ] || [ "$harness" = 0 ]; then
                MODE_FLAGS=(--crate-type bin)
              fi
              CARGO_CRATE_NAME="$name" analyze "$kind $path" dev "$DEV_EXTERNS" \
                ${script.environment}$RUSTC "''${MODE_FLAGS[@]}" "$path" --crate-name "$name" \
                "''${TEST_EXTERN_FLAGS[@]}" "''${SELF_EXTERN_FLAGS[@]}" "''${COMMON_FLAGS[@]}"
              ;;
          esac
        done <<< "$TARGETS"

        compile_unit() {
          set -eu
          mapfile -d "" -t args < "_unused/$0.args"
          export CARGO_CRATE_NAME="''${args[1]}"
          if [[ -n "''${args[2]}" ]]; then export CARGO_BIN_NAME="''${args[2]}"; fi
          set -- "''${args[@]:3}" --out-dir "_unused/$0"
          if ! "$@" ${lib.escapeShellArgs lintFlags} 2> "_unused/$0.json"; then
            echo "Could not compile ''${args[0]} of $PKG_NAME:" >&2
            "$@" --cap-lints=warn >&2
            exit 1
          fi
        }
        ${tools.analysisPool}/bin/analysis-pool ${tools.analysisPool}/slots \
          "$(declare -f compile_unit); compile_unit" "''${sources[@]}"
        ${analyzer}/bin/bloomery-unused-analyzer "''${ANALYSIS[@]}"

        runHook postBuild
      '';

      installPhase = ''
        runHook preInstall
        mkdir -p $out
        echo "every checked dependency of $PKG_NAME is used" > $out/unused-dependencies.txt
        if [ -f _unused/notes.txt ]; then cat _unused/notes.txt >> $out/unused-dependencies.txt; fi
        runHook postInstall
      '';
    }
    // userEnv)
