[← Back to README](../README.md) · [Templates](templates.md)

# Go

Coffee packages official `go.dev` releases with `GOTOOLCHAIN=local` baked into `go.env` and the shell setup hook so `go` never downloads another toolchain at runtime.

## Toolchain attributes

| Attribute        | Value                                            |
| ---------------- | ------------------------------------------------ |
| `.goroot`        | Path to `share/go` (the toolchain's `GOROOT`)    |
| `.buildGoModule` | nixpkgs' `buildGoModule` overridden onto this Go |

## API

### `toolchain`

```nix
coffee.lib.${system}.go.toolchain {
  version ? "stable";  # "stable", a line ("1.27") or an exact release ("1.27.4", "go1.27.4"),
                       # pinned in data/go/; any other exact release with `hashes`
  hashes ? null;       # { x86_64-linux = "sha256-..."; aarch64-darwin = "sha256-..."; ... }
}
```

- Pins hold the newest release of each line Go still supports, which is the two newest (1.26 and 1.27 today).
- For an unpinned exact release, run `nix run github:kiyors/coffee#coffee-full -- pin go <version>` to print per-system `hashes` from go.dev's release index.

### `fromGoMod`

```nix
coffee.lib.${system}.go.fromGoMod {
  file = ./go.mod;  # or ./go.work
  hashes ? null;    # per-system hashes if the file names an unpinned release newer than all pins
}
```

Reads `toolchain`, then `go` (matching the `go` command's minimum-version semantics):

- `go 1.26.2` or `toolchain go1.26.2` selects the oldest pinned release that is as new: the pinned 1.26 release (1.26.12 today), surviving scheduled patch updates.
- Older lines (e.g. `go 1.21`) advance to the oldest pinned release.
- Versions newer than every pin fail at evaluation time with instructions to update coffee or pass `hashes`.

## `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (coffee.lib.${system}.go.fromGoMod { file = ./go.mod; })
    pkgs.gopls
  ];
};
```

- `go.env` sets `GOTOOLCHAIN=local`, and the setup hook enforces `GOTOOLCHAIN=local` and unsets `GOROOT`.
- `cgo` uses the shell's C compiler (with nixpkgs' dynamic linker on Linux); without one, Go disables `cgo` automatically.
- **Why `gopls` comes from nixpkgs:** Go releases do not ship `gopls`, and nixpkgs' `pkgs.gopls` runs whichever `go` is on `PATH`.

## Package builds

```nix
(coffee.lib.${system}.go.fromGoMod { file = ./go.mod; }).buildGoModule {
  pname = "my-app";
  version = "0.1.0";
  src = ./.;
  vendorHash = null; # or the hash of vendored dependencies
}
```

## Home Manager

```nix
programs.coffee.go = {
  enable = true;
  # package = inputs.coffee.lib.${pkgs.stdenv.hostPlatform.system}.go.toolchain { version = "1.26"; };
  extraPackages = [ pkgs.gopls pkgs.golangci-lint ];
  goPath = "go";  # GOPATH=~/go, with ~/go/bin on PATH (or null to leave unset)
};
```

Warns when `GOROOT` is set or `GOTOOLCHAIN` is anything other than `local`.

## How a toolchain is built

1. `lib/go/toolchain.nix` resolves the version against `data/go/go.json` or per-system `hashes`.
2. `lib/go/go.nix` unpacks the archive into `share/go` without fixup (`dontFixup`: static binaries, preserves macOS signatures, avoids patching testdata), symlinks `bin/go` and `bin/gofmt`, and sets `GOTOOLCHAIN=local` in `go.env`.
