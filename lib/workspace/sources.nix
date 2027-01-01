{
  lib,
  pkgs ? null,
}: rec {
  # Read a member manifest from its raw (evaluation-time) crate directory.
  # Evaluation reads manifests from the flake snapshot; the filtered build
  # inputs are derived from this metadata.
  readManifest = crateDir:
    if builtins.pathExists (crateDir + "/Cargo.toml")
    then builtins.fromTOML (builtins.readFile (crateDir + "/Cargo.toml"))
    else {};

  # Cargo allows manifest paths to be written with a leading "./".
  normalizeRelPath = path: lib.removePrefix "./" path;

  # File names directly inside a directory, including symlinks (empty when
  # missing). Symlinked Rust sources are selected exactly like regular ones so
  # root-level entrypoints survive; `resolve` materializes their targets.
  directoryFiles = dir:
    if builtins.pathExists dir
    then
      builtins.attrNames (
        lib.filterAttrs (_name: type: type == "regular" || type == "symlink") (builtins.readDir dir)
      )
    else [];

  # Immediate child directory names of a directory (empty when missing).
  directories = dir:
    if builtins.pathExists dir
    then
      builtins.attrNames (
        lib.filterAttrs (_name: type: type == "directory") (builtins.readDir dir)
      )
    else [];

  # Root-level Rust module trees. A root-level entrypoint (lib.rs, main.rs,
  # build.rs) that declares `mod helpers;` resolves it to `helpers.rs` or
  # `helpers/mod.rs`; selecting the sibling directory keeps nested modules.
  # The same directory holds the submodules declared by `helpers.rs` itself.
  rootModuleDirs = crateDir:
    builtins.filter (
      name:
        builtins.pathExists (crateDir + "/${name}/mod.rs")
        || builtins.pathExists (crateDir + "/${name}.rs")
    ) (directories crateDir);

  # Rust source file names at the crate root (including symlinks).
  rootRustFiles = crateDir:
    builtins.filter (name: lib.hasSuffix ".rs" name) (directoryFiles crateDir);

  # `readDir` entry type of a crate-relative path, or null when it is missing.
  relativeEntryType = crateDir: rel: let
    parent = builtins.dirOf (crateDir + "/${rel}");
  in
    if builtins.pathExists parent
    then (builtins.readDir parent).${builtins.baseNameOf rel} or null
    else null;

  # Supported entrypoint paths whose filesystem entry is a symlink and whose
  # target resolves. Nix filesets preserve symlinks but cannot select their
  # targets, and evaluation cannot read link targets, so `resolve` streams
  # their dereferenced contents into the build source.
  symlinkEntrypoints = {
    crateDir,
    includeTests ? false,
    includeAllTargets ? false,
    manifest ? readManifest crateDir,
  }: let
    entrypoints = manifestEntrypoints manifest;
    candidates =
      entrypoints.production
      ++ (
        if includeTests
        then entrypoints.test
        else []
      )
      ++ lib.optionals includeAllTargets entrypoints.auxiliary
      ++ rootRustFiles crateDir;
  in
    builtins.filter (
      rel:
        relativeEntryType crateDir rel
        == "symlink"
        && builtins.pathExists (crateDir + "/${rel}")
    ) (lib.unique candidates);

  # Manifest-declared entrypoint paths, split by the builder phase that needs
  # them. Production compilation consumes libraries, binaries and build
  # scripts; test derivations additionally consume declared test targets.
  manifestEntrypoints = manifest: let
    libPath =
      if manifest ? lib && manifest.lib ? path
      then [manifest.lib.path]
      else [];
    binPaths =
      if manifest ? bin
      then map (bin: bin.path) (builtins.filter (bin: bin ? path) manifest.bin)
      else [];
    declaredPaths = section:
      if manifest ? ${section}
      then map (target: target.path) (builtins.filter (target: target ? path) manifest.${section})
      else [];
    testPaths = declaredPaths "test";
    buildPath =
      if manifest ? package && manifest.package ? build && builtins.isString manifest.package.build
      then [manifest.package.build]
      else [];
  in {
    production = map normalizeRelPath (libPath ++ binPaths ++ buildPath);
    test = map normalizeRelPath testPaths;
    # Examples and benchmarks, which only whole-target analyses compile.
    auxiliary = map normalizeRelPath (declaredPaths "example" ++ declaredPaths "bench");
  };

  testDirs = ["tests"];
  auxiliaryDirs = ["examples" "benches"];

  # Default compilation fileset for a member. The fileset is rooted at the
  # crate directory and preserves the crate-relative layout. It selects:
  #   * the member manifest and root-level Rust sources (including build.rs),
  #   * complete intentionally named source directories (src, tests),
  #   * root-level Rust module directories next to those sources,
  #   * the containing directory of every manifest-declared entrypoint,
  #   * crate-local asset directories consumed by the builders.
  # It never selects the crate directory as a whole, so a root package does
  # not absorb nested members or unrelated workspace trees. Nested member
  # directories passed via `excludeDirs` are removed from the result.
  defaultFileset = {
    crateDir,
    manifest ? readManifest crateDir,
    includeTests ? false,
    includeAllTargets ? false,
    assetDirs ? [],
    extraFileset ? null,
    excludeDirs ? [],
  }: let
    entrypoints = manifestEntrypoints manifest;
    declared =
      entrypoints.production
      ++ (
        if includeTests
        then entrypoints.test
        else []
      )
      ++ lib.optionals includeAllTargets entrypoints.auxiliary;
    # Root-level Rust files (lib.rs, main.rs, build.rs, declared root paths)
    # are selected individually; including their parent "." would absorb the
    # whole crate tree.
    rootRsFiles = rootRustFiles crateDir;
    rootDeclared = builtins.filter (path: builtins.dirOf path == ".") declared;
    declaredDirs =
      lib.unique (builtins.filter (dir: dir != ".") (map builtins.dirOf declared));
    readme = manifest.package.readme or false;
    localReadme =
      builtins.isString readme
      && !(lib.hasPrefix "/" readme)
      && !(builtins.elem ".." (lib.splitString "/" readme))
      && relativeEntryType crateDir readme == "regular";
    srcDir = crateDir + "/src";
    sourceDirs =
      lib.optionals includeTests testDirs
      ++ lib.optionals includeAllTargets auxiliaryDirs
      ++ ["assets" "static" "public"]
      ++ assetDirs;
    moduleDirs = rootModuleDirs crateDir;
    maybePath = path: lib.fileset.maybeMissing path;
    selection = lib.fileset.unions (
      [(maybePath (crateDir + "/Cargo.toml")) (maybePath srcDir)]
      ++ lib.optional localReadme (maybePath (crateDir + "/${readme}"))
      ++ map (name: maybePath (crateDir + "/${name}")) rootRsFiles
      ++ map (path: maybePath (crateDir + "/${path}")) rootDeclared
      ++ map (dir: maybePath (crateDir + "/${dir}")) declaredDirs
      ++ map (dir: maybePath (crateDir + "/${dir}")) sourceDirs
      ++ map (dir: maybePath (crateDir + "/${dir}")) moduleDirs
      ++ lib.optional (extraFileset != null) extraFileset
    );
    selected =
      if excludeDirs == []
      then selection
      else lib.fileset.difference selection (lib.fileset.unions (map maybePath excludeDirs));
    # Check the final selection. A second selection of src (e.g. lib.path)
    # can subsume a fileFilter inside the union. Nix preserves symlinks but
    # exposes no readlink primitive to distinguish absolute destinations.
    links =
      if builtins.pathExists srcDir
      then
        lib.fileset.toList (lib.fileset.intersection selected
          (lib.fileset.fileFilter (file: file.type == "symlink") srcDir))
      else [];
  in
    if links != []
    then throw "bloomery: unsupported symlink in src: ${toString (builtins.head links)}; use regular files or an explicit src override"
    else selected;

  # Accepted local inputs may be path values or context-bearing absolute
  # path strings. Both are isolated the same way.
  isLocalPath = value: builtins.isPath value || builtins.isString value;

  # An explicit source derivation is authoritative and is never re-filtered.
  # An explicit local path selects that subtree (not its enclosing flake
  # snapshot) and is materialized with a stable name so its store identity
  # depends only on content.
  materializeExplicitSource = src:
    if isLocalPath src
    then
      builtins.path {
        name = "source";
        path = src;
      }
    else src;

  # Materialize an explicit asset file or directory path, preserving its
  # original name so installed layout is unchanged. Derivations and
  # already-materialized trees pass through unchanged.
  materializeAsset = asset:
    if isLocalPath asset
    then
      builtins.path {
        name = assetName asset;
        path = asset;
      }
    else asset;

  # Natural installation name for an explicit asset. The name must be free of
  # string context so it cannot leak an enclosing snapshot into the store name
  # or the installed layout.
  assetName = asset:
    if builtins.isPath asset
    then baseNameOf (toString asset)
    else if builtins.isAttrs asset && asset ? name
    then asset.name
    else baseNameOf (builtins.unsafeDiscardStringContext (toString asset));

  # Independently materialize an optional workspace asset tree (assets,
  # static, public) so binary builders do not retain the raw workspace root.
  materializeOptionalTree = tree:
    if tree == null
    then null
    else if builtins.pathExists tree
    then
      builtins.path {
        name = "source";
        path = tree;
      }
    else null;

  # Materialize a build source whose symlinked supported entrypoints resolve.
  # The evaluation-time fileset already contains the symlinks; this copies the
  # dereferenced target contents to the link target paths so the tree is
  # self-contained without selecting the enclosing package root. Rust resolves
  # nested modules relative to the link location, so keeping the link and its
  # in-crate target preserves the effective module layout.
  materializeSymlinkEntrypoints = {
    crateDir,
    src,
    symlinks,
  }: let
    targets =
      map (
        rel: {
          inherit rel;
          content = builtins.path {
            path = crateDir + "/${rel}";
            name = "symlink-target";
          };
        }
      )
      symlinks;
  in
    pkgs.runCommand "source" {} ''
      mkdir -p "$out"
      cp -r ${src}/. "$out/"
      ${
        lib.concatMapStrings (target: ''
          link_target="$(readlink "$out/${target.rel}" || true)"
          if [ -n "$link_target" ] && [ "''${link_target#/}" = "$link_target" ]; then
            resolved_target="$(readlink -m "$(dirname "$out/${target.rel}")/$link_target")"
            case "$resolved_target" in
              "$out"/*)
                if [ ! -e "$resolved_target" ]; then
                  mkdir -p "$(dirname "$resolved_target")"
                  cp -r ${target.content} "$resolved_target"
                fi
                ;;
            esac
          fi
        '')
        targets
      }
    '';

  normalManifest = manifest: let
    strip = table: removeAttrs table ["dev-dependencies" "dev_dependencies"];
    targets = lib.filterAttrs (_: table: table != {}) (builtins.mapAttrs (_: strip) (manifest.target or {}));
    data =
      removeAttrs (strip manifest) ["target" "test" "example" "bench"]
      // lib.optionalAttrs (targets != {}) {target = targets;};
  in
    builtins.toFile "Cargo.toml" (import ../toml.nix {inherit lib;} data);

  # Preserve explicit paths in the library's module tree. Cargo reserves
  # src/bin and src/main.rs for binaries unless the library itself lives there.
  binaryPaths = crateDir: manifest: let
    library = builtins.head (libraryEntrypoints manifest);
    parent = builtins.dirOf library;
    shared = path: path == library || lib.hasPrefix "${path}/" library;
    conventional = builtins.filter (path: !(shared path)) ["src/main.rs" "src/bin"];
    separate = path:
      !(shared path)
      && !(lib.hasPrefix "${parent}/" path)
      && !(parent
        == "."
        && (builtins.dirOf path
          == "."
          || builtins.elem (builtins.head (lib.splitString "/" path)) (rootModuleDirs crateDir)));
    explicit = map (bin: normalizeRelPath bin.path) (builtins.filter (bin: bin ? path) (manifest.bin or []));
  in
    conventional ++ builtins.filter separate explicit;

  # Resolve the source trees for a member. Precedence is explicit src, then
  # explicit fileset, then the default member fileset. Test sources are the
  # common compilation selection plus integration-test/fixture inputs; an
  # explicit src derivation remains caller-owned. Library availability is
  # reported from the same effective selection. `src` is the build source:
  # default selections with symlinked entrypoints materialize their targets
  # into a derivation. `evalSrc` is the evaluation-readable selection used for
  # manifest and lock inspection, and equals `src` otherwise.
  resolve = {
    crateDir,
    manifest ? readManifest crateDir,
    sourceRoot ? crateDir,
    pinned ? false,
    override ? {},
    includeTests ? false,
    # Also select examples and benchmarks; implies `includeTests`.
    includeAllTargets ? false,
    testFileset ? null,
    excludeDirs ? [],
  }: let
    withTests = includeTests || includeAllTargets;
    hasExplicitSrc = override ? src && override.src != null;
    hasExplicitFileset = override ? fileset && override.fileset != null;
    assetDirs = override.assetDirs or [];
    testOnly = override.testOnlyFileset or null;
    testInputs =
      if testOnly == null
      then testFileset
      else lib.fileset.unions ([testOnly] ++ lib.optional (testFileset != null) testFileset);

    # Keep discovery independent of the exclusion, including targets that
    # are currently disabled by their required features.
    targets = (import ./cargo-targets.nix {inherit lib;}).discover {inherit crateDir manifest;};
    productionTargets = builtins.filter (target: builtins.elem target.kind ["lib" "proc-macro" "bin" "build"]) targets;
    protected = ["Cargo.toml"] ++ map (t: t.path) productionTargets ++ (override.buildScript.extraSources or []);
    conflict = lib.findFirst (name: filesetContains testOnly (crateDir + "/${name}")) null protected;

    # Pinned trees have stable identities. Preserve symlinks verbatim since
    # evaluation has no readlink primitive to inspect their destinations.
    defaultSelection =
      if pinned
      then
        lib.fileset.difference crateDir (lib.fileset.unions (map lib.fileset.maybeMissing
            (excludeDirs ++ [(crateDir + "/target") (crateDir + "/.git")])))
      else
        defaultFileset {
          inherit manifest;
          inherit crateDir includeAllTargets assetDirs excludeDirs;
          includeTests = withTests;
          extraFileset =
            if withTests
            then testInputs
            else null;
        };

    effectiveFileset =
      if withTests && testFileset != null
      then lib.fileset.unions [override.fileset testFileset]
      else override.fileset;

    defaultSymlinks = symlinkEntrypoints {
      inherit manifest;
      inherit crateDir includeAllTargets;
      includeTests = withTests;
    };

    selectionSrc =
      if hasExplicitSrc
      then materializeExplicitSource override.src
      else if hasExplicitFileset
      then
        lib.fileset.toSource {
          root = crateDir;
          fileset = effectiveFileset;
        }
      else let
        selected = lib.fileset.toSource {
          root = sourceRoot;
          fileset = defaultSelection;
        };
        suffix = lib.removePrefix (toString sourceRoot) (toString crateDir);
      in
        selected + suffix;

    materialize = tree: links:
      if links == []
      then tree
      else if pkgs == null
      then throw "bloomery: materializing symlinked entrypoints requires pkgs"
      else
        materializeSymlinkEntrypoints {
          inherit crateDir;
          src = tree;
          symlinks = links;
        };
    custom = hasExplicitSrc || hasExplicitFileset;
    src =
      if custom || pinned
      then selectionSrc
      else materialize selectionSrc defaultSymlinks;

    # Keep discovery on the complete tree. Builders install the projected
    # manifest separately so the original bytes never enter their inputs.
    paths = names: lib.fileset.unions (map (name: lib.fileset.maybeMissing (crateDir + "/${name}")) names);
    withoutManifest = lib.fileset.difference defaultSelection (paths ["Cargo.toml"]);
    normal =
      if testOnly == null
      then withoutManifest
      else lib.fileset.difference withoutManifest testOnly;
    tree = fileset:
      materialize (lib.fileset.toSource {
        root = crateDir;
        inherit fileset;
      })
      (builtins.filter (name: filesetContains fileset (crateDir + "/${name}")) defaultSymlinks);
    production =
      if custom
      then src
      else tree normal;
    bins = builtins.filter (name: builtins.pathExists (crateDir + "/${name}")) (binaryPaths crateDir manifest);
    library =
      if custom || !libraryAvailable || bins == []
      then production
      else tree (lib.fileset.difference normal (paths bins));
    script = path: let
      dir = builtins.dirOf (crateDir + "/${path}");
      modules = map (name: lib.fileset.maybeMissing (dir + "/${name}")) (rootRustFiles dir ++ rootModuleDirs dir);
      extra = map (name:
        if name == "" || lib.hasPrefix "/" name || builtins.elem ".." (lib.splitString "/" name)
        then throw "bloomery: buildScript.extraSources requires crate-relative paths: ${name}"
        else crateDir + "/${name}") (override.buildScript.extraSources or []);
      siblings = lib.fileset.intersection normal (lib.fileset.unions ([(crateDir + "/${path}")] ++ modules));
    in
      tree (lib.fileset.unions ([siblings] ++ extra));

    libraryAvailable =
      if hasExplicitSrc
      then
        (
          if isLocalPath override.src
          then hasLibrary {crateDir = override.src;}
          else hasLibrary {inherit crateDir;}
        )
      else if hasExplicitFileset
      then
        hasLibraryInFileset {
          inherit crateDir;
          fileset = effectiveFileset;
        }
      else
        hasLibraryInFileset {
          inherit crateDir;
          fileset = defaultSelection;
        };
  in
    if testOnly != null && (custom || pinned)
    then throw "bloomery: testOnlyFileset requires the default local member sources. Remove src or fileset and use a local workspace member."
    else if testOnly != null && conflict != null
    then throw "bloomery: testOnlyFileset overlaps production input ${conflict} in ${manifest.package.name or (baseNameOf crateDir)}"
    else {
      inherit src production library;
      buildMetadata = lib.optionalAttrs (!custom) (let
        manifestFile = normalManifest manifest;
      in {
        inherit manifestFile;
        installManifest = "cp ${manifestFile} Cargo.toml\n";
        scriptSrc = production;
        scriptCompileSrc = script;
      });
      evalSrc = selectionSrc;
      hasLibrary = libraryAvailable;
    };

  # Share the exact selection between check kinds when the broader
  # projection has no extra paths, entrypoints or explicit filesets.
  memberSources = member: testFileset: let
    inherit (member) crateDir override;
    manifest = readManifest crateDir;
    args = member // {inherit manifest;};
    entries = builtins.readDir crateDir;
    paths = manifestEntrypoints manifest;
    present = dirs: builtins.any (dir: entries ? ${dir}) dirs;
    production = resolve args;
    test =
      if testFileset == null && (override.testOnlyFileset or null) == null && paths.test == [] && !(present testDirs)
      then production
      else
        resolve (args
          // {
            inherit testFileset;
            includeTests = true;
          });
    all =
      if paths.auxiliary == [] && !(present auxiliaryDirs)
      then test
      else
        resolve (args
          // {
            inherit testFileset;
            includeAllTargets = true;
          });
  in {inherit production test all;};

  # Cargo pins the commit after #. Use its selector only to scope the fetch.
  parseGitSource = srcStr: let
    parts = lib.splitString "#" (lib.removePrefix "git+" srcStr);
    location = lib.splitString "?" (builtins.head parts);
    url = builtins.head location;
    rev = lib.concatStringsSep "#" (builtins.tail parts);
    query = lib.concatStringsSep "?" (builtins.tail location);
    # Cargo may encode slashes in hierarchical branch and tag names.
    selector = builtins.replaceStrings ["%2F" "%2f"] ["/" "/"] query;
    scope =
      if query == ""
      then {}
      else if lib.hasInfix "%" selector || lib.hasInfix "&" selector
      then {allRefs = true;}
      else if lib.hasPrefix "branch=" selector
      then {ref = "refs/heads/" + lib.removePrefix "branch=" selector;}
      else if lib.hasPrefix "tag=" selector
      then {ref = "refs/tags/" + lib.removePrefix "tag=" selector;}
      else if lib.hasPrefix "rev=refs/" selector
      then {ref = lib.removePrefix "rev=" selector;}
      # An opaque rev can be reachable only from a non-default branch.
      else {allRefs = true;};
  in
    {inherit url rev;} // scope;

  # Source selection and compilation must agree on the library entrypoint.
  libraryEntrypoints = manifest: let
    targets = import ./cargo-targets.nix {inherit lib;};
  in [(normalizeRelPath (targets.metadata {inherit manifest;}).libPath)];

  # Whether a fileset rooted at `crateDir` contains a path.
  filesetContains = fileset: path:
    lib.fileset.toList (lib.fileset.intersection fileset (lib.fileset.maybeMissing path)) != [];

  # Determine whether a member exposes a library entrypoint, honouring
  # manifest-declared library paths in addition to conventional locations.
  hasLibrary = {
    crateDir,
    manifest ? readManifest crateDir,
  }:
    builtins.any (path: builtins.pathExists (crateDir + "/${path}")) (libraryEntrypoints manifest);

  # Library availability in an explicit fileset follows selected membership: a
  # fileset that excludes every library entrypoint turns the member into a
  # binary-only crate.
  hasLibraryInFileset = {
    crateDir,
    fileset,
    manifest ? readManifest crateDir,
  }:
    builtins.any (path: filesetContains fileset (crateDir + "/${path}")) (libraryEntrypoints manifest);

  # Group the original paths once. Drop string context only in lookup keys.
  # Walking parents keeps /app and /app-extra separate and includes members
  # nested more than one level deep. attrValues preserves member name order.
  nestedMemberIndex = members: let
    key = dir: builtins.unsafeDiscardStringContext (toString dir);
    ancestors = member: dir: let
      parent = builtins.dirOf dir;
    in
      if parent == dir
      then []
      else [{inherit parent member;}] ++ ancestors member parent;
    byParent =
      lib.groupBy (row: row.parent)
      (lib.concatMap (member: ancestors member (key member)) (builtins.attrValues members));
  in
    builtins.mapAttrs (_: dir: map (row: row.member) (byParent.${key dir} or [])) members;

  # Paths of workspace members nested under another member directory. Default
  # selection must not absorb these even when a nested tree resembles a Rust
  # module directory.
  nestedMemberPaths = crateDir: members: let
    prefix = toString crateDir + "/";
  in
    builtins.filter (path: path != null) (
      lib.mapAttrsToList
      (_name: memberDir:
        if lib.hasPrefix prefix (toString memberDir)
        then memberDir
        else null)
      members
    );
}
