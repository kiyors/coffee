{
  description = "Laravel CLI (Rust stack), Rust, and Node.js pinned from crucible";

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
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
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
