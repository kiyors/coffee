{
  description = "A Python project with crucible";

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
      # Python: pyproject.toml / .python-version -> CPython and uv.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
