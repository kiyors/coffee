{
  description = "Zig with the newest stable release pinned from coffee";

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
      # The newest stable release by default; pass `zig.file = ./build.zig.zon;`
      # or `dir = ./.;` to resolve `.minimum_zig_version`.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          zig = true;
        };
      });
    };
}
