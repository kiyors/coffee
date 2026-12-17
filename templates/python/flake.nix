{
  description = "Python with CPython and uv pinned from crucible";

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
      # "3" is the newest supported CPython line. The toolchain includes pip
      # and uv; its setup hook points uv at this interpreter and stops it
      # downloading another one.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          python.version = "3";
        };
      });
    };
}
