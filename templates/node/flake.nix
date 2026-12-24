{
  description = "Node.js with pnpm pinned from coffee and run by that Node.js";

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
      # pnpm comes from pnpm's GitHub releases, checked by coffee against
      # GitHub's artifact attestation, and runs on this toolchain's Node.js.
      # Vite+ is off; add `vitePlus = true` when the project uses it.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          node = {
            vitePlus = false;
            packageManager = "pnpm@12";
          };
        };
      });
    };
}
