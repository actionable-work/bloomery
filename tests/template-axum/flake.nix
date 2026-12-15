{
  description = "template_axum: a Bloomery Axum server workspace";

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
      # playwrightTest now runs files concurrently (up to four workers).
      # Set workers = 1; in the suite to serialize tests that share state.
    };
}
