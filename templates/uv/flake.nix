{
  description = "Python (CPython + uv) and Node.js, both pinned from crucible, with a uv venv";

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
      # The Python toolchain carries uv and points it at its own interpreter,
      # so `uv venv` cannot fetch another Python; `venv = true` initializes and
      # activates `.venv`, and `binPath = true` puts `node_modules/.bin` on PATH.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          python.venv = true;
          node = {
            vitePlus = false;
            binPath = true;
          };
        };
      });
    };
}
