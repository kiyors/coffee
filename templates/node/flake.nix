{
  description = "Node.js with pnpm pinned from crucible and run by that Node.js";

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
      # pnpm comes from pnpm's GitHub releases, checked by crucible against
      # GitHub's artifact attestation, and runs on this toolchain's Node.js.
      # Vite+ is off; add `vitePlus = true` when the project uses it.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          node = {
            vitePlus = false;
            packageManager = "pnpm@12";
          };
        };
      });
    };
}
