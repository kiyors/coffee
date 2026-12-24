{
  description = "Bun pinned from coffee, without Node.js";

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
      # Standalone bun from oven-sh/bun's SHASUMS256.txt, without Node.js.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          bun = "1";
        };
      });
    };
}
