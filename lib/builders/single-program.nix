{lib}: {
  src,
  pname,
  tests,
  member,
}: let
  # Never realize a source derivation to choose a test mode.
  source = src.outPath or src;
  readable = builtins.isPath source || (builtins.isString source && !lib.any (c: c ? outputs) (builtins.attrValues (builtins.getContext source)));
  dir = "${toString source}/tests";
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
  # Keep the diagnostic independent of the threshold so ordinary paths agree.
  counting =
    if member == null
    then threshold != null
    else builtins.isInt member;
  notice = lib.optionalString (!readable || (counting && !count.success)) ''
    if (( ''${#tests[@]} )); then
      echo "Could not count integration files during evaluation; using separate programs"
    fi
  '';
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
in {
  inherit notice;
  flag =
    if mode == false
    then ""
    else if mode == true
    then " --single-program"
    else if mode == "verify"
    then " --verify-single-program"
    else throw "bloomery: ${pname} test.singleProgram must be a boolean, positive integer or \"verify\"";
}
