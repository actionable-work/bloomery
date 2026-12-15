{lib}: {
  pkg,
  src,
  edition,
  isProcMacro ? null,
  binary ? false,
}: let
  targets = import ../workspace/cargo-targets.nix {inherit lib;};
  inputs =
    pkg.metadata or (targets.metadata {
      crateDir =
        if builtins.isPath src
        then src
        else null;
    });
  effectiveEdition =
    if edition != null
    then edition
    else inputs.edition;
  procMacro =
    if isProcMacro != null
    then isProcMacro
    else inputs.procMacro;
  extraTypes = lib.filter (kind: builtins.elem kind ["cdylib" "staticlib"]) inputs.crateTypes;
in ''
  EDITION=${lib.escapeShellArg effectiveEdition}
  EDITION_FLAG="--edition=$EDITION"
  BUILD_SCRIPT=${lib.escapeShellArg (toString inputs.buildPath)}
  LINKS_NAME=${lib.escapeShellArg inputs.links}
  if [ -n "$LINKS_NAME" ]; then export CARGO_MANIFEST_LINKS="$LINKS_NAME"; fi
  ${lib.optionalString (!binary) ''
    LIB_PATH=${lib.escapeShellArg inputs.libPath}
    IS_PROC_MACRO=${
      if procMacro
      then "1"
      else "0"
    }
    EXTRA_CRATE_TYPES=(${lib.escapeShellArgs (lib.concatMap (kind: ["--crate-type" kind]) extraTypes)})
    ${lib.optionalString (inputs.libName != null && (pkg.libName or null) == null) ''
      CRATE_NAME=${lib.escapeShellArg inputs.libName}
      export CARGO_CRATE_NAME="$CRATE_NAME"
    ''}
  ''}
''
