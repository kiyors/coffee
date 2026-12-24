[← Back to README](../README.md) · [Template policy](template-policy.md)

# Java, Kotlin, and Android

Coffee pins **Eclipse Temurin LTS JDKs**, **Gradle**, **Kotlin**, and the **Android SDK** directly in `data/`, refreshed by `coffee update java|kotlin|android` and evaluated offline without `androidenv` or unfree nixpkgs re-imports.

| Component   | Upstream source                                      | Data file                   | Supported systems                                 | Checksum anchor                    |
| ----------- | ---------------------------------------------------- | --------------------------- | ------------------------------------------------- | ---------------------------------- |
| **JDK**     | Adoptium API (Temurin LTS ≥ 17)                      | `data/java/java.json`       | `x86_64-linux`, `aarch64-linux`, `aarch64-darwin` | SHA-256 over HTTPS (drift-checked) |
| **Gradle**  | `services.gradle.org/versions/all` (newest 2 lines)  | `data/java/gradle.json`     | universal JVM zip                                 | SHA-256 over HTTPS (drift-checked) |
| **Kotlin**  | `JetBrains/kotlin` GitHub releases (rolling window)  | `data/kotlin/kotlin.json`   | universal JVM zip                                 | GitHub API `sha256:` asset digest  |
| **Android** | `dl.google.com/android/repository/repository2-3.xml` | `data/android/android.json` | `x86_64-linux`, `aarch64-darwin` only             | SHA-1 SRI from Google's XML index  |

> [!NOTE]
> Google publishes native Linux host binaries (`cmdline-tools`, `platform-tools`, `build-tools`) for `x86_64-linux` only in `repository2-3.xml`, not `aarch64-linux`. `coffee.lib.${system}.android.toolchain` rejects `aarch64-linux` at evaluation time with a clear `coffee:` error, matching `blaze`'s subset pattern.
>
> Optional companion tools `maven`, `lombok`, `ktlint`, and `scrcpy` stay opt-in from `pkgs`.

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
            version = 17; # Temurin JDK 17 from data/java/java.json
            gradle = true; # Gradle from data/java/gradle.json, wrapped onto JDK 17
          };
          kotlin = {
            ktlint = true; # Kotlin from data/kotlin/kotlin.json, wrapped onto JDK 17
          };
          android = {
            acceptLicense = true;
            buildToolsVersions = [ "36.0.0" ];
            platformVersions = [ "36" ];
            scrcpy = true;
            preferLocal = true;
            localProperties = true;
          };
          python.uv = false;
          packages = pkgs: [ pkgs.just ];
        };
      });
    };
}
```

## Standalone library APIs

```nix
# Temurin JDK + optional pinned Gradle
coffee.lib.${system}.java.toolchain {
  version = 17;   # "lts", "latest", 17, 21, 25, or an exact pinned version
  gradle = true;  # bool, line ("8"/"9"), exact version, or derivation
  maven = false;  # optional nixpkgs maven overridden to this JDK
  lombok = false; # optional nixpkgs lombok + idempotent JAVA_TOOL_OPTIONS agent
}

# Kotlin compiler (universal zip wrapped onto a Temurin JDK)
coffee.lib.${system}.kotlin.toolchain {
  version = "latest"; # "latest", line, or exact version in data/kotlin/kotlin.json
  jdk = null;         # explicit JDK derivation (otherwise pinned Temurin)
  javaVersion = "lts";
  ktlint = false;     # optional nixpkgs ktlint
}

# Android SDK assembled directly from data/android/android.json
coffee.lib.${system}.android.toolchain {
  acceptLicense = true;
  buildToolsVersions = [ "36.0.0" ]; # null selects newest pinned build-tools
  platformVersions = [ "36" ];       # null selects newest pinned API level
}
```

## Composable `toolchain` options

### `java`

| Option    | Type                 | Default | Description                                                                                             |
| --------- | -------------------- | ------- | ------------------------------------------------------------------------------------------------------- |
| `version` | int or string        | `"lts"` | Pinned Temurin LTS major (`17`, `21`, `25`), `"lts"`, `"latest"`, or exact version.                     |
| `jdk`     | derivation or `null` | `null`  | Explicit JDK derivation; overrides `version`.                                                           |
| `gradle`  | bool, str, int, drv  | `false` | Adds pinned Gradle from `data/java/gradle.json`, wrapped with `JAVA_HOME` pointing at the selected JDK. |
| `maven`   | bool or derivation   | `false` | Optional nixpkgs `maven` overridden to the selected JDK.                                                |
| `lombok`  | bool or derivation   | `false` | Optional nixpkgs `lombok` plus idempotent `-javaagent:` in `JAVA_TOOL_OPTIONS`.                         |

Exports `JAVA_HOME` and exposes `.toolchains.java.{jdk,gradle,maven,lombok,version,javaHome}`.

### `kotlin`

| Option        | Type                  | Default    | Description                                                                                        |
| ------------- | --------------------- | ---------- | -------------------------------------------------------------------------------------------------- |
| `version`     | string                | `"latest"` | `"latest"`, a pinned line, or an exact release in `data/kotlin/kotlin.json`.                       |
| `jdk`         | derivation or `null`  | `null`     | Explicit JDK derivation. Defaults to `java`'s JDK when both are enabled in `toolchain`.            |
| `javaVersion` | int, string or `null` | `null`     | Temurin LTS major when `java` is disabled. Errors if it disagrees with an explicit `java.version`. |
| `ktlint`      | bool or derivation    | `false`    | Optional nixpkgs `ktlint`.                                                                         |

Exports `JAVA_HOME` and exposes `.toolchains.kotlin.{kotlin,ktlint,jdk,version}`.

### `android`

| Option               | Type               | Default | Description                                                                                                        |
| -------------------- | ------------------ | ------- | ------------------------------------------------------------------------------------------------------------------ |
| `acceptLicense`      | bool               | `false` | Required opt-in accepting Google's unfree Android SDK license; writes standard `licenses/` marker hashes.          |
| `buildToolsVersions` | list or `null`     | `null`  | Pinned build-tools versions from `data/android/android.json` (e.g. `[ "36.0.0" ]`).                                |
| `platformVersions`   | list or `null`     | `null`  | Pinned Android API levels from `data/android/android.json` (e.g. `[ "36" ]`).                                      |
| `scrcpy`             | bool or derivation | `false` | Optional nixpkgs `scrcpy`.                                                                                         |
| `nativeLibs`         | bool               | `true`  | Adds `pkgs.ncurses` and `pkgs.zlib`, and on Linux adds `pkgs.patchelf` and switches to `pkgs.mkShell` (`needsCC`). |
| `preferLocal`        | bool               | `false` | Keeps inherited `ANDROID_HOME`, then checks `$HOME/Library/Android/sdk` / `$HOME/Android/Sdk`, else the Nix SDK.   |
| `localProperties`    | bool               | `false` | Creates or repairs stale `sdk.dir=` in `local.properties` when `$PWD` is writable (portable `mktemp` rewrite).     |

Always puts `$ANDROID_HOME/platform-tools:$ANDROID_HOME/cmdline-tools/latest/bin` on `PATH` and exposes `.toolchains.android.{sdk,scrcpy,sdkRoot}`.

## Updating pins

```sh
coffee-full update java     # refreshes data/java/java.json and data/java/gradle.json
coffee-full update kotlin   # refreshes data/kotlin/kotlin.json (supports --version)
coffee-full update android  # refreshes data/android/android.json from repository2-3.xml
coffee-full update --check java
coffee-full update --check kotlin
coffee-full update --check android
```

## Common errors

| Error                                                                           | Fix                                                                               |
| ------------------------------------------------------------------------------- | --------------------------------------------------------------------------------- |
| `coffee: Android SDK requires accepting Google's unfree Android SDK license.`   | Set `android.acceptLicense = true;`.                                              |
| `coffee: Android SDK has no upstream host binaries for aarch64-linux.`          | Use `x86_64-linux` or `aarch64-darwin` (Google ships no arm64 Linux host tools).  |
| `coffee: Android build-tools "..." is not pinned in data/android/android.json.` | Use one of the listed pinned versions, or run `coffee-full update android`.       |
| ``coffee: `kotlin.javaVersion` (...) disagrees with `java.version` (...).``     | Drop `kotlin.javaVersion` to reuse `java`'s JDK, or set both to the same version. |
| `coffee: Java "..." matches no pinned release (...).`                           | Use a pinned Temurin LTS major (e.g. `17`, `21`, `25`), or pass `java.jdk`.       |
