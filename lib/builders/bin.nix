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
}: let
  types = import ../profile {inherit lib;};
in
  {
    binName,
    pkg,
    src,
    entry ? null,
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
    scriptProfile ? "release",
    override ? {},
    profile ? {},
    defaultRustcFlags ? ["-Copt-level=3"],
    edition ? null,
    workspaceAssets ? null,
    workspaceStatic ? null,
    workspacePublic ? null,
    # When set, skip compilation and install this prebuilt executable instead.
    # Used by the optimization pipeline to reuse the asset and runtime-wrapper
    # install phases for an already-optimized binary.
    prebuilt ? null,
    # Assets installed alongside the executable before it was optimized.
    assetsFrom ? null,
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
    tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
    assetDeps = dependencies ++ lib.optional (crateDrv != null) crateDrv;
    hasTopcoatAssets = lib.any (dep: dep.bloomeryHasTopcoatAssets or false) assetDeps;
    sourceDir =
      if hasTopcoatAssets
      then topcoat.sourceDirectory pkg src
      else "src";
    assetDirs = lib.unique (["assets" "static" "public"] ++ (override.assetDirs or []));
    pname = binName;
    version = pkg.version;
    crateName = lib.replaceStrings ["-"] ["_"] binName;

    filterNullAttrs = lib.filterAttrs (_: v: v != null);
    rawProfile = (filterNullAttrs profile) // (filterNullAttrs (override.profile or {}));
    evaluatedProfile = types.evalProfile rawProfile;
    profileFlags = types.profileToRustcFlags evaluatedProfile;

    linkerPackage =
      if defaultLinker == "mold"
      then mold
      else if defaultLinker == "lld"
      then lld
      else null;
    linkerFlags =
      if defaultLinker != null && evaluatedProfile.linker == null
      then ["-Clink-arg=-fuse-ld=${defaultLinker}"]
      else [];
    runtimeDependencies = override.runtimeDependencies or [];
    nativeBuildInputs = (override.nativeBuildInputs or []) ++ [rustc pkgs.stdenv.cc pkgs.zstd] ++ lib.optional (linkerPackage != null) linkerPackage ++ lib.optional (runtimeDependencies != []) pkgs.makeWrapper ++ tailwind.nativeBuildInputs;
    buildInputs = override.buildInputs or [];
    extraRustcFlags = (override.rustcFlags or []) ++ defaultRustcFlags ++ profileFlags ++ linkerFlags;
    userEnv = tailwind.env // (override.env or {});
    # A prebuilt executable's own Topcoat declarations can only be indexed by
    # the compilation that produced it, so its assets must come from that output.
    checkedPrebuilt = assert lib.assertMsg (assetsFrom != null || !hasTopcoatAssets)
    "bloomery: prebuilt binary ${binName} uses Topcoat assets and requires assetsFrom"; prebuilt;
  in
    stdenv.mkDerivation (_finalAttrs:
      {
        name = "${binName}-${version}";
        inherit pname version src crateDrv;

        passthru.bloomeryNeedsTailwind = tailwind.needed;

        meta = {
          mainProgram = binName;
        };

        nativeBuildInputs = nativeBuildInputs;
        buildInputs = buildInputs;
        passthru.buildScript = script.drv;
        inherit dependencies buildScriptDependencies;

        RUSTC = "${rustc}/bin/rustc";
        BUILD_RUSTC = "${
          if stdenv.buildPlatform.system == stdenv.hostPlatform.system
          then rustc
          else pkgs.buildPackages.rustc
        }/bin/rustc";
        BIN_NAME = binName;
        CRATE_NAME = crateName;
        PKG_NAME = pkg.name;
        PKG_VERSION = version;
        CARGO_PKG_NAME = pkg.name;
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

        unpackPhase =
          if prebuilt != null
          then ''
            runHook preUnpack
            runHook postUnpack
          ''
          else ''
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
            ${pkg.metadata.installManifest or ""}runHook postUnpack
          '';

        configurePhase =
          if prebuilt != null
          then ''
            runHook preConfigure
            runHook postConfigure
          ''
          else ''
                runHook preConfigure

                export CARGO_MANIFEST_DIR="$PWD"

                ${import ./library-metadata.nix {inherit lib;} {
              inherit pkg src edition;
              binary = true;
            }}

                # Find binary entrypoint
                ENTRY="${
              if entry != null
              then entry
              else ""
            }"
                if [ -z "$ENTRY" ]; then
                  if [ -f "src/bin/$BIN_NAME.rs" ]; then
                    ENTRY="src/bin/$BIN_NAME.rs"
                  elif [ -f "src/main.rs" ]; then
                    ENTRY="src/main.rs"
                  elif [ -f "main.rs" ]; then
                    ENTRY="main.rs"
                  fi
                fi

                if [ -z "$ENTRY" ] || [ ! -f "$ENTRY" ]; then
                  echo "Error: Binary entrypoint for '$BIN_NAME' not found"
                  exit 1
                fi

            ${import ./dependencies.nix {inherit lib tools;} {inherit dependencyBindings;}}
            EXTERN_FLAGS=()
            EXTRA_LINK_FLAGS=()
            resolve_deps EXTERN_FLAGS EXTRA_LINK_FLAGS _deps link $dependencies $crateDrv

                runHook postConfigure
          '';

        buildPhase =
          if prebuilt != null
          then ''
            runHook preBuild
            mkdir -p "$out/bin"
            cp "${checkedPrebuilt}/bin/$BIN_NAME" "$out/bin/$BIN_NAME"
            chmod +x "$out/bin/$BIN_NAME"
            runHook postBuild
          ''
          else ''
            runHook preBuild

            ${script.consume "bins"}

            mkdir -p $out/bin
            echo "Compiling binary $BIN_NAME from $ENTRY..."

            ${script.environment}$RUSTC "$ENTRY" \
              --crate-name "$CRATE_NAME" \
              --crate-type bin \
              $EDITION_FLAG \
              -L dependency=_deps \
              "''${EXTERN_FLAGS[@]}" \
              "''${BUILD_SCRIPT_FLAGS[@]}" \
              "''${EXTRA_LINK_FLAGS[@]}" \
              ${lib.escapeShellArgs (script.featureFlags ++ extraRustcFlags ++ compilerFlags.target)} \
              -o "$out/bin/$BIN_NAME"

            runHook postBuild
          '';

        installPhase = ''
          runHook preInstall
          # Binaries already placed in $out/bin/$BIN_NAME

          # Discover, collect, and bundle assets into $out/bin and $out/share
          mkdir -p "$out/share/$BIN_NAME"

          ${
            if assetsFrom != null
            then ''
              # The compiled binary may include custom directories declared
              # only by transitive dependencies.
              for dir in "${assetsFrom}/bin/"*/; do
                if [ -d "$dir" ]; then
                  cp -r "$dir" "$out/bin/"
                fi
              done
              cp -r "${assetsFrom}/share/$BIN_NAME/." "$out/share/$BIN_NAME/"
              chmod -R u+w "$out/bin" "$out/share"
            ''
            else ''
              ${tools.artifacts}/bin/bloomery-artifacts assets ${lib.escapeShellArg (builtins.toJSON {
                local = assetDirs;
                workspace = filterNullAttrs {
                  assets = workspaceAssets;
                  static = workspaceStatic;
                  public = workspacePublic;
                };
                extra = map (entry:
                  if builtins.isAttrs entry && entry ? path
                  then {inherit (entry) path name;}
                  else {
                    path = entry;
                    name = builtins.baseNameOf (toString entry);
                  }) (override.assets or []);
              })} $dependencies $crateDrv

                # Topcoat asset bundling: resolve every asset! declaration in the
                # binary by asset ID through the dependency asset indexes and the
                # binary crate's own declarations.
                ${lib.optionalString hasTopcoatAssets ''
                TOPCOAT_INDEX="$NIX_BUILD_TOP/topcoat-assets"
                ${topcoat.executable} merge "$TOPCOAT_INDEX" ${lib.concatMapStringsSep " " (dep: ''"${dep}/topcoat-assets"'') assetDeps}
                ${topcoat.executable} index "$CRATE_NAME" "$CARGO_MANIFEST_DIR" "$out/share/$BIN_NAME/topcoat-assets" "$TOPCOAT_INDEX" "$out/bin/$BIN_NAME"
                ${topcoat.executable} merge "$TOPCOAT_INDEX" "$out/share/$BIN_NAME/topcoat-assets"
                ${topcoat.executable} bundle "$TOPCOAT_INDEX" "$out/bin/$BIN_NAME" "$out/bin/assets" "$out/share/$BIN_NAME/assets"
              ''}
            ''
          }

          ${lib.optionalString (runtimeDependencies != []) ''
            # Wrap the executable so declared runtime tools are on PATH. Wrapping
            # runs after asset bundling so the bundler still sees the real ELF.
            mv "$out/bin/$BIN_NAME" "$out/bin/.$BIN_NAME-wrapped"
            makeWrapper "$out/bin/.$BIN_NAME-wrapped" "$out/bin/$BIN_NAME" \
              --prefix PATH : "${lib.makeBinPath runtimeDependencies}"
          ''}

          runHook postInstall
        '';
      }
      // userEnv)
