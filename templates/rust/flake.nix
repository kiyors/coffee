{
  description = "Rust toolchain pinned from coffee, with native build inputs";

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
      # Includes rustc, huacnlee/cargo, rustfmt, clippy, rust-src,
      # rust-analyzer, and tombi. `blaze = true` adds the experimental blaze on
      # arm64 systems (skipped on x86_64-linux).
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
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
