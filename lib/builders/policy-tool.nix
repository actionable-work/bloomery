{pkgs}: let
  workspace = import ../mk-workspace.nix {pkgs = pkgs.buildPackages;};
  tool =
    (workspace {
      root = ../..;
      source.members = ["bloomery-dependency-policy"];
      checks.enable = false;
      devShell.enable = false;
    }).packages.bloomery-dependency-policy;
in
  {
    name,
    member,
    entries,
    family,
    config,
  }: let
    input = {
      inherit member;
      policy = {inherit family config;};
      entries = map (entry:
        {
          inherit (entry) name version pathText;
        }
        // (
          if family == "licenses"
          then {
            inherit (entry.package) isWorkspace;
            license = entry.metadata.license or null;
          }
          else {
            inherit (entry.package) source;
          }
        ))
      entries;
    };
    buildCommand = ''
      ${tool}/bin/bloomery-dependency-policy "$policyJSONPath"
      mkdir -p "$out"
      echo passed > "$out/success"
    '';
  in
    pkgs.runCommand "bloomery-${name}-dependency-policy" {
      passthru.policyBuildCommand = buildCommand;
      passAsFile = ["policyJSON"];
      policyJSON = builtins.toJSON input;
    }
    buildCommand
