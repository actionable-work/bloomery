# Reads bloomery.lock data into the expanded shape the builders use: every
# package and context record carries `features`, `dependencies`, and complete
# `dependency-edges`.
#
# Versions 4 and 5 store each resolution once. Edges omit `extern-name` when it is
# the dependency's `lib-name` and `kind` when it is `normal`; `dependencies` is
# the edge projection; a context lists its packages and selects a package
# variant only where its resolution differs from the global record. Contexts
# share the decoded records, so a package resolved the same way in several
# contexts is one value. Version 3 is already expanded and passes through.
{lib}: let
  supportedVersions = [3 4 5];
  invalid = message: throw "bloomery: Invalid bloomery.lock: ${message}. Run 'bloomery sync' to regenerate it.";
  projection = edges: lib.sort builtins.lessThan (lib.unique (map (edge: edge.package) edges));

  decodeV4 = data: let
    rawPackages = data.packages or {};
    libNames = lib.mapAttrs (_: package: package.lib-name or null) rawPackages;
    expandEdge = owner: edge: let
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
      selected = context.variants or {};
      listed = context.packages or [];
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

  # Expand lock data; callers check `version` against supportedVersions first.
  decode = data:
    if builtins.elem (data.version or null) [4 5]
    then decodeV4 data
    else data;
}
