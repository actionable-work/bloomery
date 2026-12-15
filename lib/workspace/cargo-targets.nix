# Cargo targets of a workspace member, read purely from its manifest and
# directory layout. Each target is
# `{ kind, name, path, harness, enabled, crateType?, doctest? }` where `kind`
# is lib, proc-macro, bin, test, example, bench, or build, `name` is the Rust
# crate name, `path` is crate-relative, `enabled` is false when the resolved
# features miss one of its `required-features`, `crateType` is `lib` for
# examples that declare no `bin` crate type and `bin` otherwise, and `doctest`
# says whether a library's documentation tests run.
{lib}: let
  crateName = name: lib.replaceStrings ["-"] ["_"] name;

  isDirectory = path: builtins.pathExists path && builtins.readFileType path == "directory";
  entries = path:
    if isDirectory path
    then builtins.readDir path
    else {};
  isFile = path: builtins.pathExists path && builtins.readFileType path != "directory";

  # Targets Cargo infers from `dir/*.rs` and `dir/*/main.rs`.
  inferred = crateDir: dir:
    lib.concatLists (lib.mapAttrsToList (
      entry: type:
        if type != "directory" && lib.hasSuffix ".rs" entry
        then [
          {
            name = lib.removeSuffix ".rs" entry;
            path = "${dir}/${entry}";
          }
        ]
        else if type == "directory" && isFile (crateDir + "/${dir}/${entry}/main.rs")
        then [
          {
            name = entry;
            path = "${dir}/${entry}/main.rs";
          }
        ]
        else []
    ) (entries (crateDir + "/${dir}")));

  # Path of an explicit target that names no `path`.
  defaultPath = crateDir: dir: packageName: kind: name: let
    candidates =
      lib.optional (kind == "bin" && name == packageName) "src/main.rs"
      ++ ["${dir}/${name}.rs" "${dir}/${name}/main.rs"];
  in
    lib.findFirst (path: isFile (crateDir + "/${path}")) null candidates;

  sections = {
    bin = {
      dir = "src/bin";
      auto = "autobins";
    };
    test = {
      dir = "tests";
      auto = "autotests";
    };
    example = {
      dir = "examples";
      auto = "autoexamples";
    };
    bench = {
      dir = "benches";
      auto = "autobenches";
    };
  };

  # Read local manifests from the evaluation tree, never from filtered or
  # generated build inputs. External target paths come from cargo metadata.
  metadata = {
    crateDir ? null,
    manifest ?
      if crateDir == null
      then {}
      else (import ./sources.nix {inherit lib;}).readManifest crateDir,
    locked ? {},
    workspacePackage ? {},
  }: let
    package = manifest.package or {};
    library = manifest.lib or {};
    declared = package.build or null;
    edition = package.edition or "2015";
    exists = path: crateDir != null && isFile (crateDir + "/${path}");
  in {
    edition =
      locked.edition or (
        if builtins.isAttrs edition
        then workspacePackage.edition
        else edition
      );
    libName = locked.lib-name or library.name or null;
    libPath = locked.lib-path or library.path or "src/lib.rs";
    crateTypes = locked.crate-types or library.crate-type or library.crate_type or [];
    procMacro = locked.proc-macro or locked.procMacro or library.proc-macro or library.proc_macro or false;
    links = locked.links or package.links or "";
    buildPath =
      if locked ? lib-path
      then locked.build-script or null
      else if builtins.isString declared
      then declared
      else if declared != false && (crateDir == null || exists "build.rs")
      then "build.rs"
      else null;
  };

  discover = {
    crateDir,
    manifest ? builtins.fromTOML (builtins.readFile (crateDir + "/Cargo.toml")),
    features ? [],
  }: let
    package = manifest.package or {};
    packageName = package.name or (baseNameOf (toString crateDir));
    # `dep/feature` and `dep?/feature` entries need the `dep` feature.
    requiredFeature = feature: lib.removeSuffix "?" (builtins.head (lib.splitString "/" feature));
    enabled = target: lib.all (feature: builtins.elem (requiredFeature feature) features) (target.required-features or []);

    sectionTargets = kind: let
      section = sections.${kind};
      explicit = map (target: let
        path =
          if target ? path
          then target.path
          else defaultPath crateDir section.dir packageName kind target.name;
      in {
        inherit kind path;
        name = crateName (target.name or (lib.removeSuffix ".rs" (baseNameOf target.path)));
        harness = target.harness or true;
        crateType =
          if kind == "example" && target ? crate-type && !(builtins.elem "bin" target.crate-type)
          then "lib"
          else "bin";
        enabled = enabled target;
      }) (builtins.filter (target: target ? name || target ? path) (manifest.${kind} or []));
      explicitPaths = map (target: target.path) explicit;
      mainBin = lib.optional (kind == "bin" && isFile (crateDir + "/src/main.rs")) {
        name = packageName;
        path = "src/main.rs";
      };
      automatic =
        if package.${section.auto} or true
        then mainBin ++ inferred crateDir section.dir
        else lib.optionals (explicit == []) mainBin;
      implicit = map (target: {
        inherit kind;
        inherit (target) path;
        name = crateName target.name;
        harness = true;
        crateType = "bin";
        enabled = true;
      }) (builtins.filter (target: !(builtins.elem target.path explicitPaths)) automatic);
    in
      builtins.filter (target: target.path != null) (explicit ++ implicit);

    libTable = manifest.lib or {};
    inputs = metadata {inherit crateDir manifest;};
    inherit (inputs) libPath buildPath;
    libraryTargets = lib.optional (libTable ? path || isFile (crateDir + "/${libPath}")) {
      kind =
        if inputs.procMacro
        then "proc-macro"
        else "lib";
      name = crateName (libTable.name or packageName);
      path = libPath;
      harness = libTable.harness or true;
      doctest = libTable.doctest or true;
      enabled = true;
    };

    buildTargets = lib.optional (buildPath != null) {
      kind = "build";
      name = "build_script_build";
      path = buildPath;
      harness = false;
      enabled = true;
    };
  in
    buildTargets
    ++ libraryTargets
    ++ lib.concatMap sectionTargets ["bin" "test" "example" "bench"];
in {
  inherit discover metadata;
}
