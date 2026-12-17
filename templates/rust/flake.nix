{
  description = "Rust toolchain pinned from crucible, with native build inputs";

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
      # Includes rustc, huacnlee/cargo, rustfmt, clippy, rust-src and
      # rust-analyzer. `blaze = true` adds the experimental blaze on arm64
      # systems (skipped on x86_64-linux).
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          rust = {
            blaze = true;
          };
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
