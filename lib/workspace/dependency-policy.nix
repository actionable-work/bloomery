{lib}: let
  matchesSelector = selector: package:
    if lib.hasInfix "@" selector
    then selector == "${package.name}@${package.version}"
    else selector == package.name;

  matchesAny = selectors: package:
    builtins.any (selector: matchesSelector selector package) selectors;

  dependencyPaths = {
    memberId,
    context,
    packages,
  }: let
    root = context.${memberId} or null;
    initial =
      if root == null
      then []
      else
        map (id: {
          inherit id;
          path = [memberId id];
        }) (lib.filter (id: id != memberId) (root.dependencies or []));
    # Breadth-first: the first path that reaches a package is its shortest.
    reached = builtins.genericClosure {
      startSet = map (item: item // {key = item.id;}) initial;
      operator = current:
        if !(packages ? ${current.id})
        then []
        else
          map (dependency: {
            key = dependency;
            id = dependency;
            path = current.path ++ [dependency];
          }) (lib.filter (dependency: dependency != memberId) ((context.${current.id} or {}).dependencies or []));
    };
  in
    lib.listToAttrs (map (item: lib.nameValuePair item.id item.path) reached);

  renderPath = path: packages:
    lib.concatStringsSep " -> " (map (id: let
        package = packages.${id} or {name = id;};
      in "${package.name} (${package.version or "?"})")
      path);

  packageEntries = {
    memberId,
    context,
    packages,
    lockPackages,
  }: let
    paths = dependencyPaths {inherit memberId context packages;};
  in
    map (id: let
      package = packages.${id};
      metadata = lockPackages.${id} or {};
    in {
      inherit id package metadata;
      name = package.name;
      version = package.version;
      path = paths.${id};
      pathText = renderPath paths.${id} packages;
    }) (builtins.attrNames paths);

  bansFromEntries = {
    entries,
    config,
  }:
    map (entry: entry // {kind = "ban";}) (builtins.filter (entry: let
        allowed = config.allow == [] || matchesAny config.allow entry;
        denied = matchesAny config.deny entry;
        excepted = matchesAny config.exceptions entry;
      in
        !excepted && (!allowed || denied))
      entries);

  bans = args:
    bansFromEntries {
      entries = packageEntries {
        inherit (args) memberId context packages lockPackages;
      };
      inherit (args) config;
    };
in {
  inherit dependencyPaths packageEntries bans bansFromEntries matchesSelector matchesAny renderPath;
}
