{
  description = "Laravel CLI (PHP stack) and Node.js pinned from crucible, with PHP and Composer from nixpkgs";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    crucible = {
      url = "github:kiyors/crucible";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { crucible, ... }:
    {
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          laravel = true;
          node.vitePlus = false;
          packages = pkgs: [
            pkgs.php
            pkgs.phpPackages.composer
          ];
        };
      });
    };
}
