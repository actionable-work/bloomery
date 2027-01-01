# A script is a host program producing target-specific data. Keep consumer
# details (bin name, test mode, lint arguments) out of the derivation key.
{
  pkgs,
  lib,
  tools,
  rustc,
  stdenv,
  mold,
  lld,
  defaultLinker,
  pkg,
  src,
  edition,
  dependencies,
  buildScriptDependencies,
  buildScriptBindings,
  override,
  features,
  rustFlags,
  scriptProfile,
  fullManifest ? false,
}: let
  inputs =
    pkg.metadata or ((import ../workspace/cargo-targets.nix {inherit lib;}).metadata {
      crateDir =
        if builtins.isPath src
        then src
        else null;
    });
  compiler = import ./compiler-flags.nix {inherit pkgs lib stdenv;};
  linker = (import ./linker.nix {inherit pkgs lib;}).resolve {inherit defaultLinker mold lld;};
  tailwind = (import ./tailwind.nix {inherit pkgs lib;}).forBuildScript buildScriptDependencies;
  jq = lib.getExe pkgs.buildPackages.jq;
  effectiveFeatures =
    if override.features or null != null
    then override.features
    else features;
  featureFlags = map (name: "--cfg=feature=\"${name}\"") effectiveFeatures;
  flags =
    lib.filter (f:
      lib.any (prefix: lib.hasPrefix prefix f)
      ["-Copt-level=" "-Cdebuginfo=" "-Ctarget-" "-Cpanic=" "-Cdebug-assertions=" "--cfg="])
    rustFlags;
  setting = prefix: fallback:
    lib.foldl' (value: f:
      if lib.hasPrefix prefix f
      then lib.removePrefix prefix f
      else value)
    fallback
    flags;
  version = lib.splitString "+" pkg.version;
  parts = lib.splitString "-" (builtins.head version);
  numbers = lib.splitString "." (builtins.head parts) ++ ["0" "0"];
  # Only links edges contribute target metadata. Build dependencies are
  # already in the host closure and are staged with their own bindings.
  providers = lib.unique (lib.filter (d: d.bloomeryLinks or "" != "") (dependencies ++ buildScriptDependencies));
  common =
    {
      nativeBuildInputs =
        (override.nativeBuildInputs or [])
        ++ [rustc pkgs.stdenv.cc pkgs.zstd]
        ++ lib.optional (linker.package != null) linker.package ++ tailwind.nativeBuildInputs;
      buildInputs = override.buildInputs or [];
      dontFixup = true;
      RUSTC = "${rustc}/bin/rustc";
      RUSTDOC = "${rustc}/bin/rustdoc";
      BUILD_RUSTC = "${
        if stdenv.buildPlatform.system == stdenv.hostPlatform.system
        then rustc
        else pkgs.buildPackages.rustc
      }/bin/rustc";
      HOST = stdenv.buildPlatform.rust.rustcTarget or stdenv.buildPlatform.config;
      TARGET = stdenv.hostPlatform.rust.rustcTarget or stdenv.hostPlatform.config;
      PROFILE = scriptProfile;
      OPT_LEVEL = setting "-Copt-level=" "0";
      DEBUG = lib.boolToString (!(lib.elem (setting "-Cdebuginfo=" "0") ["0" "none" "false"]));
      CARGO_PKG_NAME = pkg.name;
      CARGO_PKG_VERSION = pkg.version;
      CARGO_PKG_VERSION_MAJOR = builtins.head numbers;
      CARGO_PKG_VERSION_MINOR = builtins.elemAt numbers 1;
      CARGO_PKG_VERSION_PATCH = builtins.elemAt numbers 2;
      CARGO_PKG_VERSION_PRE = lib.concatStringsSep "-" (builtins.tail parts);
      ACTIVE_FEATURES = lib.concatStringsSep " " effectiveFeatures;
      CARGO_ENCODED_RUSTFLAGS = lib.concatStringsSep (builtins.fromJSON ''"\u001f"'') flags;
      phases = ["unpackPhase" "buildPhase"];
      unpackPhase = ''
        mkdir src
        if [ -f "$src" ]; then
          tar -xzf "$src" --strip-components=1 -C src
        else
          cp -r "$src"/. src/
          chmod -R u+w src
        fi
        cd src
      '';
    }
    // tailwind.env // (override.env or {});
  setup = full: ''
    ${lib.optionalString (!full) (inputs.installManifest or "")}export CARGO_MANIFEST_DIR="$PWD" CARGO_MANIFEST_PATH="$PWD/Cargo.toml"
    ${import ./library-metadata.nix {inherit lib;} {
      inherit pkg src edition;
      binary = true;
    }}
  '';
  compiled = stdenv.mkDerivation (common
    // {
      name = "compile-build-script-${pkg.name}-${pkg.version}";
      src =
        if inputs ? scriptCompileSrc
        then inputs.scriptCompileSrc inputs.buildPath
        else src;
      inherit buildScriptDependencies;
      buildPhase =
        setup false
        + ''
          mkdir -p "$out"
          if [ ! -f "$BUILD_SCRIPT" ]; then
            ${
            if pkg ? metadata || builtins.isPath src
            then ''
              echo "Missing build script $BUILD_SCRIPT for $CARGO_PKG_NAME" >&2
              exit 1
            ''
            else ''
              # Low-level callers may pass an opaque source without metadata.
              touch "$out/absent"
              exit 0
            ''
          }
          fi
          ${import ./dependencies.nix {inherit lib tools;} {inherit buildScriptBindings;}}
          BUILD_SCRIPT_EXTERN_FLAGS=()
          BUILD_SCRIPT_DEP_LINK_FLAGS=()
          resolve_deps BUILD_SCRIPT_EXTERN_FLAGS BUILD_SCRIPT_DEP_LINK_FLAGS _deps_bs link $buildScriptDependencies
          CARGO_CRATE_NAME=build_script_build "$BUILD_RUSTC" "$BUILD_SCRIPT" "$EDITION_FLAG" \
            -L dependency=_deps_bs "''${BUILD_SCRIPT_EXTERN_FLAGS[@]}" "''${BUILD_SCRIPT_DEP_LINK_FLAGS[@]}" \
            ${lib.escapeShellArgs (compiler.buildScript ++ linker.flags ++ featureFlags)} \
            --crate-name build_script_build --crate-type bin -o "$out/build_script_build"${lib.optionalString (inputs ? scriptCompileSrc) '' || {
              echo "For additional compile-time files, set overrides.${pkg.name}.buildScript.extraSources." >&2
              exit 1
            }''}
        '';
    });
  # This guard also breaks the bootstrap cycle for the build-script runner.
  drv =
    if inputs.buildPath == null
    then null
    else
      stdenv.mkDerivation (common
        // {
          name = "build-script-${pkg.name}-${pkg.version}";
          src =
            if fullManifest
            then src
            else inputs.scriptSrc or src;
          passthru.compiled = compiled;
          buildPhase =
            setup fullManifest
            + ''
              mkdir -p "$out/out"
              export OUT_DIR="$out/out"
              if [ -f ${compiled}/absent ]; then
                echo '{"version":1,"flags":[],"env":[],"links":[],"metadata":[]}' > "$out/result.json"
                exit 0
              fi
              ${lib.concatMapStrings (provider: ''
                  ${jq} -r '.metadata[]' ${provider}/nix-support/build-script.json >> "$TMPDIR/links-metadata"
                '')
                providers}
              metadata=()
              ${lib.optionalString (providers != []) ''
                mapfile -t metadata < "$TMPDIR/links-metadata"
              ''}
              env -- "''${metadata[@]}" ${tools.bloomery-build-script}/bin/bloomery-build-script \
                ${compiled}/build_script_build > "$out/result.json"
            '';
        });
in {
  inherit drv featureFlags;
  links = inputs.links;
  # Scope rustc-env to compiler processes, keeping the builder's own shell
  # variables (including output paths and packaging metadata) untouched.
  environment = lib.optionalString (drv != null) ''env -- "''${SCRIPT_ENV[@]}" '';
  consume = kind: ''
    BUILD_SCRIPT_FLAGS=()
    BUILD_SCRIPT_LINK_FLAGS=()
    ${lib.optionalString (drv != null) ''
      SCRIPT_ENV=()
      export OUT_DIR="${drv}/out"
      SCRIPT_RESULT="${drv}/result.json"
      # Each directive occupies one line. Keep spaces and shell punctuation
      # literal and check jq's exit status before reading the records.
      ${jq} -r --arg kind "${kind}" --arg bin "''${BIN_NAME:-$CARGO_PKG_NAME}" '
        (if any(.flags[]; .args[0] == "--check-cfg") then
          "arg=--check-cfg=cfg(test,docsrs)", "arg=--check-cfg=cfg(feature,values(any()))"
        else empty end),
        (.env[] | "env=" + .),
        (.links[] | "link=" + .),
        (.flags[] |
          select(.scope == "all" or .scope == $kind or
            (.scope == "link" and (["bins","tests","cdylib","examples","benches"] | index($kind))) or
            ($kind == "bins" and .scope == ("bin:" + $bin))) |
          select($kind != "rustdoc" or .args[0] != "-l") |
          .args[] | "arg=" + .)
      ' "$SCRIPT_RESULT" > "$TMPDIR/script-args"
      while IFS= read -r record; do
        case "$record" in
          env=*) SCRIPT_ENV+=("''${record#env=}") ;;
          link=*) BUILD_SCRIPT_LINK_FLAGS+=("''${record#link=}") ;;
          arg=*) BUILD_SCRIPT_FLAGS+=("''${record#arg=}") ;;
        esac
      done < "$TMPDIR/script-args"
    ''}
  '';
}
