{
  description = "Deno 2 pinned from crucible";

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
          deno = true;
        };
      });
    };
}
