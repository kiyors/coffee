[← Back to README](../README.md) · [Templates](templates.md)

# Zig

Crucible packages official `ziglang.org` releases pinned from `index.json`.

## Toolchain attributes

| Attribute  | Value                      |
| ---------- | -------------------------- |
| `.zig`     | The `zig` derivation alone |
| `.version` | Release version string     |

## API

### `toolchain`

```nix
crucible.lib.${system}.zig.toolchain {
  version ? "stable";  # newest pinned release,
                       # a minor line ("0.15" -> newest patch of that line),
                       # or an exact pinned release ("0.15.2")
}
```

Unpinned lines or releases fail at evaluation time instead of downloading; `crucible update zig` pins the newest patch of every minor line in `index.json`.

### `fromBuildZigZon`

```nix
crucible.lib.${system}.zig.fromBuildZigZon { file = ./build.zig.zon; }
```

Reads `.minimum_zig_version` from `build.zig.zon` (string or pre-0.13 tuple form):

- Resolves `"0.15.0"` to the pinned `0.15` release (and keeps working as patches update).
- Never jumps across `0.x` minor lines because Zig changes language semantics between them.
- Fails at evaluation time if `.minimum_zig_version` is newer than its line's pin or on an unpinned line.

## `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [ (crucible.lib.${system}.zig.toolchain { }) ];
};
```

## Home Manager

```nix
programs.crucible.zig = {
  enable = true;
  # package = inputs.crucible.lib.${pkgs.stdenv.hostPlatform.system}.zig.toolchain { version = "0.15"; };
  extraPackages = [ pkgs.zls ];
};
```

## How a toolchain is built

1. `lib/zig/toolchain.nix` resolves the version against `data/zig/zig.json`.
2. `lib/zig/zig.nix` unpacks the official tarball directly into `$out/bin` (with `lib/` beside `bin/zig` so std resolves automatically).

## Why `master` is not pinned

`ziglang.org` publishes a rolling `master` snapshot that changes daily. Pinning it would rewrite `data/zig/zig.json` every day while resolving to a different compiler each time, so `crucible update zig` pins tagged releases only.
