# Rust for one nixpkgs instance: the fork's cargo, the toolchain API, the two
# toolchains the flake ships ready-made, and forge.
{ pkgs }:
let
  inherit (pkgs) lib;

  cargo = pkgs.callPackage ./cargo.nix { };

  forgeFor = pkgs.callPackage ./forge.nix { };
  # Pinned by `coffee update forge`; no hash is needed here.
  forgePins = lib.importJSON ../../data/rust/forge.json;
  releases = import ../common/releases.nix { inherit lib; };

  # Forge's name for the rustc a toolchain builds with: a release such as
  # "1.100.1", or "nightly-<date>" for a nightly (every nightly shares its
  # "x.y.z-nightly" version, so the date is the identity).
  forgeRustc =
    toolchain:
    if lib.hasSuffix "-nightly" toolchain.version then
      "nightly-${toolchain.manifest.date}"
    else
      toolchain.version;

  forgeBacks = toolchain: release: builtins.elem (forgeRustc toolchain) release.rustc_toolchains;

  forgeSupports =
    toolchain: builtins.any (forgeBacks toolchain) (releases.releases "forge" forgePins);

  # "latest" and a line pick the newest release that backs this toolchain's
  # rustc, not simply the newest one: an experimental window means a forge
  # release can lag the stable rustc pin, and that should keep working with
  # the previous release instead of failing the whole shell. An exact version
  # is taken as written, so forge.nix can name the releases that would fit.
  resolveForge =
    { toolchain, version }:
    let
      rustc = forgeRustc toolchain;
      next = ''
        Pass one of those, or a line such as "0.2". The pin keeps a window of recent
        releases, each for the rustc releases it names; to stay on one that has left
        it, keep the coffee revision your flake.lock already has
        (`nix flake update nixpkgs` moves nixpkgs without moving coffee).
      '';
    in
    releases.resolve {
      name = "forge";
      spec = version;
      inherit next;
      data = forgePins;
      where = forgeBacks toolchain;
      noMatch = window: ''
        coffee: no pinned forge release backs Rust ${rustc}, which this toolchain builds with.
        The window is ${lib.concatStringsSep ", " (map (release: release.version) window)}; forge
        releases back ${
          lib.concatStringsSep ", " (lib.unique (lib.concatMap (release: release.rustc_toolchains) window))
        }.
        Use cargo, or build forge around one of those releases (see docs/rust.md); a backend only
        loads into the exact rustc it was compiled against.
      '';
    };

  toolchains = import ./toolchain.nix {
    inherit (pkgs) lib;
    inherit pkgs cargo;
    forgeForToolchain =
      tc:
      if forgeSupports tc then
        forgeFor (resolveForge {
          toolchain = tc;
          version = "latest";
        }) tc
      else
        null;
  };

  stable = toolchains.toolchain { };
  nightly = toolchains.toolchain {
    channel = "nightly";
    # On a nightly rustc the fork compiles local crates with Cranelift.
    components = toolchains.defaultComponents ++ [ "rustc-codegen-cranelift" ];
  };
in
toolchains
// {
  inherit
    cargo
    nightly
    stable
    forgeSupports
    ;

  # Whether any pinned forge release has a backend for `toolchain`'s rustc.
  # `forge` throws for a toolchain the window does not cover; this lets a flake
  # leave the package out instead (the pinned stable rustc can move before
  # forge catches up with a new release).
  forge =
    {
      toolchain ? stable,
      version ? "latest",
    }:
    forgeFor (resolveForge { inherit toolchain version; }) toolchain;
}
