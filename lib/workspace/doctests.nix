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

  # Use literal searches on files. Only inspect bounded snippets with regexes.
  containsAny = needles: text:
    builtins.replaceStrings needles (map (_: "") needles) text != text;
  after = marker: text: builtins.tail (lib.splitString marker text);
  window = 160;
  prefix = builtins.substring 0 window;

  # Ignore only an entire, unambiguous non-Rust block. Rustdoc lists
  # ignore alongside runnable examples, so it must keep its check.
  fences = containsAny ["```" "~~~"];
  nonRust = body: let
    block = fence:
      builtins.match ("[ \r\n]*" + fence + "(text|toml|json|sh|bash|yaml|html|css|javascript|python)\r?\n.*\n[ ]*" + fence + "[ \r\n]*") body
      != null
      && builtins.length (after fence body) == 2;
  in
    builtins.stringLength body < window && (block "```" || block "~~~");

  # Tabs and four spaces count even after a quote or list marker. A long
  # line, long block or nested comment is too ambiguous to dismiss.
  indented = containsAny ["\t" "    "];
  markdown = body: indented body || (fences body && !(nonRust body));
  lineDocs = text: let
    segments = after "///" (builtins.replaceStrings ["//!"] ["///"] text);
    lines = map (segment: builtins.head (builtins.split "\n" (prefix segment))) segments;
    unsure = line: builtins.stringLength line == window || indented line;
    # Never pair a closing fence with an opener on a different item.
    contiguous = segment:
      builtins.stringLength segment < window && builtins.match "[^\n]*\n[ ]*" segment != null;
  in
    builtins.any unsure lines
    || (fences text
      && builtins.any fences lines
      && (!(builtins.all contiguous (lib.init segments))
        || !(nonRust (builtins.concatStringsSep "\n" lines))));

  blockDocs = text: let
    unsure = segment: let
      body = builtins.head (lib.splitString "*/" (prefix segment));
    in
      builtins.stringLength body == window || markdown body || containsAny ["/*"] body;
  in
    builtins.any unsure (after "/**" (builtins.replaceStrings ["/**/" "/*!"] [" " "/**"] text));

  # A relative Rust file below the including file's directory is already
  # visited. Escapes, generated paths and other extensions remain uncertain.
  external = segment: let
    path = builtins.match ''"([a-zA-Z0-9_./-]+[.]rs)".*'' (prefix segment);
  in
    path == null || lib.hasPrefix "/" (builtins.head path) || builtins.elem ".." (lib.splitString "/" (builtins.head path));

  # Keep the original text for doc literals: removing whitespace could
  # disguise indented code. Escapes and computed values can supply Markdown.
  uncertainDoc = segment: let
    literal = builtins.match ''[[:space:]]*=[[:space:]]*(r#?"([^"]*)"#?|"([^"]*)").*'' (prefix segment);
    body =
      if builtins.elemAt literal 1 == null
      then builtins.elemAt literal 2
      else builtins.elemAt literal 1;
  in
    literal == null || markdown body || containsAny ["\\"] body;

  directives = text: let
    compact = builtins.replaceStrings [" " "\n" "\r" "\t" "r#"] ["" "" "" "" ""] text;
    attr = name: containsAny ["[${name}"] compact || (containsAny ["cfg_attr"] compact && containsAny [",${name}"] compact);
    includes = builtins.replaceStrings ["include!(" "include![" "include!{"] ["include!" "include!" "include!"] compact;
    paths = builtins.replaceStrings [",path="] ["[path="] compact;
  in
    (containsAny ["include!"] compact && builtins.any external (after "include!" includes))
    || (attr "path=" && builtins.any external (after "[path=" paths))
    || (attr "doc=" && builtins.any uncertainDoc (after "doc" text))
    || containsAny ["[path/" ",path/" "[doc/" ",doc/" "include/"] compact
    # A metavariable can supply the attribute name itself.
    || (containsAny ["macro_rules"] text
      && (fences text || builtins.any (part: builtins.match "[[:alnum:]_]+=.*" (prefix part) != null) (after "[$" compact)))
    || containsAny ["*/path=" "*/doc="] compact
    || (containsAny ["path=" "doc="] compact
      && containsAny ["[//" ",//"] compact
      && containsAny ["\npath=" "\ndoc="] (builtins.replaceStrings [" " "\r" "\t"] ["" "" ""] text));

  mayHoldDoctest = text: let
    lines = containsAny ["///" "//!"] text;
    blocks = containsAny ["/**" "/*!"] text;
    attributes = containsAny ["doc" "path" "include" "macro_rules"] text;
  in
    (lines && lineDocs text)
    || (blocks && blockDocs text)
    || (attributes && directives text);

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
      else if type == "symlink" || type == "unknown"
      then true
      else if lib.hasSuffix ".rs" entry
      then (testOnlyFileset == null || !(testOnly ? ${toString path})) && predicate (builtins.readFile path)
      else false;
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
