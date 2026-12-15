{
  pkgs,
  tools ? import ./build-tools.nix {inherit pkgs;},
  lib,
  rustc ? pkgs.rustc,
  clippy ? pkgs.clippy,
  stdenv ? pkgs.stdenv,
  mold ? pkgs.mold,
  lld ? pkgs.lld,
  defaultLinker ? null,
}: {
  pkg,
  src,
  dependencies ? [],
  dependencyBindings ? null,
  buildScriptBindings ? dependencyBindings,
  features ? [],
  scriptProfile ? "debug",
  override ? {},
  defaultRustcFlags ? [],
  denyWarnings ? true,
  edition ? null,
  isProcMacro ? null,
  buildScriptDependencies ? dependencies,
  splitBuildScriptDeps ? false,
}: let
  script = import ./build-script.nix {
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
  crateName = pkg.crateName;

  nativeBuildInputs = (override.nativeBuildInputs or []) ++ [rustc clippy pkgs.stdenv.cc pkgs.zstd] ++ lib.optional (linker.package != null) linker.package ++ tailwind.nativeBuildInputs;
  buildInputs = override.buildInputs or [];
  extraRustcFlags = (override.rustcFlags or []) ++ defaultRustcFlags;
  tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
  userEnv = tailwind.env // (override.env or {});

  warningFlags = lib.optional denyWarnings "-Dwarnings";
in
  stdenv.mkDerivation (_finalAttrs:
    {
      name = "${pname}-${version}-clippy";
      inherit pname version src;

      nativeBuildInputs = nativeBuildInputs;
      buildInputs = buildInputs;
      passthru.buildScript = script.drv;
      inherit dependencies buildScriptDependencies;
      SPLIT_BUILD_SCRIPT_DEPS =
        if splitBuildScriptDeps
        then "1"
        else "0";

      CLIPPY_DRIVER = "${clippy}/bin/clippy-driver";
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
        ${pkg.metadata.installManifest or ""}runHook postUnpack
      '';

      configurePhase = ''
        runHook preConfigure

        export CARGO_MANIFEST_DIR="$PWD"
        ${import ./library-metadata.nix {inherit lib;} {inherit pkg src edition isProcMacro;}}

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

        if [ -z "$ENTRY" ]; then
          echo "No clippy entrypoint found for $PKG_NAME"
          mkdir -p $out
          echo "skipped" > $out/skipped
          exit 0
        fi

        ${import ./dependencies.nix {inherit lib tools;} {inherit dependencyBindings;}}
        EXTERN_FLAGS=()
        EXTRA_LINK_FLAGS=()
        resolve_deps EXTERN_FLAGS EXTRA_LINK_FLAGS _deps meta $dependencies

        runHook postConfigure
      '';

      buildPhase = ''
        runHook preBuild

        SCRIPT_KIND=lib
        if [ "$CRATE_TYPE" = bin ]; then SCRIPT_KIND=bins; fi
        ${script.consume "$SCRIPT_KIND"}

        echo "Running clippy-driver on $CRATE_NAME..."
        mkdir -p _clippy_out
        ${script.environment}$CLIPPY_DRIVER "$ENTRY" \
          --crate-name "$CRATE_NAME" \
          --crate-type "$CRATE_TYPE" \
          "''${PROC_MACRO_FLAGS[@]}" \
          --emit=metadata \
          --out-dir _clippy_out \
          $EDITION_FLAG \
          -L dependency=_deps \
          "''${EXTERN_FLAGS[@]}" \
          "''${BUILD_SCRIPT_FLAGS[@]}" \
          "''${EXTRA_LINK_FLAGS[@]}" \
          ${lib.escapeShellArgs (script.featureFlags ++ extraRustcFlags ++ compilerFlags.target)} \
          ${lib.escapeShellArgs warningFlags}

        runHook postBuild
      '';

      installPhase = ''
        runHook preInstall
        mkdir -p $out
        echo "clippy passed for $PKG_NAME" > $out/clippy-clean.txt
        runHook postInstall
      '';
    }
    // userEnv)
