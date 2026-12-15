# Rust for one nixpkgs instance: the fork's cargo, the toolchain API, the two
# toolchains the flake ships ready-made, and forge.
{ pkgs }:
let
  inherit (pkgs) lib;

  cargo = pkgs.callPackage ./cargo.nix { };

  toolchains = import ./toolchain.nix {
    inherit (pkgs) lib;
    inherit pkgs cargo;
  };

  forgeFor = pkgs.callPackage ./forge.nix { };
  # Pinned by `crucible update forge`; no hash is needed here.
  forgePins = lib.importJSON ../../data/rust/forge.json;

  stable = toolchains.toolchain { };
  nightly = toolchains.toolchain {
    channel = "nightly";
    # On a nightly rustc the fork compiles local crates with Cranelift.
    components = toolchains.defaultComponents ++ [ "rustc-codegen-cranelift" ];
  };

  # Forge's name for the rustc a toolchain builds with: a release such as
  # "1.100.1", or "nightly-<date>" for a nightly (every nightly shares its
  # "x.y.z-nightly" version, so the date is the identity).
  forgeRustc =
    toolchain:
    if lib.hasSuffix "-nightly" toolchain.version then
      "nightly-${toolchain.manifest.date}"
    else
      toolchain.version;

  resolveForge =
    { version }:
    let
      spec = lib.trim version;
    in
    if spec == "latest" || spec == forgePins.version then
      forgePins
    else
      throw ''
        crucible: forge "${spec}" is not pinned; the pin is ${forgePins.version}.
        Use version = "latest". Only versions in this flake's pinned data are
        supported: wait for the next scheduled crucible update, or, if you
        maintain the pins yourself, use `#crucible-full` and run
        `crucible update forge`.
      '';
in
toolchains
// {
  inherit cargo nightly stable;

  # Whether this release of forge has a backend for `toolchain`'s rustc.
  # `forge` throws for a toolchain the pin does not cover; this lets a flake
  # leave the package out instead (the pinned stable rustc can move before
  # forge catches up with a new release).
  forgeSupports = toolchain: builtins.elem (forgeRustc toolchain) forgePins.rustc_toolchains;

  forge =
    {
      toolchain ? stable,
      version ? "latest",
    }:
    forgeFor (resolveForge { inherit version; }) toolchain;
}
