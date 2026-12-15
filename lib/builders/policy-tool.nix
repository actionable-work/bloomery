{
  pkgs,
  tools,
}: let
  tool = tools.bloomery-dependency-policy;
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
      entries =
        map (entry:
          {
            inherit (entry) name version pathText;
          }
          // (
            if family == "licenses"
            then {
              inherit (entry.package) isWorkspace;
              license = entry.metadata.license or null;
            }
            else if family == "yanked"
            then {
              inherit (entry.package) source;
              yanked = entry.metadata.yanked or null;
              published = entry.metadata.published or null;
            }
            else {inherit (entry.package) source;}
          ))
        entries;
    };
    buildCommand = ''
      mkdir -p "$out"
      ${tool}/bin/bloomery-dependency-policy "$policyJSONPath" "$out/yank-expiries.json"
      echo passed > "$out/success"
    '';
  in
    pkgs.runCommand "bloomery-${name}-dependency-policy" {
      passthru.policyBuildCommand = buildCommand;
      passAsFile = ["policyJSON"];
      policyJSON = builtins.toJSON input;
    }
    buildCommand
