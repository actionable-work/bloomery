{
  root,
  lib,
}: let
  configPath = ".bloomery/config.toml";
  manifestPath = ".bloomery/docs.manifest.toml";
  readToml = path: builtins.fromTOML (builtins.readFile (root + "/${path}"));
  manifest = readToml manifestPath;
  specs = ".bloomery/" + ((readToml configPath).specs.dir or "specs");
  surfaces = map (surface: surface.path) (manifest.surfaces or []);

  # Include the whole subtree before the first wildcard so the checker
  # still discovers unregistered surfaces. Rust owns glob matching.
  prefix = pattern: let
    match = builtins.match "(([^?*/]+/)*)[^/]*[?*].*" pattern;
  in
    if match == null
    then pattern
    else lib.removeSuffix "/" (builtins.head match);
  roots = map prefix (manifest.roots or []);

  # Keep repository-relative link targets, including anchors outside the
  # manifest roots. Only match against tree entries, never open a link here.
  targets = surface: let
    file = root + "/${surface}";
    content =
      if builtins.pathExists file
      then builtins.readFile file
      else "";
    parts = builtins.split "[]][(][[:space:]<]*([^#)>[:space:]]+)" content;
  in
    map (match: lib.removeSuffix "/" (lib.removePrefix "./" (builtins.head match)))
    (builtins.filter builtins.isList parts);
  files = [configPath manifestPath] ++ surfaces ++ lib.concatMap targets surfaces;
  below = parent: child: parent == "" || parent == child || lib.hasPrefix (parent + "/") child;
in
  builtins.path {
    name = "docs-consistency";
    path = root;
    filter = path: type: let
      relative = lib.removePrefix (toString root + "/") path;
    in
      builtins.elem relative files
      || lib.any (parent: below parent relative) roots
      || (type
        == "directory"
        && (
          lib.any (below relative) (files ++ roots ++ [specs])
          # Feature discovery only enumerates the area and feature names.
          || (below specs relative && lib.length (lib.splitString "/" (lib.removePrefix (specs + "/") relative)) <= 2)
        ));
  }
