pkgs: {
  greeting = assert import ./greeting.nix "World" == "Hello, World!";
    pkgs.runCommand "greeting" {
      passthru.bloomery = ["APP-CORE-BEHAVIOR-001"];
    } "touch $out";
}
