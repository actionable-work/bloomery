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
    # The derivation depends only on the database and tool, so all members share it.
    index = pkgs.runCommand "bloomery-rustsec-index" {} ''
      ${tool}/bin/bloomery-dependency-policy --prepare-rustsec "${config.database}" "$out"
    '';
    input = {
      inherit member;
      policy = {
        inherit family;
        config = config // pkgs.lib.optionalAttrs (family == "vulnerabilities") {inherit index;};
      };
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
      ${tool}/bin/bloomery-dependency-policy "$policyJSONPath" "$out/yank-expiries.txt"
      echo passed > "$out/success"
    '';
  in
    pkgs.runCommand "bloomery-${name}-dependency-policy" {
      passthru = {policyBuildCommand = buildCommand;} // pkgs.lib.optionalAttrs (family == "vulnerabilities") {inherit index;};
      passAsFile = ["policyJSON"];
      policyJSON = builtins.toJSON input;
    }
    buildCommand
