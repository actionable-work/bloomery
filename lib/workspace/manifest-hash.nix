# Match the compact, sorted JSON projection in cli/sync/src/manifest.rs.
workspace: manifest: let
  select = keys:
    builtins.intersectAttrs (builtins.listToAttrs (map (name: {
        inherit name;
        value = null;
      })
      keys));
  inherited = defaults:
    builtins.mapAttrs (key: value:
      if builtins.isAttrs value && value.workspace or false
      then [value (defaults.${key} or null)]
      else value);
  depKeys = ["dependencies" "dev-dependencies" "build-dependencies" "dev_dependencies" "build_dependencies"];
  dependencies = table: table // builtins.mapAttrs (_: inherited (workspace.dependencies or {})) (select depKeys table);
  package = select ["name" "version" "edition" "license" "license-file" "links" "build" "autobins" "autolib" "resolver"] (manifest.package or {});
  input =
    dependencies (select (depKeys ++ ["features" "lib" "bin"]) manifest)
    // {package = inherited (workspace.package or {}) package;}
    // (
      if manifest ? target
      then {target = builtins.mapAttrs (_: dependencies) manifest.target;}
      else {}
    );
in
  builtins.hashString "sha256" (builtins.toJSON input)
