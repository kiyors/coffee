{
  description = "Python (CPython + uv) and Node.js, both pinned from coffee, with a uv venv";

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
      # The Python toolchain carries uv and points it at its own interpreter,
      # so `uv venv` cannot fetch another Python; `venv = true` initializes and
      # activates `.venv`, and `binPath = true` puts `node_modules/.bin` on PATH.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          python.venv = true;
          node = {
            vitePlus = false;
            binPath = true;
          };
        };
      });
    };
}
