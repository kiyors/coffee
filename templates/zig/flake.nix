{
  description = "Zig with the newest stable release pinned from crucible";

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
      # The newest stable release by default; pass `zig.file = ./build.zig.zon;`
      # or `dir = ./.;` to resolve `.minimum_zig_version`.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          zig = true;
        };
      });
    };
}
