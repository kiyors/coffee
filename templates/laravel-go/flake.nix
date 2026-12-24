{
  description = "Laravel CLI (Go stack), Go, and Node.js pinned from coffee";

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
          go = true;
          node.vitePlus = false;
        };
      });
    };
}
