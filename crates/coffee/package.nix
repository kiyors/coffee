# The coffee CLI, built with the stock-cargo sibling of coffee's own
# stable toolchain, so every CI run also proves that toolchain packages a real
# crate with dependencies.
{
  lib,
  rustPlatform,
  installShellFiles,
  # false is the user build (the `net` feature off): `init`, `add`, `doctor`,
  # and the maintenance commands (`maint`), without `update` and `pin` and the
  # rustls and ring they compile.
  net ? true,
}:
let
  root = ../..;
  workspace = lib.importTOML (root + "/Cargo.toml");
  manifest = lib.importTOML ./Cargo.toml;
in
rustPlatform.buildRustPackage {
  pname = manifest.package.name + lib.optionalString net "-full";
  inherit (workspace.workspace.package) version;
  buildNoDefaultFeatures = !net;
  buildFeatures = lib.optionals (!net) [ "maint" ];

  # The workspace root is the repo root, so the source is cut down to what
  # cargo reads: a README or Nix edit must not rebuild the CLI. gpg.rs
  # includes the vendored Node.js release keys from data/, and init's tests
  # check it still shares its pieces with templates/*/flake.nix.
  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/data/node/release-keys.asc")
      # doctor's unit tests include_str! the shared parser corpora.
      (root + "/tests/corpora")
      (root + "/templates/default/flake.nix")
      (root + "/templates/node/flake.nix")
      (root + "/templates/python/flake.nix")
      (root + "/templates/go/flake.nix")
      (root + "/templates/zig/flake.nix")
      (root + "/templates/deno/flake.nix")
      (root + "/templates/elm/flake.nix")
      (lib.fileset.fileFilter (file: !(file.hasExt "nix" || file.hasExt "md")) (root + "/crates"))
      # init's golden flakes are Nix files the filter above would drop.
      (root + "/crates/init/tests/fixtures")
    ];
  };
  cargoLock.lockFile = root + "/Cargo.lock";

  nativeBuildInputs = [ installShellFiles ];

  # Only the binary's package: building the whole workspace would pull the
  # net code back into the user build.
  cargoBuildFlags = [
    "--package"
    manifest.package.name
  ];
  # Only the full build runs the release-mode workspace tests: `coffee-full`
  # covers every crate, so running them again on the slim build would pay for
  # a second LTO test compile and run without adding crate coverage. The slim
  # binary is still built here and exercised by coffee-commands, coffee-init,
  # and coffee-doctor-package-manager.
  doCheck = net;
  cargoTestFlags = [ "--workspace" ];

  postInstall = ''
    ln -s $out/bin/coffee $out/bin/co

    for bin in coffee co; do
      for shell in bash zsh fish; do
        $out/bin/coffee generate-completion "$shell" --bin-name "$bin" \
          > "$TMPDIR/coffee-completion-$bin-$shell"
        installShellCompletion \
          --cmd "$bin" \
          --"$shell" "$TMPDIR/coffee-completion-$bin-$shell"
      done
    done
  '';

  meta = {
    inherit (manifest.package) description;
    homepage = "https://github.com/kiyors/coffee";
    license = lib.licenses.mit;
    mainProgram = "coffee";
  };
}
