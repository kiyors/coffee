# Tests the composable devShell builder (`crucible.lib.${system}.toolchain`),
# project auto-detection from `dir`, passthru `.toolchains`, `packages` callbacks,
# and opt-in uv `.venv` / `bun` / `forge` integration.
{ pkgs, crucible }:
let
  inherit (pkgs) lib;
  inherit (crucible) toolchain;
  hasForge = crucible.rust.forgeSupports crucible.rust.stable;
  hasBlaze = lib.elem pkgs.stdenv.hostPlatform.system crucible.blaze.systems;

  mixedFixture = ../crates/init/tests/fixtures/init/mixed;
  mixedShell = toolchain {
    dir = mixedFixture;
    # Disable rust so the shell check stays fast, and turn off vitePlus so
    # everything exercises pure composition + override semantics.
    rust = false;
    node.vitePlus = false;
    python.venv = true;
    packages = p: [ p.jq ];
  };

  emptyShell = toolchain { };

  singleNode = toolchain {
    node = crucible.node.toolchain {
      vitePlus = false;
      packageManager = "pnpm@12";
    };
  };

  rustWithBlaze = toolchain {
    rust = {
      blaze = true;
    };
  };

  bunShell = toolchain {
    bun = true;
  };
in
assert emptyShell.toolchains == { };
assert !(mixedShell.toolchains ? rust);
assert mixedShell.toolchains ? node;
assert mixedShell.toolchains ? deno;
assert mixedShell.toolchains ? python;
assert mixedShell.toolchains ? go;
assert mixedShell.toolchains ? zig;
assert mixedShell.toolchains ? elm;
assert mixedShell.toolchains.node.vite-plus == null;
assert singleNode.toolchains.node.packageManager.pname == "pnpm";
assert bunShell.toolchains.bun.pname == "bun";
assert (
  if hasBlaze then
    rustWithBlaze.toolchains.rust.blaze != null
  else
    rustWithBlaze.toolchains.rust.blaze == null
);
assert (
  if hasForge then
    (toolchain {
      rust = true;
      forge = true;
    }).toolchains.forge.pname == "forge"
  else
    true
);
{
  toolchain-shell =
    pkgs.runCommand "crucible-check-toolchain-shell"
      {
        inherit (mixedShell) nativeBuildInputs shellHook PIP_DISABLE_PIP_VERSION_CHECK;
      }
      ''
        export HOME=$TMPDIR
        cd "$TMPDIR"
        test "$PIP_DISABLE_PIP_VERSION_CHECK" = "1"
        eval "$shellHook"
        test -x .venv/bin/python
        test "$VIRTUAL_ENV" = "$TMPDIR/.venv"
        node --version
        deno --version
        python3 --version
        go version
        zig version
        elm --version
        jq --version
        touch $out
      '';

  toolchain-single-node =
    pkgs.runCommand "crucible-check-toolchain-single-node"
      {
        inherit (singleNode) nativeBuildInputs;
      }
      ''
        export HOME=$TMPDIR
        node --version
        pnpm --version
        touch $out
      '';
}
