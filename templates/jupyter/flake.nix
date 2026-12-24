{
  description = "Jupyter with the Python pinned by pyproject.toml, Poetry, ipykernel and a .venv";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable"; # unstable Nixpkgs
  inputs.coffee = {
    url = "github:kiyors/coffee";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    { coffee, ... }:
    {
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          # Poetry's "^3.11" in pyproject.toml is resolved offline to a pinned
          # CPython; Poetry and ipykernel stay app-level nixpkgs packages.
          python.file = ./pyproject.toml;
          shellAttrs.venvDir = ".venv";
          packages =
            pkgs: with pkgs; [
              poetry
              # The python3.11 package set pulls a sphinx 9.1.0 that nixpkgs
              # marks broken for 3.11; the default python3Packages set works.
              python3Packages.ipykernel
              python3Packages.venvShellHook
            ];
        };
      });
    };
}
