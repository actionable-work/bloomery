# Conservative scan for documentation tests. A library crate gets a doctest
# check unless every Rust source file beside its library entrypoint holds
# none that the scan can recognise. Anything the scan cannot judge counts as
# having doctests. Known gap: examples that a macro from a crate outside the
# workspace generates are not seen; `checks.alwaysDoctests` and the per-crate
# `alwaysDoctest` override keep the check regardless.
{
  lib,
  testOnlyFileset ? null,
}: let
  # Check selection must ignore the same test-only files that compilation
  # excludes. Build the lookup once for all scans of an opted-in member.
  testOnly = lib.genAttrs (map toString (lib.fileset.toList testOnlyFileset)) (_: true);

  # Markers of a possible doctest: fenced code, block doc comments, doc
  # attributes (which may include files or generate text) and ways to pull in
  # text from outside the scanned directory (including `path` attributes
  # behind `cfg_attr`).
  markers = [
    "```"
    "~~~"
    "/**"
    "/*!"
    "#[doc"
    "#![doc"
    "doc ="
    "doc="
    "doc("
    "include!"
    "include_str!"
    "#[path"
    "#![path"
    "path ="
    "path="
  ];

  # One pass over the text: the list form of replaceStrings tries every
  # marker at each position. Plain substring search, because a regular
  # expression over a large source file overflows the evaluator stack.
  containsAny = needles: text:
    builtins.replaceStrings needles (map (_: "") needles) text != text;

  # How far past a doc comment marker the same line is searched for a tab or
  # four spaces (indented code after a quote or list marker). A line that is
  # longer than this is not judged.
  window = 160;

  indentedDocLine = text: let
    segments = builtins.tail (lib.splitString "///" (builtins.replaceStrings ["//!"] ["///"] text));
    unsure = segment: let
      head = builtins.substring 0 window segment;
      parts = builtins.split "\n" head;
      line = builtins.head parts;
      lineEnds = builtins.length parts > 1;
    in
      (!lineEnds && builtins.stringLength head >= window)
      || containsAny ["\t" "    "] line;
  in
    builtins.any unsure segments;

  mayHoldDoctest = text: containsAny markers text || indentedDocLine text;

  # True when `predicate` holds for the text of any Rust file below `dir`. A
  # link or an entry of an unknown type is not followed, so it counts as a
  # match.
  anyRustSource = predicate: dir: let
    entries = builtins.readDir dir;
    judge = entry: let
      type = entries.${entry};
      path = dir + "/${entry}";
    in
      if type == "directory"
      then anyRustSource predicate path
      else if lib.hasSuffix ".rs" entry
      then (testOnlyFileset == null || !(testOnly ? ${toString path})) && predicate (builtins.readFile path)
      else type == "symlink" || type == "unknown";
  in
    builtins.any judge (builtins.attrNames entries);

  # Whether Rust text uses the `clippy` cfg: the word is followed, after
  # optional whitespace, by `)`, `,` or `=` (`not(clippy)`, `any(clippy, ..)`,
  # `clippy => ..`). Lint paths such as `clippy::all` do not count.
  usesClippyCfg = text: let
    follows = segment:
      builtins.match "[ ]*[),=].*" (builtins.replaceStrings ["\n" "\r" "\t"] [" " " " " "] (builtins.substring 0 64 segment)) != null;
  in
    builtins.any follows (builtins.tail (lib.splitString "clippy" text));

  scannable = crateDir: builtins.isPath crateDir || builtins.isString crateDir;
in {
  inherit mayHoldDoctest usesClippyCfg;

  # `crateDir` is an evaluation-time source path and `libPath` is relative to
  # it. True when the crate may have documentation tests.
  mayHaveDoctests = {
    crateDir,
    libPath,
  }: let
    parts = lib.splitString "/" libPath;
    libDir = lib.concatStringsSep "/" (lib.init parts);
    judged =
      scannable crateDir
      && !(lib.hasPrefix "/" libPath)
      && !(builtins.elem ".." parts)
      && libDir != ""
      && builtins.pathExists (crateDir + "/${libDir}");
  in
    if !judged
    then true
    else anyRustSource mayHoldDoctest (crateDir + "/${libDir}");

  # True when any Rust file of the crate contains one of `needles`; true as
  # well when the crate cannot be scanned.
  mentionsAny = needles: crateDir:
    if scannable crateDir && builtins.pathExists crateDir
    then anyRustSource (containsAny needles) crateDir
    else true;

  # True when a Rust file of the crate uses the `clippy` cfg; true as well when
  # the crate cannot be scanned.
  mentionsClippyCfg = crateDir:
    if scannable crateDir && builtins.pathExists crateDir
    then anyRustSource usesClippyCfg crateDir
    else true;
}
