{
  description = "Laravel CLI (PHP stack) and Node.js pinned from coffee, with PHP and Composer from nixpkgs";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { coffee, ... }:
    {
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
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
