# Reads bloomery.lock data into the expanded shape the builders use: every
# package and context record carries `features`, `dependencies`, and complete
# `dependency-edges`.
#
# Versions 5 and 6 store each resolution once. Edges omit `extern-name` when it is
# the dependency's `lib-name` and `kind` when it is `normal`; `dependencies` is
# the edge projection; a context lists its packages and selects a package
# variant only where its resolution differs from the global record. Contexts
# share the decoded records, so a package resolved the same way in several
# contexts is one value.
{lib}: let
  supportedVersions = [5 6 7];
  invalid = message: throw "bloomery: Invalid bloomery.lock: ${message}. Run 'bloomery sync' to regenerate it.";
  projection = edges: lib.sort builtins.lessThan (lib.unique (map (edge: edge.package) edges));

  expand = data: let
    defaults = key: raw: let
      legacyEdges = (raw.dependency-edges or []) ++ lib.concatMap (v: v.dependency-edges or []) (raw.variants or []);
      matched = builtins.match "([^.]+)-[0-9]+[.].*" key;
      package =
        if (raw.lib-name or null) == ""
        then builtins.removeAttrs raw ["lib-name"]
        else if raw ? published && !(raw ? lib-name) && matched != null
        then raw // {lib-name = builtins.replaceStrings ["-"] ["_"] (builtins.head matched);}
        else raw;
    in
      if data.version != 7
      then
        if
          !(builtins.isBool (raw.proc-macro or null))
          || !(builtins.isString (raw.edition or null))
          || (raw.lib-name or null) == ""
          || (raw.lib-path or null) == ""
          || builtins.any builtins.isString legacyEdges
        then invalid "invalid legacy package ${key}"
        else raw
      else
        {
          edition = "2021";
          proc-macro = false;
        }
        // lib.optionalAttrs (package ? published) {yanked = false;}
        // lib.optionalAttrs (package ? published && package ? lib-name && !(package ? lib-path)) {lib-path = "src/lib.rs";}
        // (
          if (package.lib-path or null) == ""
          then builtins.removeAttrs package ["lib-path"]
          else package
        );
    rawPackages = lib.mapAttrs defaults (data.packages or {});
    libNames = lib.mapAttrs (_: package: package.lib-name or null) rawPackages;
    expandEdge = owner: raw: let
      edge =
        if builtins.isString raw
        then {package = raw;}
        else raw;
      defaultName = libNames.${edge.package} or null;
    in
      if !(builtins.isAttrs edge && builtins.isString (edge.package or null))
      then invalid "${owner} has a dependency edge without a package"
      else
        {
          inherit (edge) package;
          extern-name =
            edge.extern-name or (
              if defaultName != null
              then defaultName
              else invalid "${owner} has an edge to ${edge.package} without an extern-name or library name"
            );
          kind = edge.kind or "normal";
        }
        // lib.optionalAttrs (edge ? target) {inherit (edge) target;};
    resolution = owner: record: let
      edges = map (expandEdge owner) (record.dependency-edges or []);
    in {
      features = record.features or [];
      dependencies = projection edges;
      dependency-edges = edges;
    };
    globals = lib.mapAttrs resolution rawPackages;
    variants = lib.mapAttrs (key: package: map (resolution key) (package.variants or [])) rawPackages;
    packages = lib.mapAttrs (key: package: builtins.removeAttrs package ["variants"] // globals.${key}) rawPackages;
    contextRecord = member: selected: key:
      if !(globals ? ${key})
      then invalid "context ${member} references unknown ${key}"
      else if selected ? ${key}
      then let
        index = selected.${key};
        available = variants.${key};
      in
        if builtins.isInt index && index >= 0 && index < builtins.length available
        then builtins.elemAt available index
        else invalid "context ${member} selects missing variant ${toString index} of ${key}"
      else globals.${key};
    decodeContext = member: context: let
      source = data.contexts.${context.selections} or null;
      selected =
        if !(context ? selections)
        then context.variants or {}
        else if data.version != 7 || context ? variants || source == null || source ? selections
        then invalid "invalid selections for ${member}"
        else source.variants or {};
      closure = builtins.genericClosure {
        startSet = [{key = member;}];
        operator = item: map (key: {inherit key;}) (contextRecord member selected item.key).dependencies;
      };
      listed =
        context.packages or (
          if data.version == 7
          then map (item: item.key) closure
          else invalid "missing packages in context ${member}"
        );
      records = lib.genAttrs listed (contextRecord member selected);
      outside = builtins.filter (key: !(records ? ${key})) (builtins.attrNames selected);
    in
      if builtins.length listed != builtins.length (builtins.attrNames records)
      then invalid "context ${member} lists a package more than once"
      else if outside != []
      then invalid "context ${member} selects a variant of ${builtins.head outside} outside its packages"
      else records;
  in
    data
    // {
      inherit packages;
      contexts = lib.mapAttrs decodeContext (data.contexts or {});
    };
in {
  inherit supportedVersions;

  decode = data:
    if builtins.elem (data.version or null) supportedVersions
    then expand data
    else invalid "expected version 5, 6 or 7";
}
