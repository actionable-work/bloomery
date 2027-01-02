{
  outputs = {nixpkgs, ...}: let
    lib = nixpkgs.lib;
    systems = builtins.attrNames nixpkgs.legacyPackages;
  in {
    packages = lib.genAttrs systems (system: {
      complete-pkg = nixpkgs.legacyPackages.${system}.hello;
    });
    apps = lib.genAttrs systems (system: {
      complete-app = {
        type = "app";
        program = "${nixpkgs.legacyPackages.${system}.hello}/bin/hello";
      };
    });
    checks = lib.genAttrs systems (system: {
      "complete:check" =
        nixpkgs.legacyPackages.${system}.runCommand "complete-check" {
          passthru.bloomery = ["CLI-SPEC-TRACE-024"];
          passthru.bloomeryRunsIgnored = ["demo"];
        } ''
          mkdir "$out"
          echo "ok" > "$out/ok"
        '';
      "demo:test" = nixpkgs.legacyPackages.${system}.hello;
      "complete:other" = nixpkgs.legacyPackages.${system}.runCommand "complete-other" {passthru.bloomeryRunsIgnored = ["demo"];} ''
        mkdir "$out"
        echo "ok" > "$out/ok"
      '';
      "billet:worker:validate" = nixpkgs.legacyPackages.${system}.hello;
    });
    billets = lib.genAttrs systems (system: {
      worker = {
        role = "complete-worker";
        validationCheck = nixpkgs.legacyPackages.${system}.hello;
      };
    });
  };
}
