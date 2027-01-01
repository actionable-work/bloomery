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
  containsAny = needles: let
    remove = builtins.replaceStrings needles (map (_: "") needles);
  in
    text: remove text != text;
  # Callers guard these literal splits with containsAny.
  split = marker: text: builtins.filter builtins.isString (builtins.split (lib.escapeRegex marker) text);
  after = marker: text: builtins.tail (split marker text);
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
    segments = builtins.tail (builtins.filter builtins.isString (builtins.split "///" (builtins.replaceStrings ["//!"] ["///"] text)));
    lines = map (segment: builtins.head (builtins.split "\n" (prefix segment))) segments;
    unsure = line: builtins.stringLength line == window || indented line;
    # Never pair a closing fence with an opener on a different item.
    contiguous = segment:
      builtins.stringLength segment < window && builtins.match "[^\n]*\n[ ]*" segment != null;
  in
    builtins.any unsure lines
    || (builtins.any fences lines
      && (!(builtins.all contiguous (lib.init segments))
        || !(nonRust (builtins.concatStringsSep "\n" lines))));

  blockDocs = text: let
    unsure = segment: let
      body = builtins.head (builtins.split "[*]/" (prefix segment));
    in
      builtins.stringLength body == window || markdown body || containsAny ["/*"] body;
  in
    builtins.any unsure (after "/**" (builtins.replaceStrings ["/**/" "/*!"] [" " "/**"] text));

  # A relative Rust file below the including file's directory is already
  # visited. Escapes, generated paths and other extensions remain uncertain.
  external = segment: let
    path = builtins.match ''"([a-zA-Z0-9_./-]+[.]rs)".*'' (prefix segment);
  in
    path == null || lib.hasPrefix "/" (builtins.head path) || builtins.elem ".." (split "/" (builtins.head path));

  # Parse only the opening delimiter. The first quote is a terminator
  # only if it carries every hash from the opening delimiter.
  docLiteral = segment: let
    start = prefix segment;
    literal = builtins.match ''[[:space:]]*=[[:space:]]*(r(#*))?"(.*)'' start;
    hashes = builtins.elemAt literal 1;
    end =
      if hashes == null
      then "\""
      else "\"" + hashes;
    parts = builtins.split end (builtins.elemAt literal 2);
  in
    if literal == null || builtins.length parts == 1
    then null
    else builtins.head parts;

  uncertainDoc = includeText: segment: let
    start = prefix segment;
    body = docLiteral segment;
  in
    # Other occurrences of "doc" (e.g. documentation) need no RHS.
    if builtins.match "[[:space:]]*[^[:space:]=].*" start != null
    then false
    else if body == null
    then builtins.match "[[:space:]]*=[[:space:]]*include_str[[:space:]]*!.*" start == null || includeText
    else markdown body || containsAny ["\\"] body;

  # Keep line boundaries in the cheap first pass. A path attribute
  # follows a bracket, a cfg_attr comma, a newline or a block comment.
  # In particular ordinary assignments like "let path =" skip parsing.
  hasDirective = containsAny [
    "[path"
    ",path="
    ",path\n"
    "\npath="
    "\npath\n"
    "*/path"
    "path/"
    "doc="
    "doc\n"
    "doc/"
    "include!"
    "include_str"
    "include\n"
    "include/"
    "macro_rules"
    "```"
    "~~~"
  ];
  directives = read: text: let
    flat = builtins.replaceStrings [" " "\r" "\t" "r#"] ["" "" "" ""] text;
    compact = builtins.replaceStrings ["\n"] [""] flat;
    has = needle: builtins.replaceStrings [needle] [""] compact != compact;
    includes = builtins.replaceStrings ["include!(" "include![" "include!{"] ["include!" "include!" "include!"] compact;
    paths = builtins.replaceStrings [",path="] ["[path="] compact;
    included = segment: let
      path = builtins.match ''[[:space:]]*![[:space:]]*[[({][[:space:]]*"([a-zA-Z0-9_./-]+)"[[:space:]]*[])}].*'' (prefix segment);
      body = read (builtins.head path);
    in
      path == null || body == null || markdown body;
    includeText = builtins.any included (after "include_str" text);
    macro = containsAny ["!" "#"] compact;
    # Exclude a simple non-Rust doc block only when it accounts for
    # the file's only pair of fences.
    forwardedFence =
      fences text
      && macro
      && (containsAny ["\""] text
        || containsAny ["!" "#["] (builtins.replaceStrings ["//!" "/*!" "#[cfg("] ["" "" ""] compact));
    documentedBlock =
      doc
      && containsAny ["[doc=" ",doc="] compact
      && builtins.any (
        part: let body = docLiteral part; in body != null && nonRust body
      ) (after "doc" text);
    doc = has "doc=" && macro;
    # A caller can pass even plain prose to a macro that adds its own
    # indentation. Only direct doc attributes have known semantics.
    # Remove known attribute introductions instead of trying to list
    # every punctuation token a macro might place before its argument.
    forwardedDoc = let
      ordinary =
        ["#[doc=" "#![doc=" ",doc=include_str!" "doc=include_str!"]
        ++ lib.optional (has "cfg_attr") ",doc=";
    in
      containsAny ["doc="] (builtins.replaceStrings ordinary (map (_: "") ordinary) compact);
    usesIncludedText =
      has "include_str"
      && (!(has "=include_str!") || containsAny ["!" "#"] (builtins.replaceStrings ["include_str!"] [""] compact));
  in
    if !(hasDirective flat)
    then null
    else if
      (has "include!" && builtins.any external (after "include!" includes))
      || ((has "[path=" || (has "cfg_attr" && has ",path=")) && builtins.any external (after "[path=" paths))
    then "external source"
    else if usesIncludedText && includeText
    then "included documentation"
    else if doc && (builtins.any (uncertainDoc includeText) (after "doc" text) || forwardedDoc)
    then "doc argument"
    else if forwardedFence && !(documentedBlock && builtins.length (after "```" text) + builtins.length (after "~~~" text) == 2)
    then "macro fence"
    else if
      (containsAny ["[path/" ",path/" "doc/" "include/" "*/path=" "*/doc="] compact)
      || (has "[$" && has "macro_rules" && builtins.any (part: builtins.match "[[:alnum:]_]+=.*" (prefix part) != null) (after "[$" compact))
      || (containsAny ["[//" ",//"] compact && containsAny ["path=" "doc="] compact && containsAny ["\npath=" "\ndoc="] flat)
    then "uncertain directive"
    else null;

  hasLines = containsAny ["///" "//!"];
  hasBlocks = containsAny ["/**" "/*!"];
  reason = read: text:
    if hasLines text && lineDocs text
    then "line documentation"
    else if hasBlocks text && blockDocs text
    then "block documentation"
    else directives read text;

  # Whether Rust text uses the `clippy` cfg: the word is followed, after
  # optional whitespace, by `)`, `,` or `=` (`not(clippy)`, `any(clippy, ..)`,
  # `clippy => ..`). Lint paths such as `clippy::all` do not count.
  hasClippy = containsAny ["clippy"];
  usesClippyCfg = text: let
    follows = segment:
      builtins.match "[ ]*[),=].*" (builtins.replaceStrings ["\n" "\r" "\t"] [" " " " " "] (builtins.substring 0 64 segment)) != null;
  in
    hasClippy text && builtins.any follows (after "clippy" text);

  # A lazy tree shares each read between Clippy, exports, documentation
  # and literal include_str! targets. Never follow a link out of the tree.
  scanCrate = {
    crateDir,
    libPath,
  }: let
    walk = dir: parents: let
      children = builtins.mapAttrs (name: type: let
        path = dir + "/${name}";
      in
        if type == "directory"
        then walk path (parents ++ [name])
        else if type != "regular"
        then {unknown = true;}
        else if testOnlyFileset != null && testOnly ? ${toString path}
        then {}
        else {
          text = builtins.readFile path;
          inherit parents;
        }) (builtins.readDir dir);
    in {
      inherit children;
      sources = builtins.concatMap (
        name: let
          node = children.${name};
        in
          if node ? sources
          then node.sources
          else if node ? unknown || (node ? text && lib.hasSuffix ".rs" name)
          then [node]
          else []
      ) (builtins.attrNames children);
    };
    root = walk crateDir [];
    descend = node: name: (node.children or {}).${name} or {};
    lookup = parts: builtins.foldl' descend root parts;
    read = parents: relative: let
      step = dir: part:
        if dir == null || part == ""
        then null
        else if part == "."
        then dir
        else if part != ".."
        then dir ++ [part]
        else if dir == []
        then null
        else lib.init dir;
      parts = builtins.foldl' step parents (split "/" relative);
    in
      if parts == null
      then null
      else (lookup parts).text or null;
    parts = lib.init (split "/" libPath);
    folder = lookup (builtins.filter (part: part != ".") parts);
    docs =
      map (file:
        if file ? unknown
        then "unknown source"
        else reason (read file.parents) file.text)
      folder.sources;
    unavailable = !(builtins.isPath crateDir || builtins.isString crateDir) || !builtins.pathExists crateDir;
  in {
    doctest =
      if unavailable || parts == [] || !(folder ? children)
      then "unknown source"
      else lib.findFirst (value: value != null) null docs;
    exports = unavailable || builtins.any (file: file ? unknown || containsAny ["macro_export"] file.text) root.sources;
    clippy = unavailable || builtins.any (file: file ? unknown || usesClippyCfg file.text) root.sources;
  };
in {
  inherit scanCrate usesClippyCfg;
  mayHoldDoctest = text: reason (_: null) text != null;
  mayHaveDoctests = args: (scanCrate args).doctest != null;
}
