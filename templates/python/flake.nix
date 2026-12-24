{
  description = "Python with CPython and uv pinned from coffee";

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
      # "3" is the newest supported CPython line. The toolchain includes pip
      # and uv; its setup hook points uv at this interpreter and stops it
      # downloading another one.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          python.version = "3";
        };
      });
    };
}
