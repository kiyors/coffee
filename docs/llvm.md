[← Back to README](../README.md) · [Templates](templates.md)

# LLVM

Crucible packages official `llvm/llvm-project` releases: clang, clang++, lld (`ld.lld`) and the LLVM tools from the upstream `.tar.zst` archives, pinned in `data/llvm/llvm.json` for `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`.

## Toolchain attributes

| Attribute  | Value                           |
| ---------- | ------------------------------- |
| `.version` | Release version string          |
| `.llvm`    | The toolchain derivation itself |

## API

### `toolchain`

```nix
crucible.lib.${system}.llvm.toolchain {
  version ? "latest";  # "latest", a line ("23.1"), or an exact pinned release ("23.1.5")
}
```

- Releases live in a window of recent pins ordered by upstream publish date; `latest` picks the newest release in the window with a build for the current system, and a line picks the newest such release in that line.
- Upstream does not build every platform for every release: the 23.1.6–23.1.8 releases published no macOS ARM64 archive. `latest` and a line skip releases that lack the current system; an exact release with no build fails at evaluation time and names the systems upstream ships.
- Unpinned releases fail at evaluation time instead of substituting another version. `crucible update llvm` refreshes the window, and `crucible update llvm --version <release>` pins one release explicitly.

### `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [ (crucible.lib.${system}.llvm.toolchain { }) ];
};
```

## Home Manager

```nix
programs.crucible.llvm = {
  enable = true;
  # package = inputs.crucible.lib.${pkgs.stdenv.hostPlatform.system}.llvm.toolchain { version = "23.1"; };
  extraPackages = [ pkgs.cmake pkgs.ninja ];
};
```

## How a toolchain is built

1. `lib/llvm/toolchain.nix` resolves the requested version against the window in `data/llvm/llvm.json`.
2. `lib/llvm/llvm.nix` fetches the upstream archive and streams it through `zstd` and `tar` into the store path. On Darwin the bundled `libc++` and `libunwind` libraries are left out so clang uses Nix's system libc++ stubs; on Linux `autoPatchelfHook` points the tools at the store's libraries.
3. `clang` and `clang++` are wrapped with nixpkgs' `wrapCCWith`, so Nix builds find the store's libc and C++ runtime rather than `/usr/include` or `/usr/lib`. `lld`, `llvm-*` and the rest of the release stay available directly.
4. The result is a `symlinkJoin` of the wrapped and raw trees; the executable is not stripped, preserving upstream's macOS signatures.

## Pin verification

`crucible update llvm` records GitHub's SHA-256 digest for every asset it pins in `data/llvm/llvm.json`. `crucible update --check` re-verifies every release in the window against those digests.
