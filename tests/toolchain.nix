# Tests the composable devShell builder (`coffee.lib.${system}.toolchain`),
# project auto-detection from `dir`, passthru `.toolchains`, `packages` callbacks,
# and opt-in uv `.venv` / `bun` / `forge` integration.
{ pkgs, coffee }:
let
  inherit (pkgs) lib;
  inherit (coffee) toolchain;
  hasForge = coffee.rust.forgeSupports coffee.rust.stable;
  hasBlaze = lib.elem pkgs.stdenv.hostPlatform.system coffee.blaze.systems;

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
    node = coffee.node.toolchain {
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

  hasAndroid = lib.elem pkgs.stdenv.hostPlatform.system coffee.android.systems;

  # Pinned JVM + Android composition matching an Android/Xposed project
  # (evoatmo): Temurin JDK 17, pinned Gradle and Kotlin bound to that JDK,
  # ktlint, Android SDK 36 from data/android/android.json, scrcpy, Python 3
  # without uv, and extra tooling (`just`).
  evoatmoShell =
    if hasAndroid then
      toolchain {
        java = {
          version = 17;
          gradle = true;
        };
        kotlin = {
          ktlint = true;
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
        python = {
          uv = false;
        };
        packages = p: [ p.just ];
      }
    else
      null;

  javaFullShell = toolchain {
    java = {
      version = 17;
      gradle = true;
      maven = true;
      lombok = true;
    };
  };

  standaloneKotlinShell = toolchain {
    kotlin = {
      javaVersion = 17;
      ktlint = true;
    };
  };

  androidDefaultShell =
    if hasAndroid then
      toolchain {
        android = {
          acceptLicense = true;
          buildToolsVersions = [ "36.0.0" ];
          platformVersions = [ "36" ];
        };
      }
    else
      null;

  androidUnlicensedEval =
    builtins.tryEval
      (toolchain {
        android = {
          buildToolsVersions = [ "36.0.0" ];
          platformVersions = [ "36" ];
        };
      }).drvPath;

  kotlinMismatchEval =
    builtins.tryEval
      (toolchain {
        java = {
          version = 17;
        };
        kotlin = {
          javaVersion = 21;
        };
      }).drvPath;

  badJavaEval =
    builtins.tryEval
      (toolchain {
        java = {
          version = 999;
        };
      }).drvPath;

  fakeSdk = pkgs.runCommand "coffee-fake-android-sdk" { } ''
    mkdir -p "$out/libexec/android-sdk/platform-tools"
    touch "$out/libexec/android-sdk/platform-tools/adb"
  '';
  androidHookShell =
    if hasAndroid then
      toolchain {
        android = {
          acceptLicense = true;
          buildToolsVersions = [ "36.0.0" ];
          platformVersions = [ "36" ];
          preferLocal = true;
          localProperties = true;
        };
      }
    else
      null;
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
  if hasAndroid then
    evoatmoShell.toolchains ? java
    && evoatmoShell.toolchains ? kotlin
    && evoatmoShell.toolchains ? android
    && evoatmoShell.toolchains ? python
    && evoatmoShell.toolchains.python.uv == null
    && lib.hasPrefix "17." evoatmoShell.toolchains.java.version
    && evoatmoShell.toolchains.java.gradle != null
    && evoatmoShell.toolchains.kotlin.jdk.drvPath == evoatmoShell.toolchains.java.jdk.drvPath
    && evoatmoShell.toolchains.kotlin.ktlint != null
    && evoatmoShell.toolchains.android.scrcpy != null
    && evoatmoShell.toolchains.android.sdk.pname == "android-sdk"
    && evoatmoShell.JAVA_HOME == "${evoatmoShell.toolchains.java.jdk}"
    && !(evoatmoShell ? ANDROID_HOME)
    && androidDefaultShell.ANDROID_HOME == androidDefaultShell.toolchains.android.sdkRoot
    && androidDefaultShell.ANDROID_SDK_ROOT == androidDefaultShell.toolchains.android.sdkRoot
  else
    true
);
assert javaFullShell.toolchains.java.maven != null;
assert javaFullShell.toolchains.java.lombok != null;
assert lib.hasPrefix "17." standaloneKotlinShell.toolchains.kotlin.jdk.version;
assert standaloneKotlinShell.JAVA_HOME == "${standaloneKotlinShell.toolchains.kotlin.jdk}";
assert !androidUnlicensedEval.success;
assert !kotlinMismatchEval.success;
assert !badJavaEval.success;
assert (
  if hasAndroid && pkgs.stdenv.hostPlatform.isLinux then
    evoatmoShell.stdenv.drvPath != pkgs.stdenvNoCC.drvPath
  else if hasAndroid then
    evoatmoShell.stdenv.drvPath == pkgs.stdenvNoCC.drvPath
  else
    true
);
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
    &&
      (toolchain {
        rust = {
          forge = true;
        };
      }).toolchains.rust.forge.pname == "forge"
  else
    true
);
{
  toolchain-shell =
    pkgs.runCommand "coffee-check-toolchain-shell"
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
    pkgs.runCommand "coffee-check-toolchain-single-node"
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
// lib.optionalAttrs hasAndroid {
  # Exercise the android shellHook (preferLocal SDK resolution, PATH entries,
  # and local.properties creation/repair) without downloading the real SDK.
  toolchain-android-hook =
    let
      hookScript =
        builtins.replaceStrings
          [ (builtins.unsafeDiscardStringContext androidHookShell.toolchains.android.sdkRoot) ]
          [
            "${fakeSdk}/libexec/android-sdk"
          ]
          (builtins.unsafeDiscardStringContext androidHookShell.shellHook);
    in
    pkgs.runCommand "coffee-check-toolchain-android-hook" { } ''
      set -euo pipefail
      export HOME="$TMPDIR/home"
      mkdir -p "$HOME"

      # 1. Falls back to the Nix SDK and writes local.properties.
      mkdir -p "$TMPDIR/fallback"
      (
        cd "$TMPDIR/fallback"
        unset ANDROID_HOME ANDROID_SDK_ROOT
        eval ${lib.escapeShellArg hookScript}
        test "$ANDROID_HOME" = "${fakeSdk}/libexec/android-sdk"
        test "$ANDROID_SDK_ROOT" = "${fakeSdk}/libexec/android-sdk"
        case ":$PATH:" in
          *":${fakeSdk}/libexec/android-sdk/platform-tools:${fakeSdk}/libexec/android-sdk/cmdline-tools/latest/bin:"*) ;;
          *) echo "PATH missing android tool dirs: $PATH"; exit 1 ;;
        esac
        grep -qx "sdk.dir=${fakeSdk}/libexec/android-sdk" local.properties
      )

      # 2. Prefers a local SDK and repairs a stale local.properties entry.
      local_sdk="$HOME/Android/Sdk"
      mkdir -p "$local_sdk" "$TMPDIR/local"
      printf 'sdk.dir=/nonexistent/old-sdk\nother=keep\n' > "$TMPDIR/local/local.properties"
      (
        cd "$TMPDIR/local"
        unset ANDROID_HOME ANDROID_SDK_ROOT
        eval ${lib.escapeShellArg hookScript}
        test "$ANDROID_HOME" = "$local_sdk"
        test "$ANDROID_SDK_ROOT" = "$local_sdk"
        grep -qx "sdk.dir=$local_sdk" local.properties
        grep -qx "other=keep" local.properties
      )

      # 3. Leaves an existing valid sdk.dir untouched.
      valid_sdk="$TMPDIR/existing-sdk"
      mkdir -p "$valid_sdk" "$TMPDIR/valid"
      printf 'sdk.dir=%s\n' "$valid_sdk" > "$TMPDIR/valid/local.properties"
      (
        cd "$TMPDIR/valid"
        unset ANDROID_HOME ANDROID_SDK_ROOT
        eval ${lib.escapeShellArg hookScript}
        grep -qx "sdk.dir=$valid_sdk" local.properties
      )

      # 4. Respects an explicit inherited ANDROID_HOME when preferLocal = true.
      custom_sdk="$TMPDIR/custom-sdk"
      mkdir -p "$custom_sdk" "$TMPDIR/custom"
      (
        cd "$TMPDIR/custom"
        export ANDROID_HOME="$custom_sdk"
        eval ${lib.escapeShellArg hookScript}
        test "$ANDROID_HOME" = "$custom_sdk"
        test "$ANDROID_SDK_ROOT" = "$custom_sdk"
      )

      # 5. Evaluates the evoatmo-shaped shell derivation without building the SDK.
      # ${builtins.unsafeDiscardStringContext evoatmoShell.drvPath}
      # ${builtins.unsafeDiscardStringContext javaFullShell.drvPath}
      # ${builtins.unsafeDiscardStringContext standaloneKotlinShell.drvPath}
      touch $out
    '';
}
