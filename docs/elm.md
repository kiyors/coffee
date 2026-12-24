[← Back to README](../README.md) · [Templates](templates.md)

# Elm

Coffee installs the native compiler executable from npm's `@elm_binaries/<platform>` packages directly, with no npm or Node.js required at runtime.

## API

### `toolchain`

```nix
coffee.lib.${system}.elm.toolchain {
  version ? "latest";  # "latest" (pinned compiler) or exact pinned version
  hashes ? null;       # per-system SRI hashes for an unpinned compiler, from `pin elm`
}
```

- Versions use `elm.json` form: today it is 0.19.3.
- Upstream npm publishes `elm@0.19.3-0` with `-0` in tarball URLs (`https://registry.npmjs.org/@elm_binaries/linux_x64/-/linux_x64-0.19.3-0.tgz`), while coffee's pin, `version` argument, and `elm --version` use `0.19.3`.
- Supported on `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` (npm publishes no `x86_64-darwin` binary).
- Unpinned versions fail at evaluation time; run `coffee pin elm <version>` or `coffee update elm`.

### `fromElmJson`

```nix
coffee.lib.${system}.elm.fromElmJson { file = ./elm.json; }
```

Reads `elm-version` from `elm.json` and resolves it offline against `data/elm/elm.json` (or fails with instructions to update coffee or pass `hashes`).

```nix
devShells.default = pkgs.mkShellNoCC {
  packages = [
    (coffee.lib.${system}.elm.fromElmJson { file = ./elm.json; })
    pkgs.elm2nix
  ];
};
```

> [!NOTE]
> `elm2nix` is an app-level generator and stays in nixpkgs alongside the pinned compiler (both are included in the `#elm` template).

## Home Manager

```nix
programs.coffee.elm = {
  enable = true;
  # package = inputs.coffee.lib.${pkgs.stdenv.hostPlatform.system}.elm.toolchain { version = "0.19.3"; };
  extraPackages = [ pkgs.elm2nix ];
};
```

## Pin verification (`coffee pin elm`)

`coffee update elm` and `coffee pin elm` verify each platform tarball's SHA-512 `dist.integrity` against npm's registry signature using pinned signing keys before printing or storing hashes:

```
$ nix run github:kiyors/coffee#coffee-full -- pin elm 0.19.3
elm: 0.19.3

x86_64-linux: https://registry.npmjs.org/@elm_binaries/linux_x64/-/linux_x64-0.19.3-0.tgz sha512-x+WXN...
aarch64-linux: https://registry.npmjs.org/@elm_binaries/linux_arm64/-/linux_arm64-0.19.3-0.tgz sha512-MRIB...
aarch64-darwin: https://registry.npmjs.org/@elm_binaries/darwin_arm64/-/darwin_arm64-0.19.3-0.tgz sha512-Kp6w...

toolchain {
  version = "0.19.3";
  hashes = {
    x86_64-linux = "sha512-x+WXN...";
    aarch64-linux = "sha512-MRIB...";
    aarch64-darwin = "sha512-Kp6w...";
  };
};
```
