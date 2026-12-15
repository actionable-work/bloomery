{
  pkgs,
  tools ? import ./build-tools.nix {inherit pkgs;},
  lib,
  rustc ? pkgs.rustc,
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
  defaultRustcFlags ? [],
  scriptProfile ? "debug",
  override ? {},
  defaultRustdocFlags ? ["-Dwarnings"],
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
    rustFlags = (override.rustcFlags or []) ++ defaultRustcFlags;
  };
  compilerFlags = import ./compiler-flags.nix {inherit pkgs lib stdenv;};
  linker = (import ./linker.nix {inherit pkgs lib;}).resolve {inherit defaultLinker mold lld;};
  pname = pkg.name;
  version = pkg.version;
  crateName = pkg.crateName;

  nativeBuildInputs = (override.nativeBuildInputs or []) ++ [rustc pkgs.stdenv.cc pkgs.zstd] ++ lib.optional (linker.package != null) linker.package ++ tailwind.nativeBuildInputs;
  buildInputs = override.buildInputs or [];
  extraRustdocFlags = (override.rustdocFlags or []) ++ defaultRustdocFlags;
  tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
  userEnv = tailwind.env // (override.env or {});
in
  stdenv.mkDerivation (_finalAttrs:
    {
      name = "${pname}-${version}-doc";
      inherit pname version src;

      nativeBuildInputs = nativeBuildInputs;
      buildInputs = buildInputs;
      passthru.buildScript = script.drv;
      inherit dependencies buildScriptDependencies;
      SPLIT_BUILD_SCRIPT_DEPS =
        if splitBuildScriptDeps
        then "1"
        else "0";

      RUSTDOC = "${rustc}/bin/rustdoc";
      RUSTC = "${rustc}/bin/rustc";
      BUILD_RUSTC = "${
        if stdenv.buildPlatform.system == stdenv.hostPlatform.system
        then rustc
        else pkgs.buildPackages.rustc
      }/bin/rustc";
      CRATE_NAME = crateName;
      PKG_NAME = pname;
      CARGO_PKG_NAME = pkg.name;
      CARGO_PKG_VERSION = version;
      PKG_VERSION = version;
      CARGO_CRATE_NAME = crateName;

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
        CRATE_TYPE="lib"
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
          echo "No documentable entrypoint found for $PKG_NAME"
          mkdir -p $out/share/doc
          echo "No entrypoint" > $out/share/doc/README.txt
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

        ${script.consume "rustdoc"}

        mkdir -p $out/share/doc
        echo "Generating documentation for $CRATE_NAME..."
        ${script.environment}$RUSTDOC "$ENTRY" \
          --crate-name "$CRATE_NAME" \
          --crate-type "$CRATE_TYPE" \
          "''${PROC_MACRO_FLAGS[@]}" \
          $EDITION_FLAG \
          -L dependency=_deps \
          "''${EXTERN_FLAGS[@]}" \
          "''${BUILD_SCRIPT_FLAGS[@]}" \
          ${lib.escapeShellArgs (script.featureFlags ++ extraRustdocFlags ++ compilerFlags.target)} \
          -o $out/share/doc

        runHook postBuild
      '';

      installPhase = ''
            runHook preInstall
            echo "doc generated for $PKG_NAME" > $out/doc-summary.txt

            # Create root index.html redirecting to the crate's rustdoc page (standard cargo doc behavior)
            cat > "$out/share/doc/index.html" << EOF
        <!DOCTYPE html>
        <html lang="en">
        <head>
          <meta charset="utf-8">
          <meta http-equiv="refresh" content="0; url=$CRATE_NAME/index.html">
          <title>Redirecting to $CRATE_NAME documentation</title>
        </head>
        <body>
          <p>Redirecting to <a href="$CRATE_NAME/index.html">$CRATE_NAME documentation</a>...</p>
        </body>
        </html>
        EOF

            mkdir -p $out/bin
            cat > "$out/bin/$PKG_NAME-doc" << EOF
        #!${pkgs.stdenv.shell}
        PORT="''${PORT:-8080}"
        DOC_DIR="$out/share/doc"
        URL="http://localhost:\$PORT/$CRATE_NAME/index.html"
        echo "Serving $PKG_NAME documentation at \$URL"
        echo "Press Ctrl+C to stop."
        if [ -n "\$DISPLAY" ] || [ -n "\$WAYLAND_DISPLAY" ]; then
          if command -v xdg-open >/dev/null 2>&1; then
            (sleep 0.5 && xdg-open "\$URL" >/dev/null 2>&1) &
          fi
        fi
        exec ${pkgs.python3}/bin/python3 -m http.server "\$PORT" --directory "\$DOC_DIR"
        EOF
            chmod +x "$out/bin/$PKG_NAME-doc"

            runHook postInstall
      '';

      meta = {
        mainProgram = "${pname}-doc";
      };
    }
    // userEnv)
