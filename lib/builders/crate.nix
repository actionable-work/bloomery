{
  pkgs,
  tools ? import ./build-tools.nix {inherit pkgs;},
  lib,
  topcoat ? import ./topcoat-tool.nix {inherit pkgs;},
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
  dependencies ? [],
  dependencyBindings ? null,
  buildScriptBindings ? dependencyBindings,
  scriptProfile ? "release",
  override ? {},
  features ? [],
  defaultRustcFlags ? ["-Copt-level=3"],
  isProcMacro ? null,
  edition ? null,
  variantName ? null,
  buildScriptDependencies ? dependencies,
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
  tailwindSupport = import ./tailwind.nix {inherit pkgs lib;};
  tailwind = tailwindSupport.forBuildScript buildScriptDependencies;
  hasTopcoatAssets = pkg.name == "topcoat-asset" || lib.any (dep: dep.bloomeryHasTopcoatAssets or false) dependencies;
  sourceDir =
    if hasTopcoatAssets
    then topcoat.sourceDirectory pkg src
    else "src";
  pname = pkg.name;
  version = pkg.version;
  crateName = pkg.crateName;

  linkerPackage =
    if defaultLinker == "mold"
    then mold
    else if defaultLinker == "lld"
    then lld
    else null;

  nativeBuildInputs = (override.nativeBuildInputs or []) ++ [rustc pkgs.stdenv.cc pkgs.zstd] ++ lib.optional (linkerPackage != null) linkerPackage ++ tailwind.nativeBuildInputs;
  buildInputs = override.buildInputs or [];
  featureList =
    if override ? features && override.features != null
    then override.features
    else features;

  disambiguator = builtins.substring 0 16 (
    builtins.hashString "sha256" "${pkg.id or "${pname}-${version}"}-${builtins.concatStringsSep "," (lib.sort (a: b: a < b) featureList)}"
  );

  extraRustcFlags =
    (override.rustcFlags or [])
    ++ defaultRustcFlags
    ++ [
      "-Cextra-filename=-${disambiguator}"
      "-Cmetadata=${disambiguator}"
    ]
    ++ lib.optional (!pkg.isWorkspace) "--cap-lints=allow";
  userEnv = tailwind.env // (override.env or {});
in
  stdenv.mkDerivation (_finalAttrs:
    {
      name = "rust-crate-${pname}-${version}${lib.optionalString (variantName != null) "-${variantName}"}";
      inherit pname version src;

      nativeBuildInputs = nativeBuildInputs;
      buildInputs = buildInputs;

      # Pass dependencies so nix tracks and provides them in builder
      inherit dependencies buildScriptDependencies;

      # Environment variables
      RUSTC = "${rustc}/bin/rustc";
      BUILD_RUSTC = "${
        if stdenv.buildPlatform.system == stdenv.hostPlatform.system
        then rustc
        else pkgs.buildPackages.rustc
      }/bin/rustc";
      CRATE_NAME = crateName;
      PKG_NAME = pname;
      PKG_VERSION = version;
      CARGO_PKG_NAME = pname;
      CARGO_PKG_VERSION = version;
      CARGO_PKG_VERSION_MAJOR = builtins.elemAt (lib.splitString "." version) 0;
      CARGO_PKG_VERSION_MINOR =
        if builtins.length (lib.splitString "." version) > 1
        then builtins.elemAt (lib.splitString "." version) 1
        else "0";
      CARGO_PKG_VERSION_PATCH =
        if builtins.length (lib.splitString "." version) > 2
        then builtins.head (lib.splitString "-" (builtins.head (lib.splitString "+" (builtins.elemAt (lib.splitString "." version) 2))))
        else "0";
      CARGO_PKG_VERSION_PRE = "";
      CARGO_CRATE_NAME = crateName;

      passthru = {
        inherit pkg crateName dependencyBindings buildScriptBindings;
        bloomeryLinks = script.links;
        bloomeryFeatures = featureList;
        buildScript = script.drv;
        bloomeryHasTopcoatAssets = hasTopcoatAssets;
        bloomeryProvidesTailwind = tailwindSupport.provides {
          inherit pkg dependencies;
          features = featureList;
        };
        bloomeryNeedsTailwind = tailwind.needed;
      };

      unpackPhase = ''
        runHook preUnpack
        mkdir -p ${sourceDir}
        if [ -f "$src" ]; then
          tar -xzf "$src" --strip-components=1 -C ${sourceDir}
          cd ${sourceDir}
        else
          cp -r "$src"/* ./${sourceDir}/ 2>/dev/null || cp -r "$src"/. ./${sourceDir}/
          cd ${sourceDir}
          chmod -R u+w .
        fi
        runHook postUnpack
      '';

      configurePhase = ''
        runHook preConfigure

        export CARGO_MANIFEST_DIR="$PWD"
        ${import ./library-metadata.nix {inherit lib;} {inherit pkg src edition isProcMacro;}}

        CRATE_TYPE="rlib"
        EXTRA_FLAGS=()
        if [ "$IS_PROC_MACRO" = 1 ]; then
          RUSTC="$BUILD_RUSTC"
          CRATE_TYPE="proc-macro"
          EXTRA_FLAGS+=("--extern" "proc_macro")
        fi
        # Proc macros and cdylib or staticlib outputs link; plain rlib
        # compilations only need dependency metadata.
        STAGING_MODE=meta
        if [ "$IS_PROC_MACRO" = "1" ] || [ ''${#EXTRA_CRATE_TYPES[@]} -gt 0 ]; then
          STAGING_MODE=link
          ${lib.optionalString (defaultLinker != null) ''EXTRA_FLAGS+=("-Clink-arg=-fuse-ld=${defaultLinker}")''}
        fi

        ENTRY="$LIB_PATH"
        if [ ! -f "$ENTRY" ]; then
          ${lib.optionalString (!(pkg.isWorkspace or false)) ''
          echo "Missing library $ENTRY for $PKG_NAME. Run 'bloomery sync' to refresh target metadata." >&2
          exit 1
        ''}
          echo "Warning: No library entrypoint found for ${pname}, creating stub"
          mkdir -p src
          echo "pub fn __bloomery_stub() {}" > src/lib.rs
          ENTRY="src/lib.rs"
        fi

        ${import ./dependencies.nix {inherit lib;} {inherit dependencyBindings;}}
        EXTERN_FLAGS=("''${EXTRA_FLAGS[@]}")
        EXTRA_LINK_FLAGS=()
        resolve_deps EXTERN_FLAGS EXTRA_LINK_FLAGS _deps "$STAGING_MODE" $dependencies

        ACTIVE_FEATURES=(${lib.escapeShellArgs featureList})
        FEATURE_FLAGS=()
        for feat in "''${ACTIVE_FEATURES[@]}"; do
          FEATURE_FLAGS+=("--cfg=feature=\"$feat\"")
        done

        runHook postConfigure
      '';

      buildPhase = ''
        runHook preBuild

        SCRIPT_KIND=lib
        if [[ " ''${EXTRA_CRATE_TYPES[*]} " == *" cdylib "* ]]; then SCRIPT_KIND=cdylib; fi
        ${script.consume "$SCRIPT_KIND"}

        # Compile the crate
        # rustc writes to a build-local directory; $out receives only archives.
        RUSTC_OUT="$PWD/_rustc_out"
        mkdir -p "$RUSTC_OUT" $out/nix-support
        echo "Compiling $CRATE_NAME ($CRATE_TYPE)..."

        ${script.environment}$RUSTC "$ENTRY" \
          --crate-name "$CRATE_NAME" \
          --crate-type "$CRATE_TYPE" \
          "''${EXTRA_CRATE_TYPES[@]}" \
          --emit=link,metadata \
          $EDITION_FLAG \
          -L dependency=_deps \
          "''${EXTERN_FLAGS[@]}" \
          "''${BUILD_SCRIPT_FLAGS[@]}" \
          "''${EXTRA_LINK_FLAGS[@]}" \
          ${lib.escapeShellArgs (extraRustcFlags ++ compilerFlags.target)} \
          "''${FEATURE_FLAGS[@]}" \
          --out-dir "$RUSTC_OUT"

        runHook postBuild
      '';

      installPhase = ''
        runHook preInstall

        OUT_LIB=""
        if [ "$IS_PROC_MACRO" = "1" ] || [ "$CRATE_TYPE" = "proc-macro" ]; then
          OUT_LIB=$(ls $RUSTC_OUT/lib$CRATE_NAME*.so $RUSTC_OUT/lib$CRATE_NAME*.dylib 2>/dev/null | head -n 1)
          if [ -z "$OUT_LIB" ]; then
            OUT_LIB=$(ls $RUSTC_OUT/*.so $RUSTC_OUT/*.dylib 2>/dev/null | head -n 1)
          fi
        else
          OUT_LIB=$(ls $RUSTC_OUT/lib$CRATE_NAME*.rlib 2>/dev/null | head -n 1)
          if [ -z "$OUT_LIB" ]; then
            OUT_LIB=$(ls $RUSTC_OUT/*.rlib 2>/dev/null | head -n 1)
          fi
          if [ -z "$OUT_LIB" ]; then
            OUT_LIB=$(ls $RUSTC_OUT/lib$CRATE_NAME*.a $RUSTC_OUT/lib$CRATE_NAME*.so $RUSTC_OUT/lib$CRATE_NAME*.dylib 2>/dev/null | head -n 1)
          fi
        fi
        if [ -z "$OUT_LIB" ]; then
          OUT_LIB=$(ls $RUSTC_OUT/lib* 2>/dev/null | head -n 1)
        fi
        if [ -z "$OUT_LIB" ]; then
          echo "Error: rustc did not produce any library in $RUSTC_OUT"
          exit 1
        fi

        ${lib.optionalString hasTopcoatAssets ''
          # Index files while the crate's sources and build-script OUT_DIR
          # still exist.
          mapfile -t TOPCOAT_ARTIFACTS < <(grep -rlaF TOPCOAT_ASSET "$RUSTC_OUT" || true)
          if [ ''${#TOPCOAT_ARTIFACTS[@]} -gt 0 ]; then
            ${topcoat.executable} index "$CRATE_NAME" "$CARGO_MANIFEST_DIR" "$out/topcoat-assets" "" "''${TOPCOAT_ARTIFACTS[@]}"
          fi
        ''}DEP_LIB_NAME="$(basename "$OUT_LIB")"
        DEP_META_NAME="$DEP_LIB_NAME"
        if [ "$IS_PROC_MACRO" != "1" ]; then
          DEP_META_NAME=$(cd "$RUSTC_OUT" && ls lib$CRATE_NAME*.rmeta *.rmeta 2>/dev/null | head -n 1)
        fi

        # Compile-time artifacts (metadata, the proc-macro library, and
        # build-script native libraries) go to meta.tar.zst; linkable outputs
        # go to lib.tar.zst.
        mkdir -p _archive/meta _archive/lib
        for artifact in "$RUSTC_OUT"/*; do
          case "$artifact" in
            *.rmeta) mv "$artifact" _archive/meta/ ;;
            *)
              if [ "$IS_PROC_MACRO" = "1" ]; then
                mv "$artifact" _archive/meta/
              else
                mv "$artifact" _archive/lib/
              fi
              ;;
          esac
        done
        # Build-script native libraries keep their path relative to OUT_DIR.
        if [ -n "''${OUT_DIR:-}" ] && [ -d "$OUT_DIR" ]; then
          meta_dir="$PWD/_archive/meta"
          (
            cd "$OUT_DIR"
            find . -type f \( -name '*.a' -o -name '*.so' -o -name '*.dylib' \) | while IFS= read -r native_lib; do
              mkdir -p "$meta_dir/$(dirname "$native_lib")"
              cp "$native_lib" "$meta_dir/$native_lib"
            done
          )
        fi

        # Archives are byte-reproducible: sorted members, fixed timestamps and
        # ownership, and a fixed single-threaded zstd level.
        write_archive() {
          tar --sort=name --mtime=@1 --owner=0 --group=0 --numeric-owner --format=gnu \
            --use-compress-program='zstd -3 -T1 -q' -cf "$1" -C "$2" .
        }
        write_archive "$out/meta.tar.zst" _archive/meta
        if [ "$IS_PROC_MACRO" != "1" ]; then
          write_archive "$out/lib.tar.zst" _archive/lib
        fi

        # The closure lists this crate and every crate a consumer must stage
        # with it. A proc macro is self-contained, so its closure is itself.
        {
          echo "$out"
          if [ "$IS_PROC_MACRO" != "1" ]; then
            for dep in $dependencies; do
              if [ -f "$dep/nix-support/deps-closure" ]; then
                cat "$dep/nix-support/deps-closure"
              elif [ -d "$dep/lib" ]; then
                echo "$dep"
              fi
            done
          fi
        } | LC_ALL=C sort -u > "$out/nix-support/deps-closure"

        ${lib.optionalString hasTopcoatAssets ''
          # Forward dependency Topcoat asset indexes for transitive consumers.
          ${topcoat.executable} merge "$out/topcoat-assets" ${lib.concatMapStringsSep " " (dep: ''"${dep}/topcoat-assets"'') dependencies}
        ''}# Discover and forward dependency assets for transitive downstream consumers
        for dep in $dependencies; do
          for adir in "assets" "static" "public"; do
            if [ -d "$dep/$adir" ]; then
              mkdir -p "$out/$adir"
              cp -rn "$dep/$adir"/* "$out/$adir/" 2>/dev/null || cp -r "$dep/$adir"/* "$out/$adir/" 2>/dev/null || true
            fi
          done
        done

        # Discover and install library assets for downstream consumers (own assets take precedence)
        mkdir -p "$out/share/$PKG_NAME"
        for adir in "assets" "static" "public" ${lib.concatStringsSep " " (override.assetDirs or [])}; do
          if [ -d "$adir" ]; then
            mkdir -p "$out/$adir" "$out/share/$PKG_NAME/$adir"
            cp -r "$adir"/* "$out/$adir/" 2>/dev/null || true
            cp -r "$adir"/* "$out/share/$PKG_NAME/$adir/" 2>/dev/null || true
            chmod -R u+w "$out/$adir" "$out/share/$PKG_NAME/$adir" 2>/dev/null || true
          fi
        done

        cat << EOF > "$out/nix-support/meta.sh"
        export DEP_PKG_NAME="$PKG_NAME"
        export DEP_CRATE_NAME="$CRATE_NAME"
        export DEP_META_ARCHIVE="$out/meta.tar.zst"
        export DEP_META_NAME="$DEP_META_NAME"
        export DEP_LIB_NAME="$DEP_LIB_NAME"
        export DEP_IS_PROC_MACRO="$IS_PROC_MACRO"
        EOF
        {
          printf 'DEP_RUSTC_LINK_FLAGS=('
          if [ "''${#BUILD_SCRIPT_LINK_FLAGS[@]}" -gt 0 ]; then
            printf ' %q' "''${BUILD_SCRIPT_LINK_FLAGS[@]}"
          fi
          echo ' )'
        } >> "$out/nix-support/meta.sh"
        if [ -n "''${SCRIPT_RESULT:-}" ]; then
          cp "$SCRIPT_RESULT" "$out/nix-support/build-script.json"
        fi
        if [ -f "$out/lib.tar.zst" ]; then
          echo "export DEP_LIB_ARCHIVE=\"$out/lib.tar.zst\"" >> "$out/nix-support/meta.sh"
        fi
        if [ -d "$out/assets" ]; then
          echo 'export DEP_HAS_ASSETS=1' >> "$out/nix-support/meta.sh"
          echo "export DEP_ASSETS_DIR=\"$out/assets\"" >> "$out/nix-support/meta.sh"
        fi
        if [ -d "$out/static" ]; then
          echo "export DEP_STATIC_DIR=\"$out/static\"" >> "$out/nix-support/meta.sh"
        fi
        if [ -d "$out/public" ]; then
          echo "export DEP_PUBLIC_DIR=\"$out/public\"" >> "$out/nix-support/meta.sh"
        fi
        runHook postInstall
      '';
    }
    // userEnv)
