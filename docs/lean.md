[← Back to README](../README.md) · [Templates](templates.md)

# Lean 4

Crucible packages official `leanprover/lean4` GitHub releases: the Lean theorem prover (`lean`), the Lake build tool (`lake`), `leanc`, the bundled clang/LLVM tools and the Lean library tree, installed from the upstream `.tar.zst` archives. Pins live in `data/lean/lean.json` for `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`.

## Toolchain attributes

| Attribute  | Value                                         |
| ---------- | --------------------------------------------- |
| `.version` | Release version string, without a leading `v` |
| `.lean`    | The toolchain derivation itself               |

## API

### `toolchain`

```nix
crucible.lib.${system}.lean.toolchain {
  version ? "latest";  # "latest", a line ("4.37"), or an exact pinned release ("4.37.0")
}
```

- Versions are written without the upstream tag's leading `v` (`v4.37.0` is `4.37.0`). Only stable releases are pinned; release candidates and drafts are ignored, and `crucible update lean` refreshes the window.
- `latest` picks the newest pinned release with a build for the current system, and a line picks the newest such release in that line. Releases live in a window of recent pins ordered by upstream publish date; an exact release that has left the window fails at evaluation time with the pinned releases listed.
- A release that has no archive for the current system is skipped by `latest` and lines, and fails for an exact version with a message naming the systems upstream ships.
- `crucible update lean --version <release>` pins one release explicitly.

### `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [ (crucible.lib.${system}.lean.toolchain { }) ];
};
```

Lean finds its library tree and bundled toolchain relative to the installed `lean` and `lake` executables, so a dev shell only needs the toolchain on `PATH`.

## Home Manager

```nix
programs.crucible.lean = {
  enable = true;
  # package = inputs.crucible.lib.${pkgs.stdenv.hostPlatform.system}.lean.toolchain { version = "4.37"; };
  extraPackages = [ ];
};
```

## How a toolchain is built

1. `lib/lean/toolchain.nix` resolves the requested version against the window in `data/lean/lean.json`.
2. `lib/lean/lean.nix` streams the upstream `.tar.zst` archive through `zstd` and `tar` straight into the store path, dropping the archive's `lean-<version>-<platform>/` root.
3. On Linux `patchelf` sets the executables' ELF interpreters to the store's loader while keeping their `$ORIGIN` RUNPATHs. The archive's static C/C++ and system libraries are linked into `lib/lean`, where Lean's linker flags look for them, and `leanc` and `lake` are wrapped to use Nix's wrapped gcc so `lake build` produces store-linked executables; `llvm-ar` points at Nix's `ar` and the unused bundled glibc is removed. The macOS binaries are not stripped, preserving their code signatures.

## Pin verification

`crucible update lean` records GitHub's SHA-256 digest for every asset it pins in `data/lean/lean.json`. `crucible update --check` re-verifies every release in the window against those digests.
