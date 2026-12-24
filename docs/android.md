[← Back to README](../README.md) · [Template policy](template-policy.md)

# Java, Kotlin, and Android

`coffee.lib.${system}.toolchain` provides opt-in, **nixpkgs-backed** `java`, `kotlin`, and `android` helpers for JVM and Android development shells.

Unlike Rust, Node.js, Python, Go, Zig, Deno, Elm, Laravel, LLVM, and Lean, coffee does **not** pin JDK, Kotlin, Gradle, or Android SDK archives in `data/`. Vendor JDK licensing, build-time Gradle/Maven registry resolution, and Google's unfree Android SDK license make nixpkgs the right source (see [Template policy](template-policy.md)).

Supported systems are the same as the rest of coffee: `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` (`x86_64-darwin` is excluded because pinned nixpkgs dropped it).

## Quick start (Android / Kotlin / Gradle)

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { coffee, ... }:
    {
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          java = {
            version = 17; # pkgs.jdk17
            gradle = true;
          };
          kotlin = {
            ktlint = true; # automatically reuses java's JDK 17
          };
          android = {
            acceptLicense = true;
            buildToolsVersions = [ "36.0.0" ];
            platformVersions = [ "36" ];
            includeEmulator = false;
            scrcpy = true;
            preferLocal = true;
            localProperties = true;
          };
          python.uv = false; # bare python3 without uv
          packages = pkgs: [ pkgs.just ];
        };
      });
    };
}
```

## Options reference

All three arguments follow the standard `toolchain` normalization rules:

- `null` (default) or `false` — disabled
- `true` — enabled with defaults
- derivation — used directly as-is
- attrset — enabled with the options below

### `java`

| Option    | Type                 | Default | Description                                                                                                                   |
| --------- | -------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `version` | int or string        | `25`    | Selects `pkgs.jdk<version>` (for example `17`, `21`, `25`). Fails with a `coffee:` error if that attribute is not in nixpkgs. |
| `jdk`     | derivation or `null` | `null`  | Explicit JDK derivation; overrides `version`.                                                                                 |
| `gradle`  | bool or derivation   | `false` | When `true`, adds `pkgs.gradle.override { java = jdk; }`.                                                                     |
| `maven`   | bool or derivation   | `false` | When `true`, adds `pkgs.maven.override { jdk_headless = jdk; }`.                                                              |
| `lombok`  | bool or derivation   | `false` | When `true`, overrides `pkgs.lombok` with `jdk` and prepends `-javaagent:.../lombok.jar` to `JAVA_TOOL_OPTIONS` idempotently. |

Exports `JAVA_HOME` (both in `env` and in the `java` toolchain's `setupHook`). Exposed at `.toolchains.java` with passthru attributes `.jdk`, `.gradle`, `.maven`, `.lombok`, and `.version`.

### `kotlin`

| Option        | Type                  | Default | Description                                                                                                                     |
| ------------- | --------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `jdk`         | derivation or `null`  | `null`  | Explicit JDK derivation for `kotlin.override { jre = jdk; }`.                                                                   |
| `javaVersion` | int, string or `null` | `null`  | Selects `pkgs.jdk<javaVersion>` when `java` is disabled (defaults to `25`). Errors if set alongside a different `java.version`. |
| `ktlint`      | bool or derivation    | `false` | When `true`, includes `pkgs.ktlint`.                                                                                            |

When both `java` and `kotlin` are enabled, `kotlin` automatically reuses `java`'s JDK so `javac`, `gradle`, and `kotlinc` stay aligned. When `kotlin` is enabled without `java`, it exports `JAVA_HOME` for its selected JDK. Exposed at `.toolchains.kotlin` with passthru attributes `.kotlin`, `.ktlint`, and `.jdk`.

### `android`

Wraps `pkgs.androidenv.composeAndroidPackages`.

| Option               | Type               | Default | Description                                                                                                                                            |
| -------------------- | ------------------ | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `acceptLicense`      | bool               | `false` | Accepts Google's unfree Android SDK license when `pkgs.config` does not already set `allowUnfree = true` and `android_sdk.accept_license = true`.      |
| `buildToolsVersions` | list or `null`     | `null`  | Passed to `composeAndroidPackages` when non-null (for example `[ "36.0.0" ]`). When omitted, nixpkgs picks its default.                                |
| `platformVersions`   | list or `null`     | `null`  | Passed to `composeAndroidPackages` when non-null (for example `[ "36" ]`). When omitted, nixpkgs picks its default.                                    |
| `includeEmulator`    | bool               | `false` | Passed to `composeAndroidPackages`.                                                                                                                    |
| `composeArgs`        | attrset            | `{ }`   | Extra arguments merged last into `composeAndroidPackages` (for example `includeNDK`, `ndkVersions`, `cmakeVersions`, `abiVersions`, `includeSources`). |
| `scrcpy`             | bool or derivation | `false` | When `true`, includes `pkgs.scrcpy` for device mirroring.                                                                                              |
| `nativeLibs`         | bool               | `true`  | Adds `pkgs.ncurses` and `pkgs.zlib`, and on Linux adds `pkgs.patchelf` and switches the shell to `pkgs.mkShell` (providing a C compiler via `stdenv`). |
| `preferLocal`        | bool               | `false` | When `false`, sets `ANDROID_HOME` and `ANDROID_SDK_ROOT` in `env` and overwrites them in `shellHook`. When `true`, prefers a local SDK (see below).    |
| `localProperties`    | bool               | `false` | When `true` and `$PWD` is writable, creates `local.properties` or repairs a stale `sdk.dir=` entry (see below).                                        |

Always prepends `$ANDROID_HOME/platform-tools:$ANDROID_HOME/cmdline-tools/latest/bin` to `PATH` in `shellHook`. Exposed at `.toolchains.android` with passthru attributes `.sdk`, `.composition`, `.scrcpy`, and `.sdkRoot`.

## License handling

Enabling `android` requires Google's unfree Android SDK license. You can either:

1. Pass `android.acceptLicense = true;` in `coffee.lib.${system}.toolchain` (recommended when using coffee's default `nixpkgs.legacyPackages`). Coffee re-imports `pkgs.path` with `allowUnfree = true` and `android_sdk.accept_license = true` **only** for `androidenv.composeAndroidPackages`; free companion packages (`jdk`, `gradle`, `kotlin`, `ktlint`, `scrcpy`, `ncurses`, `zlib`, `patchelf`) continue to come from your original `pkgs`.
2. Pass a `pkgs` that already has both `config.allowUnfree = true` and `config.android_sdk.accept_license = true`, in which case `acceptLicense` is not required and no re-import happens.

If neither is set, evaluation fails with an actionable `coffee:` error.

## Local SDK discovery and `local.properties`

- **`preferLocal = false` (default):** reproducible Nix behavior. `ANDROID_HOME` and `ANDROID_SDK_ROOT` are exported in `env` and reset in `shellHook` to `${androidSdk}/libexec/android-sdk`.
- **`preferLocal = true`:** omits `ANDROID_HOME`/`ANDROID_SDK_ROOT` from `env` so `shellHook` can inspect the incoming environment first:
  1. Keeps an already-set, non-empty `ANDROID_HOME`.
  2. Otherwise checks `$HOME/Library/Android/sdk` (macOS), then `$HOME/Android/Sdk` (Linux).
  3. Falls back to the Nix-provided `${androidSdk}/libexec/android-sdk`.
     Then exports `ANDROID_SDK_ROOT="$ANDROID_HOME"` and adds `platform-tools` and `cmdline-tools/latest/bin` to `PATH`.
- **`localProperties = true`:** only runs when `ANDROID_HOME` is non-empty and `$PWD` is writable (`[ -w . ]`):
  - If `local.properties` does not exist, creates it with `sdk.dir=$ANDROID_HOME`.
  - If `local.properties` exists and its `sdk.dir=` entry points to a non-existent directory, rewrites that line atomically with `mktemp` (no `.bak` file left behind, portable across GNU and BSD `sed`).
  - If `local.properties` already points to an existing directory (or has no `sdk.dir=`), leaves it untouched.

## More examples

### Java with Maven and Lombok

```nix
coffee.lib.${system}.toolchain {
  java = {
    version = 21;
    maven = true;
    lombok = true;
  };
}
```

### Standalone Kotlin with ktlint

```nix
coffee.lib.${system}.toolchain {
  kotlin = {
    javaVersion = 17;
    ktlint = true;
  };
}
```

### Android NDK and CMake via `composeArgs`

```nix
coffee.lib.${system}.toolchain {
  android = {
    acceptLicense = true;
    buildToolsVersions = [ "36.0.0" ];
    platformVersions = [ "36" ];
    composeArgs = {
      includeNDK = true;
      ndkVersions = [ "27.0.12077973" ];
      includeCmake = true;
      cmakeVersions = [ "3.22.1" ];
    };
  };
}
```

### Passing a prebuilt derivation

When you already compose your own SDK or JDK, pass the derivation directly:

```nix
coffee.lib.${system}.toolchain {
  java = pkgs.jdk17;
  android = myAndroidComposition.androidsdk;
}
```

When a raw derivation is passed for `android`, coffee skips license re-importing and `nativeLibs`, `preferLocal`, and `localProperties` default to `false`; it still sets `ANDROID_HOME`, `ANDROID_SDK_ROOT`, and `PATH` from `${android}/libexec/android-sdk`.

## Common errors

| Error                                                                       | Fix                                                                                                  |
| --------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| ``coffee: `android` requires an unfree Android SDK license.``               | Set `android.acceptLicense = true;` or configure `nixpkgs` with `allowUnfree` and `accept_license`.  |
| ``coffee: `kotlin.javaVersion` (...) disagrees with `java.version` (...).`` | Drop `kotlin.javaVersion` to reuse `java`'s JDK, or set both to the same version.                    |
| `coffee: Java version "..." has no pkgs.jdk... in nixpkgs.`                 | Choose a JDK major present in your nixpkgs (e.g., `17`, `21`, `25`), or pass `java.jdk = pkgs.<…>;`. |
