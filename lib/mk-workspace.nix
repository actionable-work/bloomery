{
  pkgs,
  lib ? pkgs.lib,
  cratesIoIndex ? null,
  tools ? import ./builders/build-tools.nix {inherit pkgs;},
  # Optional treefmt-nix input used to build the default formatter output.
  treefmtNix ? null,
  # Seam for the pinned-Git fetch so source-isolation tests can exercise the
  # production selection and build branch against a deterministic local tree.
  gitFetch ? builtins.fetchGit,
}: let
  builders = import ./builders {inherit pkgs lib tools;};
  workspace = import ./workspace {inherit pkgs lib;};
  naming = import ./workspace/dependency-bindings.nix {inherit lib;};
  lockFormat = import ./workspace/lock-format.nix {inherit lib;};
  targetCondition = import ./workspace/target-condition.nix {inherit lib;};
  profileMod = import ./profile {inherit lib;};
  defaultOverrides = import ./overrides {inherit pkgs lib;};
  optionsMod = import ./workspace/options.nix {inherit pkgs lib;};
  formattersMod = import ./formatters.nix {inherit pkgs lib treefmtNix;};
in
  rawArgs: let
    cfg = optionsMod.evalWorkspaceOptions rawArgs;

    root = cfg.root;
    cargoLock = cfg.source.cargoLock;
    cargoToml = cfg.source.cargoToml;
    cargoTomlPath = cargoToml;
    hasCargo = builtins.pathExists cargoToml;
    bloomeryLock = cfg.source.bloomeryLock;
    workspaceMembers = cfg.source.members;

    rustc = cfg.toolchain.rustc;
    clippy = cfg.toolchain.clippy;
    cargo = cfg.toolchain.cargo;
    mold = cfg.toolchain.mold;
    lld = cfg.toolchain.lld;
    defaultLinker =
      if cfg.toolchain.linker == "system"
      then null
      else cfg.toolchain.linker;
    stdenv = cfg.toolchain.stdenv;

    # Extra flags never carry codegen settings; profiles own those.
    extraRustcFlags = profileMod.checkExtraFlags "build.flags.rustc" cfg.flags.rustc;
    extraTestFlags = profileMod.checkExtraFlags "build.flags.test" cfg.flags.test;
    extraClippyFlags = profileMod.checkExtraFlags "build.flags.clippy" cfg.flags.clippy;
    docRustdocFlags = cfg.flags.doc;
    doctestRustdocFlags = cfg.flags.doctest;

    profile = cfg.profile;
    profileDev = cfg.profileDev;
    profileTest = cfg.profileTest;
    checkProfile = cfg.checks.profile;
    profileName = cfg.profileName;
    createLibPackages =
      if cfg.libPackages != null
      then cfg.libPackages
      else if cfg.packages.createLib != null
      then cfg.packages.createLib
      else cfg.createLibPackages;
    createDevPackages =
      if cfg.devPackages != null
      then cfg.devPackages
      else if cfg.packages.createDev != null
      then cfg.packages.createDev
      else cfg.createDevPackages;
    unifyFeatures = cfg.build.unify;
    featureIndex =
      if cfg.features.cratesIoIndex != null
      then cfg.features.cratesIoIndex
      else cratesIoIndex;
    throwOnOutOfDate = cfg.checks.throwOnOutOfDate;
    includePackageChecks = cfg.checks.includePackageChecks;
    workspaceDependencies = cfg.checks.workspaceDependencies;
    noDefaultFeatures = cfg.checks.noDefaultFeatures;
    unusedDependencyChecksEnabled = cfg.checks.unusedDependencies.compiler;
    unusedDependencyExceptions = cfg.checks.unusedDependencies.exceptions;
    dependencyPolicyChecksEnabled =
      cfg.checks.enable
      && (
        cfg.checks.yanked.enable || cfg.checks.vulnerabilities.enable || cfg.checks.licenses.enable || cfg.checks.bans.enable
      );
    vulnerabilityChecksEnabled = cfg.checks.enable && cfg.checks.vulnerabilities.enable;

    formatterResult =
      if treefmtNix == null
      then null
      else
        formattersMod.build {
          config = {rustfmt.enable = hasCargo;} // cfg.formatters;
          extraFormatters = cfg.extraFormatters;
        };

    treefmtCheckResult =
      if formatterResult == null
      then null
      else let
        source = formattersMod.checkSource {
          inherit root;
          formatterConfig = formatterResult.treefmt;
        };
      in {
        inherit source;
        check = formatterResult.treefmt.build.check source;
      };
    treefmtCheck =
      if treefmtCheckResult == null
      then {}
      else {"core:treefmt-check" = treefmtCheckResult.check;};

    # Discover every workspace member. source.members selects which members
    # generate outputs; unselected members remain available as dependency
    # sources for selected members. Unknown member names are evaluation errors
    # so a partial build cannot silently drop a requested member.
    discoveredWorkspaceMembers = workspace.discoverWorkspaceCrates {
      inherit root cargoTomlPath;
      lockedByName =
        if builtins.pathExists cargoLock
        then parsed.byName
        else null;
    };
    selectedWorkspaceMembers =
      if workspaceMembers != null
      then let
        missingMembers = builtins.filter (name: !(discoveredWorkspaceMembers ? ${name})) workspaceMembers;
      in
        if missingMembers != []
        then throw "bloomery: source.members lists unknown workspace members: ${lib.concatStringsSep ", " missingMembers}"
        else lib.filterAttrs (name: _: builtins.elem name workspaceMembers) discoveredWorkspaceMembers
      else discoveredWorkspaceMembers;
    healthSources = workspace.healthSources {
      inherit root;
      cargoTomlPath = cargoToml;
      members = workspaceMembers;
    };

    # Support colocated overrides.nix files next to member Cargo.toml files
    loadColocatedOverride = crateDir: let
      overridePath = crateDir + "/overrides.nix";
    in
      if builtins.pathExists overridePath
      then let
        imported = import overridePath;
      in
        if builtins.isFunction imported
        then let
          fnArgs = builtins.functionArgs imported;
          availableArgs = {inherit pkgs lib;};
          passedArgs =
            if fnArgs == {}
            then availableArgs
            else builtins.intersectAttrs fnArgs availableArgs;
        in
          imported passedArgs
        else imported
      else {};

    colocatedOverrides = lib.mapAttrs (_cname: crateDir: loadColocatedOverride crateDir) discoveredWorkspaceMembers;

    mergeTestOverrides = a: b: {
      runTools = lib.unique ((a.runTools or []) ++ (b.runTools or []));
      runEnv = (a.runEnv or {}) // (b.runEnv or {});
      separateRuns =
        if b.separateRuns or null != null
        then b.separateRuns
        else a.separateRuns or null;
      singleProgram =
        if b.singleProgram or null != null
        then b.singleProgram
        else a.singleProgram or null;
      parallelIntegrationTests =
        if b.parallelIntegrationTests or null != null
        then b.parallelIntegrationTests
        else a.parallelIntegrationTests or null;
      timeoutSeconds =
        if b.timeoutSeconds or null != null
        then b.timeoutSeconds
        else a.timeoutSeconds or null;
      nativeBuildInputs = (a.nativeBuildInputs or []) ++ (b.nativeBuildInputs or []);
      buildInputs = (a.buildInputs or []) ++ (b.buildInputs or []);
      env = (a.env or {}) // (b.env or {});
      fileset =
        if b ? fileset && b.fileset != null
        then b.fileset
        else a.fileset or null;
    };

    mergeOptimizeOverrides = a: b: {
      nativeBuildInputs = (a.nativeBuildInputs or []) ++ (b.nativeBuildInputs or []);
      buildInputs = (a.buildInputs or []) ++ (b.buildInputs or []);
      env = (a.env or {}) // (b.env or {});
      fileset =
        if b ? fileset && b.fileset != null
        then b.fileset
        else a.fileset or null;
    };

    mergeOverrides = a: b: let
      mergedFeats =
        if b ? features && b.features != null
        then b.features
        else if a ? features && a.features != null
        then a.features
        else null;
    in
      lib.removeAttrs
      (a
        // b
        // {
          nativeBuildInputs = (a.nativeBuildInputs or []) ++ (b.nativeBuildInputs or []);
          buildInputs = (a.buildInputs or []) ++ (b.buildInputs or []);
          runtimeDependencies = (a.runtimeDependencies or []) ++ (b.runtimeDependencies or []);
          buildScript.extraSources = lib.unique ((a.buildScript.extraSources or []) ++ (b.buildScript.extraSources or []));
          assetDirs = lib.unique ((a.assetDirs or []) ++ (b.assetDirs or []));
          rustcFlags = (a.rustcFlags or []) ++ (b.rustcFlags or []);
          rustdocFlags = (a.rustdocFlags or []) ++ (b.rustdocFlags or []);
          env = (a.env or {}) // (b.env or {});
          profile = (a.profile or {}) // (b.profile or {});
          profileDev = (a.profileDev or {}) // (b.profileDev or {});
          src =
            if b ? src && b.src != null
            then b.src
            else a.src or null;
          fileset =
            if b ? fileset && b.fileset != null
            then b.fileset
            else a.fileset or null;
          testOnlyFileset =
            if b ? testOnlyFileset && b.testOnlyFileset != null
            then b.testOnlyFileset
            else a.testOnlyFileset or null;
          test = mergeTestOverrides (a.test or {}) (b.test or {});
          optimize = mergeOptimizeOverrides (a.optimize or {}) (b.optimize or {});
        })
      ["features"]
      // lib.optionalAttrs (mergedFeats != null) {
        features = mergedFeats;
      };

    allOverrideNames = lib.unique (
      (builtins.attrNames defaultOverrides)
      ++ (builtins.attrNames colocatedOverrides)
      ++ (builtins.attrNames cfg.overrides)
    );

    effectiveOverrides = lib.genAttrs allOverrideNames (
      name: let
        defOvr = defaultOverrides.${name} or {};
        colocOvr = colocatedOverrides.${name} or {};
        userOvr = cfg.overrides.${name} or {};
      in
        mergeOverrides (mergeOverrides defOvr colocOvr) userOvr
    );

    resolveOverride = nameOrId: let
      hyphenName = lib.replaceStrings ["_"] ["-"] nameOrId;
      underscoreName = lib.replaceStrings ["-"] ["_"] nameOrId;
      variants = lib.filter (key: (effectiveOverrides.${key} or {}) != {}) (lib.unique [nameOrId hyphenName underscoreName]);
    in
      lib.foldl' (acc: key: mergeOverrides acc effectiveOverrides.${key}) {} variants;

    # Source scans and check builders share the same merged member override.
    memberOverrides = builtins.mapAttrs (name: _: resolveOverride name) discoveredWorkspaceMembers;
    getOverride = nameOrId: memberOverrides.${nameOrId} or (resolveOverride nameOrId);

    getCrateOverride = id: name: let
      byId = getOverride id;
    in
      if byId != {}
      then byId
      else getOverride name;

    testOverridesFor = nameOrId: let
      base = getOverride nameOrId;
      test = base.test or {};
    in
      base
      // {
        nativeBuildInputs = (base.nativeBuildInputs or []) ++ (test.nativeBuildInputs or []);
        buildInputs = (base.buildInputs or []) ++ (test.buildInputs or []);
        env = (base.env or {}) // (test.env or {});
      };

    getTestFileset = nameOrId: (getOverride nameOrId).test.fileset or null;

    nestedMembers = workspace.sources.nestedMemberIndex discoveredWorkspaceMembers;

    memberSources =
      builtins.mapAttrs (name: crateDir:
        workspace.sources.memberSources {
          inherit crateDir;
          override = getOverride name;
          excludeDirs = nestedMembers.${name};
        } (getTestFileset name))
      discoveredWorkspaceMembers;
    memberSourceInfo = builtins.mapAttrs (_: info: info.production) memberSources;
    testMemberSourceInfo = builtins.mapAttrs (_: info: info.test) memberSources;
    discoveredMembers = lib.mapAttrs (_: info: info.evalSrc) memberSourceInfo;
    # `src` is the build source; it may materialize symlinked entrypoint
    # targets, so evaluation keeps using `discovered*` (the `evalSrc` trees).
    # Feature unification can affect any member. Keep discovery and the shell
    # evaluable, but require the failing lock check before compiling any member.
    staleManifests = lockManifest != null && lockManifest.hasStaleManifest;
    checkedSource = src:
      if staleManifests
      then workspaceLockCheck."workspace:lock"
      else src;
    buildMembers = lib.mapAttrs (_: info: checkedSource info.production) memberSourceInfo;
    libraryMembers = lib.mapAttrs (_: info: checkedSource info.library) memberSourceInfo;
    buildTestMembers = lib.mapAttrs (_: info: checkedSource info.src) testMemberSourceInfo;
    memberHasLib = name: (memberSourceInfo.${name} or {}).hasLibrary or false;
    testMemberHasLib = name: (testMemberSourceInfo.${name} or {}).hasLibrary or false;
    memberHasBuildScript = name: (memberMetadata.${name}.buildPath or null) != null;
    memberMetadata =
      lib.mapAttrs (name: src:
        cargoTargets.metadata {
          crateDir =
            if lib.isDerivation src
            then discoveredWorkspaceMembers.${name}
            else src;
          workspacePackage = rootToml.workspace.package or {};
        })
      discoveredMembers;

    builderCrate = builders.buildCrateWith {inherit rustc stdenv mold lld defaultLinker;};
    builderBin = builders.buildBinWith {inherit rustc stdenv mold lld defaultLinker;};
    builderTest = builders.testCrateWith {inherit rustc stdenv mold lld defaultLinker;};
    builderOptimize = builders.optimizeBinWith {inherit rustc stdenv mold lld defaultLinker;};
    builderClippy = builders.clippyCrateWith {inherit rustc clippy stdenv mold lld defaultLinker;};
    builderCheck = builders.checkCrateWith {inherit rustc stdenv mold lld defaultLinker;};
    builderDoc = builders.docCrateWith {inherit rustc stdenv mold lld defaultLinker;};
    builderDocTest = builders.doctestCrateWith {inherit rustc stdenv mold lld defaultLinker;};
    builderUnusedDependencies = builders.unusedDependenciesCheckWith {inherit rustc stdenv mold lld defaultLinker;};
    cargoTargets = import ./workspace/cargo-targets.nix {inherit lib;};
    doctestScan = import ./workspace/doctests.nix {inherit lib;};
    memberScans =
      lib.mapAttrs (name: _: let
        testOnlyFileset = (getOverride name).testOnlyFileset or null;
      in
        if testOnlyFileset == null
        then doctestScan
        else import ./workspace/doctests.nix {inherit lib testOnlyFileset;})
      discoveredWorkspaceMembers;
    # A library crate gets a doctest check only when its sources may hold
    # documentation tests; a scan that is unsure keeps the check. A replaced
    # source (`override.src`) is not the tree that is scanned, so it is never
    # judged. Macros of other workspace crates can generate examples, so a
    # crate that depends, directly or not, on a workspace procedural macro or
    # on an exported macro that may add examples keeps the check.
    # Macros of crates outside the workspace are the one known gap; `checks.alwaysDoctests` and the
    # `alwaysDoctest` override keep the check for the workspace or one crate.
    workspaceIds = lib.listToAttrs (map (pkg: lib.nameValuePair pkg.id pkg) parsed.workspacePackages);
    # Judged once per crate: many crates share the same dependencies.
    sourceScans =
      lib.mapAttrs (_: pkg:
        memberScans.${pkg.name}.scanCrate {
          crateDir = discoveredWorkspaceMembers.${pkg.name};
          libPath = memberMetadata.${pkg.name}.libPath;
        })
      workspaceIds;
    carriesMacros =
      lib.mapAttrs (_: pkg: let
        crateDir = discoveredWorkspaceMembers.${pkg.name} or null;
      in
        ((memberMetadata.${pkg.name} or {}).procMacro or true)
        || crateDir == null
        || lib.isDerivation crateDir
        || ((getOverride pkg.name).src or null) != null
        || (sourceScans.${pkg.id}.doctest != null && sourceScans.${pkg.id}.exports))
      workspaceIds;
    # Many library closures visit the same member. Resolve and filter
    # its outgoing edges once, including when checking for macro providers.
    workspaceEdgeTargets =
      builtins.mapAttrs (id: _:
        builtins.concatMap (
          edge:
            if workspaceIds ? ${edge.package}
            then [{key = edge.package;}]
            else []
        ) (edgesFor id id))
      workspaceIds;
    # The workspace crates `id` depends on, directly or not, besides itself.
    workspaceClosures =
      lib.mapAttrs (id: _:
        builtins.filter (key: key != id) (map (node: node.key) (builtins.genericClosure {
          startSet = [{key = id;}];
          operator = node: workspaceEdgeTargets.${node.key};
        })))
      workspaceIds;
    workspaceClosure = id: workspaceClosures.${id};
    dependsOnMacros = id: builtins.any (dep: carriesMacros.${dep}) (workspaceClosure id);
    doctestReason = wpkg: let
      name = wpkg.name;
      override = getOverride name;
      local = sourceScans.${wpkg.id}.doctest;
    in
      if cfg.checks.alwaysDoctests
      then "alwaysDoctests"
      else if override.alwaysDoctest or false
      then "alwaysDoctest"
      else if lib.isDerivation discoveredWorkspaceMembers.${name} || (override.src or null) != null
      then "replaced source"
      else if local != null
      then local
      else if dependsOnMacros wpkg.id
      then "workspace macro dependency"
      else null;
    doctestReasons =
      lib.listToAttrs (map (wpkg: lib.nameValuePair wpkg.name (doctestReason wpkg))
        (builtins.filter (wpkg: memberHasLib wpkg.name) selectedWorkspacePackages));
    builderLockCheck = import ./workspace/lock-check.nix {inherit pkgs lib;};
    builderManifestCheck = import ./workspace/manifest-check.nix {inherit pkgs lib;};
    dependencyPolicy = import ./workspace/dependency-policy.nix {inherit lib;};

    mkCheckName = crateName: checkType: "${crateName}:${checkType}";

    parsed = workspace.parseLock (
      if hasCargo
      then {lockFile = cargoLock;}
      else {lockContent = "";}
    );

    # Workspace members whose outputs are generated. Unselected members stay in
    # the crate graph as dependency sources only.
    namedPackage = pkg: let
      locked =
        if lockManifest != null
        then lockManifest.packages.${pkg.id} or {}
        else {};
      metadata =
        if pkg.isWorkspace && memberMetadata ? ${pkg.name}
        then let
          local = memberMetadata.${pkg.name};
        in
          local
          // lib.optionalAttrs (!staleManifests) memberSourceInfo.${pkg.name}.buildMetadata
          // {
            edition = locked.edition or local.edition;
            procMacro = locked.proc-macro or locked.procMacro or local.procMacro;
            libName = locked.lib-name or local.libName;
          }
        else if pkg.isWorkspace
        then
          cargoTargets.metadata {
            inherit locked;
            crateDir = resolveCrateSrc pkg;
          }
        else if locked ? lib-path && locked ? edition
        then cargoTargets.metadata {inherit locked;}
        else throw "bloomery: missing target metadata for ${pkg.id} in bloomery.lock. Run 'bloomery sync' to resolve external targets.";
      inherit (metadata) libName;
    in
      pkg
      // {
        crateName =
          if libName != null
          then libName
          else lib.replaceStrings ["-"] ["_"] pkg.name;
        inherit libName metadata;
        inherit (metadata) procMacro;
      };
    selectedWorkspacePackages = map namedPackage (builtins.filter (pkg: selectedWorkspaceMembers ? ${pkg.name}) parsed.workspacePackages);

    # Load and validate bloomery.lock if available
    lockName =
      if builtins.isPath bloomeryLock || builtins.isString bloomeryLock
      then toString bloomeryLock
      else "<inline>";
    lockManifest =
      if !hasCargo
      then null
      else if bloomeryLock == null && dependencyPolicyChecksEnabled
      then throw "bloomery: Dependency policy checks require bloomery.lock. Run 'bloomery sync' to generate it."
      else if bloomeryLock != null
      then let
        lockData =
          if builtins.isAttrs bloomeryLock
          then bloomeryLock
          else if builtins.isPath bloomeryLock || builtins.isString bloomeryLock
          then builtins.fromTOML (builtins.readFile bloomeryLock)
          else throw "bloomery: Invalid bloomeryLock argument: expected path or attribute set.";
        expectedHash = builtins.hashString "sha256" (lib.replaceStrings ["\r\n"] ["\n"] (builtins.readFile cargoLock));
        manifestHash = import ./workspace/manifest-hash.nix (rootToml.workspace or {});
        stale =
          lib.findFirst (member:
            (lockData.manifest-hashes.${member.package.name} or null) != manifestHash member)
          null (map workspace.sources.readManifest (builtins.attrValues discoveredWorkspaceMembers));
        actualHash = lockData."cargo-lock-hash" or lockData.cargo_lock_hash or null;
      in
        if !(builtins.elem (lockData.version or null) lockFormat.supportedVersions)
        then throw "bloomery: Unsupported bloomery.lock version in '${lockName}'; expected version 5, 6 or 7. Run 'bloomery sync' to regenerate it."
        else if throwOnOutOfDate && stale != null
        then throw "bloomery: ${stale.package.name} manifest changed since bloomery.lock was generated; run bloomery sync"
        else if dependencyPolicyChecksEnabled && actualHash != expectedHash
        then throw "bloomery: Dependency policy checks require bloomery.lock to match Cargo.lock. Run 'bloomery sync' to update it."
        else if throwOnOutOfDate && actualHash != null && actualHash != expectedHash
        then throw "bloomery: Lock manifest '${lockName}' is out of date with '${toString cargoLock}'. Run 'bloomery sync' to update it."
        else (naming.validate (lockFormat.decode lockData)) // {hasStaleManifest = stale != null;}
      else null;

    # Resolve the global feature view; member contexts use separate seeds below.
    resolvedFeatures =
      if lockManifest != null
      then let
        pkgsMap = lockManifest.packages or {};
        featMap = lib.mapAttrs (_pkgId: pdata: pdata.features or []) pkgsMap;
        depMap = lib.mapAttrs (_pkgId: pdata: pdata.dependencies or []) pkgsMap;
        expandedFeats =
          lib.foldl' (
            acc: pkgId: let
              pkg = parsed.byId.${pkgId} or null;
              cname =
                if pkg != null
                then pkg.name
                else pkgId;
              feats = featMap.${pkgId} or [];
            in
              acc
              // {
                "${pkgId}" = feats;
                "${cname}" = feats;
              }
          )
          featMap (builtins.attrNames featMap);
      in
        expandedFeats
        // {
          __activeDeps = depMap;
        }
      else if featureIndex != null
      then
        workspace.resolveFeatures {
          inherit root cargoTomlPath discoveredMembers;
          cratesIoIndex = featureIndex;
          lockPackages = parsed.packages;
        }
      else throw "bloomery: Lock manifest '${toString (root + "/bloomery.lock")}' not found. Please run 'bloomery sync' to generate it.";

    # Compilation profiles. Each layer overrides the previous one field by
    # field: Bloomery defaults, then Cargo.toml [profile.*], then explicit
    # options. The test profile inherits the dev profile.
    rootToml =
      if hasCargo
      then builtins.fromTOML (builtins.readFile cargoTomlPath)
      else {};
    tomlProfileNamed = name: rootToml.profile.${name} or {};
    tomlProfile =
      if rootToml ? profile && rootToml.profile ? ${profileName}
      then rootToml.profile.${profileName}
      else tomlProfileNamed "release";
    baseReleaseProfile = {optLevel = 3;};
    baseDevProfile = {
      optLevel = 0;
      lto = "off";
      codegenUnits = 256;
      debuginfo = 2;
    };
    baseTestProfile = {debuginfo = "line-tables-only";};
    devProfileLayers = [baseDevProfile (tomlProfileNamed "dev") profileDev];
    effectiveBinaryProfile = profileMod.mergeProfiles [baseReleaseProfile tomlProfile profile];
    effectiveDevBinaryProfile = profileMod.mergeProfiles devProfileLayers;
    effectiveTestProfile = profileMod.mergeProfiles (devProfileLayers ++ [baseTestProfile (tomlProfileNamed "test") profileTest]);

    # rustc flags for crates compiled with each profile.
    releaseCrateRustcFlags = profileMod.profileToCrateRustcFlags effectiveBinaryProfile ++ extraRustcFlags;
    devCrateRustcFlags = profileMod.profileToCrateRustcFlags effectiveDevBinaryProfile ++ extraRustcFlags;
    testCrateRustcFlags = profileMod.profileToCrateRustcFlags effectiveTestProfile ++ extraRustcFlags;

    # Only descend through actual directories within the pinned checkout.
    fetchGitCrate = pkg: let
      fetchArgs = workspace.sources.parseGitSource pkg.source;
      inherit (fetchArgs) url rev;
      subdir = lockManifest.packages.${pkg.id}.git-subdir or null;
      fail = reason: throw "bloomery: Git package ${pkg.name} from ${url}${lib.optionalString (rev != "") " at ${rev}"}: ${reason}; run bloomery sync";
      # fetchGit returns an attrset, while filesets require a path.
      repo = /. + builtins.unsafeDiscardStringContext (toString (gitFetch fetchArgs));
      parts =
        if subdir == "."
        then []
        else lib.splitString "/" subdir;
      descend = dir: part:
        if (builtins.readDir dir).${part} or null == "directory"
        then dir + "/${part}"
        else fail "missing directory '${subdir}'";
      crateDir = lib.foldl' descend repo parts;
      manifest = workspace.sources.readManifest crateDir;
      # A Git checkout can contain a workspace below the repository root.
      membersAt = dir:
        if (workspace.sources.readManifest dir) ? workspace
        then workspace.discoverWorkspaceCrates {root = dir;}
        else if dir == repo
        then {}
        else membersAt (builtins.dirOf dir);
    in
      if rev == ""
      then fail "missing locked Git revision in Cargo.lock"
      else if !builtins.isString subdir || builtins.any (part: builtins.elem part ["" "." ".."]) parts
      then fail "missing or invalid git-subdir in bloomery.lock"
      else if (manifest.package.name or null) != pkg.name
      then fail "missing or mismatched ${subdir}/Cargo.toml"
      else
        (workspace.sources.resolve {
          inherit crateDir;
          override = getCrateOverride pkg.id pkg.name;
          pinned = true;
          sourceRoot = repo;
          excludeDirs = workspace.sources.nestedMemberPaths crateDir (membersAt crateDir);
        }).src;

    # Select the source for a locked package.
    resolveCrateSrc = pkg:
      if pkg.isWorkspace
      then libraryMembers.${pkg.name} or (throw "Workspace crate '${pkg.name}' path not found in workspace")
      else if pkg.isRegistry
      then
        pkgs.fetchurl {
          name = "${pkg.name}-${pkg.version}.crate";
          url = "https://static.crates.io/crates/${pkg.name}/${pkg.name}-${pkg.version}.crate";
          sha256 = pkg.checksum;
        }
      else if pkg.isGit
      then fetchGitCrate pkg
      else throw "Unsupported source for package ${pkg.name}: ${builtins.toString pkg.source}";

    edgesFor = rootId: package:
      if rootId != null && !unifyFeatures && lockContexts ? ${rootId}
      then lockContexts.${rootId}.${package}.dependency-edges
      else if lockManifest != null
      then lockManifest.packages.${package}.dependency-edges
      else resolvedFeatures.__activeEdges.${package} or [];
    selectEdges = platform: kinds: edges:
      naming.select {
        inherit platform kinds edges;
        matches = targetCondition.matches;
      };
    bindingsFor = resolver: edges:
      map (edge: {
        dependency = resolver edge.package;
        externName = edge.extern-name or null;
      })
      edges;
    bindingInputs = bindings: lib.unique (map (binding: binding.dependency) bindings);
    hostPlatform = stdenv.buildPlatform;
    targetPlatform = stdenv.hostPlatform;
    nativeBuild = hostPlatform.system == targetPlatform.system;
    builderHostCrate =
      if nativeBuild
      then builderCrate
      else
        (import ./builders {
          pkgs = pkgs.buildPackages;
          inherit lib tools;
        }).buildCrateWith {defaultLinker = null;};

    # Build one crate node from a resolved entry.
    mkCrateNode = {
      key,
      package,
      features ? null,
      rustFlags,
      scriptProfile ? "release",
      resolveDep,
      variantName ? null,
      edges ? null,
      resolveHostDep ? (dep: globalHostCrates.${dep}),
      hostUnit ? false,
    }: let
      pkg = namedPackage (parsed.byId.${package} or (throw "Bloomery build node '${key}' references unknown package '${package}'"));
      pkgLock =
        if lockManifest != null
        then (lockManifest.packages.${package} or {})
        else {};
      cOverride = getCrateOverride package pkg.name;
      pkgFeatures =
        if cOverride ? features
        then cOverride.features
        else if features != null
        then features
        else if pkgLock ? features
        then pkgLock.features
        else if resolvedFeatures ? ${package}
        then resolvedFeatures.${package}
        else if resolvedFeatures ? ${pkg.name}
        then resolvedFeatures.${pkg.name}
        else if resolvedFeatures ? ${pkg.crateName}
        then resolvedFeatures.${pkg.crateName}
        else ["default"];
      resolvedEdges =
        if edges != null
        then edges
        else edgesFor null package;
      isProcMacro = pkg.procMacro;
      forHost = hostUnit || isProcMacro;
      platform =
        if forHost
        then hostPlatform
        else targetPlatform;
      targetEdges = selectEdges platform ["normal"] resolvedEdges;
      buildEdges = selectEdges hostPlatform ["build"] resolvedEdges;
      resolveTarget =
        if forHost
        then resolveHostDep
        else resolveDep;
      dependencyBindings = bindingsFor resolveTarget targetEdges;
      buildScriptBindings = bindingsFor resolveHostDep buildEdges;
      build =
        if forHost
        then builderHostCrate
        else builderCrate;
    in
      build {
        inherit pkg dependencyBindings buildScriptBindings;
        src = resolveCrateSrc pkg;
        dependencies = bindingInputs dependencyBindings;
        buildScriptDependencies = bindingInputs buildScriptBindings;
        override = cOverride;
        features = pkgFeatures;
        defaultRustcFlags = rustFlags;
        inherit variantName scriptProfile;
      };

    # Global unified view: one cargo-like node per package.
    globalCrates =
      lib.mapAttrs (pkgKey: _:
        mkCrateNode {
          key = pkgKey;
          package = pkgKey;
          rustFlags = releaseCrateRustcFlags;
          resolveDep = dep: globalCrates.${dep};
        })
      parsed.byId;

    # Per-member resolution contexts: each is a fully-unified closure.
    lockContexts =
      if lockManifest != null && (lockManifest ? contexts) && lockManifest.contexts != {}
      then lockManifest.contexts
      else
        lib.genAttrs (map (member: member.id) parsed.workspacePackages) (rootId: let
          resolution = workspace.resolveFeatures {
            inherit root cargoTomlPath discoveredMembers;
            lockPackages = parsed.packages;
            cratesIoIndex = featureIndex;
            seedPackageIds = [rootId];
          };
        in
          lib.mapAttrs (pkgKey: _: {
            features = resolution.${pkgKey} or [];
            dependencies = resolution.__activeDeps.${pkgKey} or [];
            dependency-edges = resolution.__activeEdges.${pkgKey} or [];
          }) (lib.filterAttrs (pkgKey: _: resolution.__activeDeps ? ${pkgKey}) parsed.byId));

    # Roots select edges and features. Keep them out of derivation names so
    # Nix shares builds whenever the resulting inputs match.
    contextCrates =
      lib.mapAttrs (root: context:
        lib.mapAttrs (pkgKey: entry:
          mkCrateNode {
            key = pkgKey;
            package = pkgKey;
            inherit (entry) features;
            edges = entry.dependency-edges;
            resolveHostDep = dep: contextHostCrates.${root}.${dep};
            rustFlags = releaseCrateRustcFlags;
            resolveDep = dep: contextCrates.${root}.${dep};
          })
        context)
      lockContexts;

    globalHostCrates =
      if nativeBuild
      then globalCrates
      else
        lib.mapAttrs (pkgKey: _:
          mkCrateNode {
            key = pkgKey;
            package = pkgKey;
            rustFlags = releaseCrateRustcFlags;
            hostUnit = true;
            resolveDep = dep: globalHostCrates.${dep};
            resolveHostDep = dep: globalHostCrates.${dep};
          })
        parsed.byId;
    contextHostCrates =
      if nativeBuild
      then contextCrates
      else
        lib.mapAttrs (root: context:
          lib.mapAttrs (pkgKey: entry:
            mkCrateNode {
              key = pkgKey;
              package = pkgKey;
              inherit (entry) features;
              edges = entry.dependency-edges;
              rustFlags = releaseCrateRustcFlags;
              hostUnit = true;
              resolveDep = dep: contextHostCrates.${root}.${dep};
              resolveHostDep = dep: contextHostCrates.${root}.${dep};
            })
          context)
        lockContexts;

    # Variants of the crate graph compiled with other rustc flags. Scope
    # `workspace` rebuilds workspace crates and reuses the release build for
    # registry crates; scope `all` rebuilds every crate. Build-script
    # dependencies always come from the release host graph.
    rebuildsIn = scope: pkgKey: scope == "all" || parsed.byId.${pkgKey}.isWorkspace;

    mkGlobalVariantCrates = {
      rustFlags,
      scriptProfile ? "debug",
      scope,
      variantName ? null,
    }: let
      graph =
        lib.mapAttrs (pkgKey: _:
          if rebuildsIn scope pkgKey
          then
            mkCrateNode {
              key = pkgKey;
              package = pkgKey;
              inherit rustFlags variantName scriptProfile;
              resolveDep = dep: graph.${dep};
            }
          else globalCrates.${pkgKey})
        parsed.byId;
    in
      graph;

    mkContextVariantCrates = {
      rustFlags,
      scriptProfile ? "debug",
      scope,
      root,
      variantName ? null,
    }: let
      graph =
        lib.mapAttrs (pkgKey: entry:
          if rebuildsIn scope pkgKey
          then
            mkCrateNode {
              key = pkgKey;
              package = pkgKey;
              inherit (entry) features;
              edges = entry.dependency-edges;
              resolveHostDep = dep: contextHostCrates.${root}.${dep};
              inherit rustFlags variantName scriptProfile;
              resolveDep = dep: graph.${dep};
            }
          else contextCrates.${root}.${pkgKey})
        lockContexts.${root};
    in
      graph;

    # Dev-profile graph behind <bin>:dev apps.
    devVariant = {
      rustFlags = devCrateRustcFlags;
      scope = "workspace";
    };
    globalDevCrates = lib.optionalAttrs createDevPackages (mkGlobalVariantCrates devVariant);
    contextDevCrates = lib.optionalAttrs createDevPackages (lib.mapAttrs (root: _: mkContextVariantCrates (devVariant // {inherit root;})) lockContexts);

    # Test-profile graph behind test, doctest, check, clippy, and doc checks.
    # checks.profile picks the crates it rebuilds: workspace crates (`dev`),
    # every crate (`cargo`), or none, sharing the release graph (`release`).
    checkVariant = {
      rustFlags = testCrateRustcFlags;
      scope =
        if checkProfile == "cargo"
        then "all"
        else "workspace";
    };
    globalCheckCrates =
      if checkProfile == "release"
      then globalCrates
      else mkGlobalVariantCrates checkVariant;
    contextCheckCrates =
      if checkProfile == "release"
      then contextCrates
      else lib.mapAttrs (root: _: mkContextVariantCrates (checkVariant // {inherit root;})) lockContexts;

    # The active graph for a workspace member: global when unifying, otherwise
    # the member's own context.
    usesGlobalGraph = root: unifyFeatures || !(lockContexts ? ${root});
    cratesFor = root:
      if usesGlobalGraph root
      then globalCrates
      else contextCrates.${root};
    devCratesFor = root:
      if usesGlobalGraph root
      then globalDevCrates
      else contextDevCrates.${root};
    checkCratesFor = root:
      if usesGlobalGraph root
      then globalCheckCrates
      else contextCheckCrates.${root};

    # PGO variants rebuild the binary's closure with extra release flags.
    profileCratesFor = {
      extraFlags,
      variantName,
      root,
      scope ? "workspace",
    }: let
      rustFlags = releaseCrateRustcFlags ++ extraFlags;
    in
      if usesGlobalGraph root
      then
        mkGlobalVariantCrates {
          inherit rustFlags variantName scope;
          scriptProfile = "release";
        }
      else
        mkContextVariantCrates {
          inherit rustFlags root scope variantName;
          scriptProfile = "release";
        };

    # Public crates expose the global unified view. cratesDev is gated on
    # build.devPackages; checks use their own test-profile graph.
    crates = globalCrates;
    devCrates = globalDevCrates;

    hostCratesFor = rootId:
      if unifyFeatures || !(lockContexts ? ${rootId})
      then globalHostCrates
      else contextHostCrates.${rootId};
    unitBindings = rootId: package: graph: kinds:
      bindingsFor (dep: graph.${dep}) (selectEdges targetPlatform kinds (edgesFor rootId package));
    scriptBindings = rootId: package:
      bindingsFor (dep: (hostCratesFor rootId).${dep}) (selectEdges hostPlatform ["build"] (edgesFor rootId package));

    discoverBinaries = crateName: cratePath: buildBinary: let
      ctoml =
        if cratePath != null && builtins.pathExists (cratePath + "/Cargo.toml")
        then builtins.fromTOML (builtins.readFile (cratePath + "/Cargo.toml"))
        else {};
      manifestBinEntries =
        if ctoml ? bin && builtins.isList ctoml.bin
        then
          map (
            b: let
              binName = b.name;
              defaultPath =
                if binName == crateName && builtins.pathExists (cratePath + "/src/main.rs")
                then "src/main.rs"
                else if builtins.pathExists (cratePath + "/src/bin/${binName}.rs")
                then "src/bin/${binName}.rs"
                else if builtins.pathExists (cratePath + "/src/bin/${binName}/main.rs")
                then "src/bin/${binName}/main.rs"
                else "src/main.rs";
              entry = b.path or defaultPath;
            in {inherit binName entry;}
          )
          ctoml.bin
        else [];
      manifestBins = map (b: buildBinary b) manifestBinEntries;
      manifestBinNames = map (b: b.binName) manifestBinEntries;
      manifestBinPaths = map (b: lib.removePrefix "./" b.entry) manifestBinEntries;

      hasMainRs =
        cratePath
        != null
        && builtins.pathExists (cratePath + "/src/main.rs")
        && !(builtins.elem "src/main.rs" manifestBinPaths);
      binDir = cratePath + "/src/bin";
      hasBinDir = cratePath != null && builtins.pathExists binDir;
      binFiles =
        if hasBinDir
        then
          builtins.filter (bf: !(builtins.elem (lib.removeSuffix ".rs" bf) manifestBinNames)) (
            builtins.attrNames (lib.filterAttrs (n: t: t == "regular" && lib.hasSuffix ".rs" n) (builtins.readDir binDir))
          )
        else [];
      binDirs =
        if hasBinDir
        then
          builtins.filter (bd: !(builtins.elem bd manifestBinNames)) (
            builtins.attrNames (lib.filterAttrs (n: t: t == "directory" && builtins.pathExists (binDir + "/${n}/main.rs")) (builtins.readDir binDir))
          )
        else [];

      mainBin = lib.optional hasMainRs (buildBinary {
        binName = crateName;
        entry = "src/main.rs";
      });

      extraBins =
        map (
          bf: let
            binName = lib.removeSuffix ".rs" bf;
          in
            buildBinary {
              inherit binName;
              entry = "src/bin/${bf}";
            }
        )
        binFiles;

      extraDirBins =
        map (
          dname:
            buildBinary {
              binName = dname;
              entry = "src/bin/${dname}/main.rs";
            }
        )
        binDirs;
    in
      manifestBins ++ mainBin ++ extraBins ++ extraDirBins;

    # Find and build binaries for workspace crates (both release and dev profiles)
    workspaceBinaries =
      lib.concatMap (
        wpkg: let
          crates = cratesFor wpkg.id;
          devCrates = devCratesFor wpkg.id;
          cratePath = discoveredMembers.${wpkg.name} or null;
          buildPath = buildMembers.${wpkg.name} or null;
          dependencyBindings = unitBindings wpkg.id wpkg.id crates ["normal"];
          buildScriptBindings = scriptBindings wpkg.id wpkg.id;
          depDrvs = bindingInputs dependencyBindings;
          depDevDrvs =
            if createDevPackages
            then bindingInputs (unitBindings wpkg.id wpkg.id devCrates ["normal"])
            else depDrvs;
          cOverride = getOverride wpkg.name;
          materializedOverride =
            cOverride
            // {
              features = crates.${wpkg.id}.bloomeryFeatures;
              assets = map (asset: {
                path = workspace.sources.materializeAsset asset;
                name = workspace.sources.assetName asset;
              }) (cOverride.assets or []);
            };
          cOverrideDev =
            materializedOverride
            // {
              profile = cOverride.profileDev or {};
            };
          hasLib = memberHasLib wpkg.name;
          crateDrv =
            if hasLib
            then (crates.${wpkg.id} or null)
            else null;
          crateDevDrv =
            if hasLib && createDevPackages
            then (devCrates.${wpkg.id} or null)
            else null;

          workspaceAssets = workspace.sources.materializeOptionalTree (root + "/assets");
          workspaceStatic = workspace.sources.materializeOptionalTree (root + "/static");
          workspacePublic = workspace.sources.materializeOptionalTree (root + "/public");

          buildBinary = {
            binName,
            entry,
          }: let
            optimizeEntry = cfg.optimize.${binName} or null;
            optimizeSystems =
              if optimizeEntry == null
              then {}
              else optimizeEntry.systems;
            optimizeSystemConfig = optimizeSystems.${stdenv.hostPlatform.system} or null;
            optimizeSystemEnabled = optimizeSystems == {} || optimizeSystemConfig != null;
            optimizePgo =
              if optimizeEntry == null
              then {}
              else optimizeEntry.pgo;
            optimizeBolt =
              if optimizeEntry == null
              then {}
              else optimizeEntry.bolt;
            pgoSelected = optimizePgo.enable or true;
            boltSelected = optimizeBolt.enable or true;
            stagesSelected = pgoSelected || boltSelected;
            optimizeTargetCpu =
              if optimizeSystemConfig != null && optimizeSystemConfig.targetCpu != null
              then optimizeSystemConfig.targetCpu
              else null;
            tuningSelected = optimizeTargetCpu != null;
            optimizeEnabled =
              optimizeEntry
              != null
              && optimizeEntry.enable
              && optimizeSystemEnabled
              && (stagesSelected || tuningSelected);
            pgoEnabled = optimizeEnabled && pgoSelected;
            boltEnabled = optimizeEnabled && boltSelected;
            needsScript = pgoEnabled || boltEnabled;
            pgoScope = optimizePgo.scope or "workspace";
            optimizeOverride = cOverride.optimize or {};
            optimizedProfile =
              if optimizeTargetCpu != null
              then effectiveBinaryProfile // {targetCpu = optimizeTargetCpu;}
              else effectiveBinaryProfile;
            # Workspace dependency closure recompiled with PGO flags. Registry
            # crates stay on the release build unless the scope is `all`.
            profileVariantArgs = extraFlags: variantName: let
              variantCrates = profileCratesFor {
                inherit extraFlags variantName;
                root = wpkg.id;
                scope = pgoScope;
              };
              variantBindings = unitBindings wpkg.id wpkg.id variantCrates ["normal"];
              variantDeps = bindingInputs variantBindings;
              variantCrateDrv =
                if hasLib
                then (variantCrates.${wpkg.id} or null)
                else null;
            in {
              crateDrv = variantCrateDrv;
              dependencies = variantDeps;
              dependencyBindings = variantBindings;
              inherit buildScriptBindings;
            };
            instrumentedVariant = profileVariantArgs ["-Cprofile-generate"] "pgo-generate";
            mkProfileUseVariant = merged:
              profileVariantArgs
              ["-Cprofile-use=${merged}" "-Cllvm-args=-pgo-warn-missing-function"]
              "pgo-use";
            drv = builderBin {
              inherit binName entry;
              pkg = wpkg;
              src = buildPath;
              inherit crateDrv;
              inherit workspaceAssets workspaceStatic workspacePublic;
              dependencies = depDrvs;
              inherit dependencyBindings buildScriptBindings;
              override = materializedOverride;
              profile = effectiveBinaryProfile;
              defaultRustcFlags = extraRustcFlags;
            };
            optimized =
              if !optimizeEnabled
              then null
              else if needsScript && optimizeEntry.script == null
              then throw "bloomery: [optimize.${binName}].script is required while a training stage is enabled"
              else if needsScript && !(builtins.pathExists optimizeEntry.script)
              then throw "bloomery: [optimize.${binName}].script does not exist: ${toString optimizeEntry.script}"
              else if stdenv.buildPlatform.system != stdenv.hostPlatform.system
              then throw "bloomery: [optimize.${binName}] requires matching build and target platforms"
              else
                builderOptimize.build {
                  inherit binName;
                  pkg = wpkg;
                  src = buildPath;
                  inherit entry crateDrv;
                  inherit workspaceAssets workspaceStatic workspacePublic;
                  dependencies = depDrvs;
                  inherit dependencyBindings buildScriptBindings;
                  override = materializedOverride;
                  profile = optimizedProfile;
                  defaultRustcFlags = extraRustcFlags;
                  inherit root;
                  script = optimizeEntry.script;
                  pgo = optimizePgo;
                  bolt = optimizeBolt;
                  crateDir = cratePath;
                  fixtureFileset = optimizeOverride.fileset or null;
                  trainingNativeBuildInputs = optimizeOverride.nativeBuildInputs or [];
                  trainingBuildInputs = optimizeOverride.buildInputs or [];
                  trainingEnv = optimizeOverride.env or {};
                  instrumentedCrateDrv = instrumentedVariant.crateDrv;
                  instrumentedDependencies = instrumentedVariant.dependencies;
                  instrumentedDependencyBindings = instrumentedVariant.dependencyBindings;
                  mkProfileUseDeps = mkProfileUseVariant;
                };
            optimizedDrv =
              if optimized != null
              then optimized.package
              else null;
            packageDrv =
              if optimizedDrv != null
              then optimizedDrv
              else drv;
          in {
            name = binName;
            inherit drv optimized optimizedDrv packageDrv;
            devDrv =
              if createDevPackages
              then
                builderBin {
                  inherit binName entry;
                  pkg = wpkg;
                  src = buildPath;
                  crateDrv = crateDevDrv;
                  inherit workspaceAssets workspaceStatic workspacePublic;
                  dependencies = depDevDrvs;
                  dependencyBindings = unitBindings wpkg.id wpkg.id devCrates ["normal"];
                  inherit buildScriptBindings;
                  override = cOverrideDev;
                  scriptProfile = "debug";
                  profile = effectiveDevBinaryProfile;
                  defaultRustcFlags = extraRustcFlags;
                }
              else null;
          };
        in
          discoverBinaries wpkg.name cratePath buildBinary
      )
      selectedWorkspacePackages;

    # Per-binary optimization pipeline stages, keyed by binary name. Empty
    # when no binary is enabled for optimization.
    optimizedBinaries = lib.listToAttrs (
      map (b: {
        name = b.name;
        value = b.optimized;
      })
      (builtins.filter (b: b.optimized != null) workspaceBinaries)
    );

    # Binary package outputs (release only; dev variants are apps). An enabled
    # `[optimize]` entry replaces its release package with the optimized
    # derivation. Unknown optimization binary names fail evaluation here.
    binPackages = let
      unknownOptimizeNames = builtins.filter (name: !(builtins.elem name (map (b: b.name) workspaceBinaries))) (
        builtins.attrNames cfg.optimize
      );
    in
      if unknownOptimizeNames != []
      then throw "bloomery: [optimize] names unknown binaries: ${lib.concatStringsSep ", " unknownOptimizeNames}"
      else
        lib.foldl' (
          acc: b:
            acc
            // {
              "${b.name}" = b.packageDrv;
            }
        ) {}
        workspaceBinaries;

    # Library package outputs for workspace libraries.
    # These are kept separately from the public package set so library checks and
    # binary linking remain available when library outputs are hidden.
    libraryPackages =
      lib.foldl' (
        acc: wpkg: let
          hasLib = memberHasLib wpkg.name;
          crates = cratesFor wpkg.id;
        in
          if hasLib
          then
            acc
            // {
              "${wpkg.name}:lib" = crates.${wpkg.id};
            }
          else acc
      ) {}
      selectedWorkspacePackages;
    libPackages = lib.optionalAttrs createLibPackages libraryPackages;

    # Share resolved inputs across checks. Doctests and tests include
    # dev dependencies, while documentation and type checks do not.
    checkInputs =
      builtins.mapAttrs (id: _: let
        crates = checkCratesFor id;
        buildScriptBindings = scriptBindings id id;
        inputs = kinds: let
          dependencyBindings = unitBindings id id crates kinds;
        in {
          inherit dependencyBindings;
          dependencies = bindingInputs dependencyBindings;
        };
      in {
        inherit crates buildScriptBindings;
        buildScriptDependencies = bindingInputs buildScriptBindings;
        normal = inputs ["normal"];
        test = inputs ["normal" "dev"];
      })
      workspaceIds;

    # Test checks for all workspace crates
    workspaceTests = lib.listToAttrs (
      map (
        wpkg: let
          inputs = checkInputs.${wpkg.id};
          inherit (inputs) crates buildScriptBindings;
          inherit (inputs.test) dependencyBindings dependencies;
          cratePath = buildTestMembers.${wpkg.name};

          cOverride = testOverridesFor wpkg.name;
          hasLib = testMemberHasLib wpkg.name;
          crateDrv =
            if hasLib
            then (crates.${wpkg.id} or null)
            else null;
        in {
          name = mkCheckName wpkg.name "test";
          value = builderTest {
            inherit (cfg.checks) soak tests;
            evalSrc = testMemberSourceInfo.${wpkg.name}.evalSrc;
            features = crates.${wpkg.id}.bloomeryFeatures;
            pkg = wpkg;
            src = cratePath;
            inherit crateDrv;
            inherit dependencies dependencyBindings buildScriptBindings;
            override = cOverride;
            defaultRustcFlags = testCrateRustcFlags ++ extraTestFlags;
          };
        }
      )
      selectedWorkspacePackages
    );

    # Clippy checks for all workspace crates
    workspaceClippy = lib.listToAttrs (
      map (
        wpkg: let
          inputs = checkInputs.${wpkg.id};
          inherit (inputs) crates buildScriptBindings buildScriptDependencies;
          inherit (inputs.normal) dependencyBindings dependencies;
          cratePath = libraryMembers.${wpkg.name};

          hasBuildScript = memberHasBuildScript wpkg.name;
          cOverride = getOverride wpkg.name;
        in {
          name = mkCheckName wpkg.name "clippy";
          value = builderClippy {
            features = crates.${wpkg.id}.bloomeryFeatures;
            pkg = wpkg;
            src = cratePath;
            inherit dependencies dependencyBindings buildScriptBindings buildScriptDependencies;
            splitBuildScriptDeps = hasBuildScript;
            override = cOverride;
            defaultRustcFlags = testCrateRustcFlags ++ extraClippyFlags;
          };
        }
      )
      selectedWorkspacePackages
    );

    # Clippy compiles the identical unit as `<crate>:check`: the same crate
    # source, features, dependencies and flags (`override.rustcFlags` and the
    # test-profile flags reach both), and it denies warnings on top. Extra clippy
    # flags may allow lints or change the compiled unit, so any of them keeps the
    # separate type check.
    # `clippy-driver` also sets `cfg(clippy)`, which rustc does not: code behind
    # `not(clippy)` is type-checked only by `<crate>:check`. A macro of one
    # workspace crate can expand to such code in another, so a crate keeps its
    # check when it or a workspace crate in its dependency closure mentions the
    # cfg, has a replaced source or cannot be scanned. Macros of crates outside
    # the workspace are the known gap; `checks.alwaysCrateCheck` and the
    # `alwaysCrateCheck` override keep the check regardless.
    # Judged once per crate, like carriesMacros.
    clippySeesOtherCode =
      lib.mapAttrs (_: pkg: let
        crateDir = discoveredWorkspaceMembers.${pkg.name} or null;
      in
        crateDir
        == null
        || lib.isDerivation crateDir
        || ((getOverride pkg.name).src or null) != null
        || sourceScans.${pkg.id}.clippy)
      workspaceIds;
    clippyCoversCheck = wpkg:
      !(cfg.checks.alwaysCrateCheck || ((getOverride wpkg.name).alwaysCrateCheck or false))
      && extraClippyFlags == []
      && !(builtins.any (id: clippySeesOtherCode.${id}) ([wpkg.id] ++ workspaceClosure wpkg.id));

    # Type-check entries for the workspace crates that clippy does not cover
    workspaceChecks = lib.listToAttrs (
      map (
        wpkg: let
          inputs = checkInputs.${wpkg.id};
          inherit (inputs) crates buildScriptBindings buildScriptDependencies;
          inherit (inputs.normal) dependencyBindings dependencies;
          cratePath = libraryMembers.${wpkg.name};

          hasBuildScript = memberHasBuildScript wpkg.name;
          cOverride = getOverride wpkg.name;
        in {
          name = mkCheckName wpkg.name "check";
          value = builderCheck {
            features = crates.${wpkg.id}.bloomeryFeatures;
            pkg = wpkg;
            src = cratePath;
            inherit dependencies dependencyBindings buildScriptBindings buildScriptDependencies;
            splitBuildScriptDeps = hasBuildScript;
            override = cOverride;
            defaultRustcFlags = testCrateRustcFlags;
          };
        }
      )
      (builtins.filter (wpkg: !(clippyCoversCheck wpkg)) selectedWorkspacePackages)
    );

    # Compiler-backed unused dependency checks for all workspace crates
    workspaceUnusedDependencies = lib.listToAttrs (
      map (
        wpkg: let
          inputs = checkInputs.${wpkg.id};
          inherit (inputs) crates buildScriptBindings buildScriptDependencies;
          crateDir = discoveredWorkspaceMembers.${wpkg.name};
          edges = edgesFor wpkg.id wpkg.id;
          selected = selectEdges targetPlatform ["normal" "dev"] edges ++ selectEdges hostPlatform ["build"] edges;
          packageName = edge: parsed.byId.${edge.package}.name;
          # Edges resolved without bloomery.lock name only renamed externs.
          externNameOf = edge: let
            declared = edge.extern-name or null;
          in
            if declared != null
            then declared
            else (namedPackage parsed.byId.${edge.package}).crateName;
          externs =
            map (edge: {
              inherit (edge) kind;
              externName = externNameOf edge;
            })
            selected;
          declarations = map (edge: {
            inherit (edge) kind;
            externName = externNameOf edge;
            package = packageName edge;
          }) (builtins.filter (edge: !(builtins.elem (packageName edge) unusedDependencyExceptions)) selected);
          inherit (inputs.test) dependencyBindings dependencies;
          pkgLock =
            if lockManifest != null
            then (lockManifest.packages.${wpkg.id} or lockManifest.packages.${wpkg.name} or {})
            else {};
          # The resolution order of mkCrateNode, preferring the member's own
          # lock context.
          cOverride = getCrateOverride wpkg.id wpkg.name;
          contextFeatures =
            if usesGlobalGraph wpkg.id
            then null
            else lockContexts.${wpkg.id}.${wpkg.id}.features or null;
          features =
            if cOverride ? features
            then cOverride.features
            else if contextFeatures != null
            then contextFeatures
            else if pkgLock ? features
            then pkgLock.features
            else resolvedFeatures.${wpkg.id} or resolvedFeatures.${wpkg.name} or resolvedFeatures.${wpkg.crateName} or ["default"];
          crateDrv =
            if testMemberHasLib wpkg.name
            then (crates.${wpkg.id} or null)
            else null;
        in {
          name = mkCheckName wpkg.name "unused-dependencies";
          value = builderUnusedDependencies {
            pkg = wpkg;
            src = checkedSource memberSources.${wpkg.name}.all.src;
            inherit crateDrv externs declarations features dependencyBindings buildScriptBindings;
            targets = cargoTargets.discover {inherit crateDir features;};
            inherit dependencies buildScriptDependencies;
            override = testOverridesFor wpkg.name;
            defaultRustcFlags = testCrateRustcFlags ++ extraTestFlags;
          };
        }
      )
      selectedWorkspacePackages
    );

    # Documentation for workspace crates
    workspaceDocs = lib.listToAttrs (
      map (
        wpkg: let
          inputs = checkInputs.${wpkg.id};
          inherit (inputs) crates buildScriptBindings buildScriptDependencies;
          inherit (inputs.normal) dependencyBindings dependencies;
          cratePath = libraryMembers.${wpkg.name};

          hasBuildScript = memberHasBuildScript wpkg.name;
          cOverride = getOverride wpkg.name;
        in {
          name = mkCheckName wpkg.name "doc";
          value = builderDoc {
            features = crates.${wpkg.id}.bloomeryFeatures;
            defaultRustcFlags = testCrateRustcFlags;
            pkg = wpkg;
            src = cratePath;
            inherit dependencies dependencyBindings buildScriptBindings buildScriptDependencies;
            splitBuildScriptDeps = hasBuildScript;
            override = cOverride;
            defaultRustdocFlags = docRustdocFlags;
          };
        }
      )
      selectedWorkspacePackages
    );

    # Doctests for workspace library crates
    workspaceDocTests = lib.listToAttrs (
      builtins.filter (x: x != null) (
        map (
          wpkg: let
            inputs = checkInputs.${wpkg.id};
            inherit (inputs) crates buildScriptBindings;
            inherit (inputs.test) dependencyBindings dependencies;
            cratePath = libraryMembers.${wpkg.name};

            cOverride = getOverride wpkg.name;
          in
            if (doctestReasons.${wpkg.name} or null) != null
            then {
              name = mkCheckName wpkg.name "doctest";
              value = builderDocTest {
                features = crates.${wpkg.id}.bloomeryFeatures;
                defaultRustcFlags = testCrateRustcFlags;
                pkg = wpkg;
                src = cratePath;
                crateDrv = crates.${wpkg.id} or null;
                inherit dependencies dependencyBindings buildScriptBindings;
                override = cOverride;
                defaultRustdocFlags = doctestRustdocFlags;
              };
            }
            else null
        )
        selectedWorkspacePackages
      )
    );

    # Package builds as checks for CI / nix flake check
    packageChecks =
      if includePackageChecks
      then
        (lib.foldl' (
            acc: b:
              acc
              // {
                "${b.name}:bin" = b.drv;
              }
          ) {}
          workspaceBinaries)
        // (lib.mapAttrs' (name: pkg: {
            name = mkCheckName (lib.removeSuffix ":lib" name) "lib";
            value = pkg;
          })
          libraryPackages)
      else {};

    # Runnable apps for binaries and doc servers
    binApps =
      lib.foldl' (
        acc: b:
          acc
          // {
            "${b.name}" = {
              type = "app";
              program = "${b.packageDrv}/bin/${b.name}";
            };
          }
          // lib.optionalAttrs createDevPackages {
            "${b.name}:dev" = {
              type = "app";
              program = "${b.devDrv}/bin/${b.name}";
            };
          }
      ) {}
      workspaceBinaries;

    docApps =
      lib.concatMapAttrs (
        name: docPkg: let
          cname =
            if lib.hasSuffix ":doc" name
            then lib.removeSuffix ":doc" name
            else name;
        in {
          "${cname}:doc" = {
            type = "app";
            program = "${docPkg}/bin/${cname}-doc";
          };
        }
      )
      workspaceDocs;
    firstBin =
      if workspaceBinaries != []
      then let
        headBin = builtins.head workspaceBinaries;
      in {
        type = "app";
        program = "${headBin.packageDrv}/bin/${headBin.name}";
      }
      else null;

    apps =
      binApps
      // docApps
      // lib.optionalAttrs (workspaceBinaries != []) {
        default = binApps.default or firstBin;
      };

    workspaceLockCheck = {
      "workspace:lock" = builderLockCheck {
        discoveredMembers = discoveredWorkspaceMembers;
        inherit
          root
          cargoLock
          cargoToml
          bloomeryLock
          parsed
          lockManifest
          ;
      };
    };

    manifestPolicyInputs = {
      workspaceDependencies = rootToml.workspace.dependencies or {};
      members =
        lib.mapAttrsToList (name: crateDir: {
          inherit name;
          toml = builtins.fromTOML (builtins.readFile (crateDir + "/Cargo.toml"));
        })
        discoveredWorkspaceMembers;
    };

    manifestPolicy = workspace.manifestPolicy.evaluate manifestPolicyInputs;

    manifestChecks =
      (lib.optionalAttrs workspaceDependencies {
        "workspace:dependencies" = builderManifestCheck {
          name = "workspace-dependencies";
          violations = manifestPolicy.workspaceDependencyViolations;
          repair = "Declare each dependency once in [workspace.dependencies] and reference it with { workspace = true }.";
        };
      })
      // (lib.optionalAttrs noDefaultFeatures {
        "workspace:default-features" = builderManifestCheck {
          name = "workspace-default-features";
          violations = manifestPolicy.defaultFeatureViolations;
          repair = "Set default-features = false on every [workspace.dependencies] entry and any member override.";
        };
      });

    policyEntriesFor = member: let
      memberId = member.id;
      context = lockContexts.${memberId} or null;
    in
      if context == null
      then throw "bloomery: Dependency policy checks have no resolved lock context for '${memberId}'. Run 'bloomery sync' to regenerate bloomery.lock."
      else
        dependencyPolicy.packageEntries {
          inherit memberId context;
          packages = parsed.byId;
          lockPackages = lockManifest.packages or {};
        };

    # Shared by every policy family so each member's dependency walk runs once.
    policyEntries = lib.listToAttrs (map (member: lib.nameValuePair member.id (policyEntriesFor member)) selectedWorkspacePackages);

    memberPolicyChecks = family: let
      config = cfg.checks.${family};
      forMember = member: let
        entries = policyEntries.${member.id};
        name = "${member.name}-${family}";
        check =
          if family == "bans"
          then
            builders.dependencyPolicyCheck {
              inherit name;
              violations =
                map (entry: entry // {member = member.id;})
                (dependencyPolicy.bansFromEntries {inherit entries config;});
            }
          else
            builders.policyTool {
              inherit name family entries;
              member = member.id;
              config =
                config
                // lib.optionalAttrs (family == "vulnerabilities") {
                  database = cfg.rustsecAdvisoryDb;
                };
            };
      in
        lib.nameValuePair (mkCheckName member.name family) check;
    in
      lib.optionalAttrs config.enable (lib.listToAttrs (map forMember selectedWorkspacePackages));

    # The yank policy covers every registry pin, including inactive targets.
    yankCheck = lib.optionalAttrs cfg.checks.yanked.enable {
      "workspace:yanked" = builders.policyTool {
        name = "workspace-yanked";
        family = "yanked";
        member = "workspace";
        config = cfg.checks.yanked;
        entries =
          map (package: {
            inherit package;
            inherit (package) name version;
            metadata =
              if builtins.elem (lockManifest.version or null) [6 7]
              then lockManifest.packages.${package.id} or {}
              else {};
            pathText = "Cargo.lock";
          })
          parsed.externalPackages;
      };
    };

    dependencyPolicyChecks =
      if vulnerabilityChecksEnabled && cfg.rustsecAdvisoryDb == null
      then throw "bloomery: checks.vulnerabilities.enable requires the rustsecAdvisoryDb input."
      else yankCheck // memberPolicyChecks "bans" // memberPolicyChecks "licenses" // memberPolicyChecks "vulnerabilities";

    checks =
      treefmtCheck
      // (
        if hasCargo && cfg.checks.enable
        then
          workspaceTests
          // workspaceClippy
          // workspaceDocTests
          // workspaceDocs
          // (
            if cfg.checks.crateCheck
            then workspaceChecks
            else {}
          )
          // (
            if unusedDependencyChecksEnabled
            then workspaceUnusedDependencies
            else {}
          )
          // (
            if includePackageChecks
            then packageChecks
            else {}
          )
          // workspaceLockCheck
          // manifestChecks
          // dependencyPolicyChecks
        else {}
      );

    # nix develop also probes packages.default. Keep the shell accessible
    # before the first sync while leaving Rust lock checks active.
    rustOutputsReady = hasCargo && builtins.pathExists cargoLock && (!dependencyPolicyChecksEnabled || bloomeryLock != null);

    # Discover names from manifests alone so named builds explain how to
    # bootstrap the locks without forcing the crate graph or packages.default.
    pendingMembers = lib.optionalAttrs hasCargo selectedWorkspaceMembers;
    pendingBins = lib.concatLists (lib.mapAttrsToList (name: dir:
        discoverBinaries name dir (bin: bin.binName))
      pendingMembers);
    pendingOutputs = names:
      lib.genAttrs (builtins.filter (name: name != "default") names)
      (_: throw "bloomery: Missing Rust locks. Run 'bloomery sync' to generate them.");

    # Build scripts of workspace members that run the Topcoat Tailwind
    # integration receive the same Tailwind CLI in the shell as in builds.
    devShellTailwind = (import ./builders/tailwind.nix {inherit pkgs lib;}).forShell (
      if !rustOutputsReady
      then []
      else map (member: globalCrates.${member.id}) parsed.workspacePackages
    );

    devShell =
      if cfg.devShell.enable
      then
        pkgs.mkShell ({
            packages =
              lib.optionals hasCargo [
                rustc
                clippy
                cargo
              ]
              ++ (lib.optional (hasCargo && defaultLinker == "lld") lld)
              ++ (lib.optional (hasCargo && defaultLinker == "mold") mold)
              ++ (lib.optional (cfg.devShell.bloomeryCli != null) cfg.devShell.bloomeryCli)
              ++ devShellTailwind.nativeBuildInputs
              ++ cfg.devShell.packages;
            shellHook = cfg.devShell.shellHook;
          }
          // devShellTailwind.env)
      else null;

    defaultPackage =
      if binPackages ? default
      then binPackages.default
      else if workspaceBinaries != []
      then (builtins.head workspaceBinaries).packageDrv
      else null;
  in {
    # Keep the package identity available to checks that run a dev app.
    devBinaries = lib.optionalAttrs createDevPackages (lib.listToAttrs (map (b: {
        inherit (b) name;
        value = b.devDrv;
      })
      workspaceBinaries));

    # All compiled rlibs (DAG) - release and dev variants
    inherit crates devCrates;
    cratesDev = devCrates;

    # Per-member resolution contexts and their crate graphs
    inherit lockContexts contextCrates contextDevCrates contextCheckCrates globalCrates globalDevCrates globalCheckCrates cratesFor devCratesFor checkCratesFor;

    # Expose both binaries and libraries
    packages =
      if !rustOutputsReady
      then
        pendingOutputs (pendingBins
          ++ lib.optionals createLibPackages
          (map (name: "${name}:lib") (builtins.filter memberHasLib (builtins.attrNames pendingMembers))))
      else
        (
          binPackages
          // libPackages
          // lib.optionalAttrs (defaultPackage != null) {
            default = defaultPackage;
          }
        );

    # Runnable apps (binaries, documentation servers, and default app)
    apps =
      if rustOutputsReady
      then apps
      else
        pendingOutputs (pendingBins
          ++ lib.optionals createDevPackages (map (name: "${name}:dev") pendingBins)
          ++ map (name: "${name}:doc") (builtins.attrNames pendingMembers));

    # Standardized CI checks (crate:check, crate:test, crate:clippy, crate:doc, crate:doctest, crate:bin, crate:lib, lock-check)
    inherit checks;
    inherit healthSources;
    doctests =
      if hasCargo && cfg.checks.enable
      then doctestReasons
      else {};

    # Explicit browser-test constructor; tools are loaded only by its results.
    playwrightTest = import ./playwright {inherit pkgs lib;};

    # Preconfigured development shell (direnv / nix develop)
    inherit devShell;

    # Default treefmt formatter and its resolved configuration
    formatter =
      if formatterResult == null
      then null
      else formatterResult.wrapper;
    formatterConfig =
      if formatterResult == null
      then null
      else formatterResult.treefmt;
    formatterOrder =
      if formatterResult == null
      then null
      else formatterResult.order;

    # Parsed lockfile representation
    lock = parsed;

    # Optimization pipeline stage derivations keyed by binary name.
    inherit optimizedBinaries;

    # Evaluated and typed workspace options
    config = cfg;
  }
