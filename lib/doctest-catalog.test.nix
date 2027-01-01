{
  pkgs,
  flake,
  system,
}:
assert flake.bloomeryCatalog.${system}.doctests
== {
  lib-calc = "line documentation";
  lib-core = "line documentation";
  lib-msg = null;
};
  pkgs.runCommand "doctest-decisions" {
    passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-054"];
  } "touch $out"
