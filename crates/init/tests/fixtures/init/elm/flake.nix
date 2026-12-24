{
  description = "A Elm project with coffee";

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
      # Elm: elm.json -> compiler from signed @elm_binaries npm packages.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
