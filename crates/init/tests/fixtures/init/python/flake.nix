{
  description = "A Python project with coffee";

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
      # Python: pyproject.toml / .python-version -> CPython and uv.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
