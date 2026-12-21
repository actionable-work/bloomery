{
  description = "Bounded CPU work for concurrent Bloomery checks";

  inputs = {
    bloomery.url = "github:actionable-work/bloomery";
    nixpkgs.follows = "bloomery/nixpkgs";
  };

  outputs = {
    nixpkgs,
    bloomery,
    ...
  }:
    bloomery.mkFlake {
      inherit nixpkgs;
      root = ./.;
      extraOutputs = {eachSystem, ...}: {
        checks = eachSystem (system: let
          pkgs = nixpkgs.legacyPackages.${system};
          nonce = builtins.readFile ./nonce;
          chain = name: depth:
            pkgs.runCommand "${name}-${toString depth}" {
              inherit nonce;
              parent =
                if depth == 1
                then ""
                else chain name (depth - 1);
              preferLocalBuild = true;
              allowSubstitutes = false;
            } ''
              if test -n "$parent"; then cat "$parent" > "$out"; fi
              for round in {1..8}; do
                head -c 16777216 /dev/zero | sha256sum >> "$out"
              done
            '';
          group = width: depth:
            builtins.listToAttrs (builtins.genList (index: let
                name = "bench-${toString width}-${toString index}";
              in {
                inherit name;
                value = chain name depth;
              })
              width);
        in
          group 32 1 // group 8 3 // group 1 24);
      };
    };
}
