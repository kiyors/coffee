{
  description = "A Go project with crucible";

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
      # Go: go.mod -> go.dev release with GOTOOLCHAIN=local.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
