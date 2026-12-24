{
  description = "Laravel CLI (Rust stack), Rust, and Node.js pinned from coffee";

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
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          laravel = true;
          rust = true;
          node.vitePlus = false;
          packages =
            pkgs:
            with pkgs;
            [
              openssl
              pkg-config
            ]
            ++ lib.optionals stdenv.hostPlatform.isDarwin [ libiconv ];
        };
      });
    };
}
