{lib}: {
  src,
  pname,
  tests,
  member,
}: let
  # Never realize a source derivation to choose a test mode.
  readable = builtins.isPath src || (builtins.isString src && !lib.any (c: c ? outputs) (builtins.attrValues (builtins.getContext src)));
  dir = "${toString src}/tests";
  visible = name: !(lib.hasPrefix "." name);
  entries = builtins.readDir dir;
  target = name: let
    kind = entries.${name};
    path = "${dir}/${name}";
    regular = file: builtins.pathExists file && builtins.readFileType file == "regular";
  in
    visible name
    && (
      (lib.hasSuffix ".rs" name && regular path)
      || (kind == "directory" && regular "${path}/main.rs")
    );
  count = builtins.tryEval (
    if readable && builtins.pathExists dir && builtins.readFileType dir == "directory"
    then lib.count target (builtins.attrNames entries)
    else 0
  );
  reaches = n: count.success && count.value >= n;
  threshold = tests.combineFrom or null;
  workspaceMode =
    if threshold == null || !reaches threshold
    then false
    else if tests.verify or false
    then "verify"
    else true;
  mode =
    if member == null
    then workspaceMode
    else if builtins.isInt member && member > 0
    then reaches member
    else member;
in
  if mode == false
  then ""
  else if mode == true
  then " --single-program"
  else if mode == "verify"
  then " --verify-single-program"
  else throw "bloomery: ${pname} test.singleProgram must be a boolean, positive integer or \"verify\""
