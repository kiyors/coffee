# Composable devShell builder over coffee's language toolchains.
#
# Resolves explicit language settings and/or project files in `dir` offline,
# chooses `mkShell` vs `mkShellNoCC` from whether a C linker is needed,
# optionally manages a uv `.venv`, and exposes every resolved toolchain under
# `.toolchains` so `packages` outputs (like `buildRustPackage`) can reuse them.
{ pkgs, coffee }:
let
  inherit (pkgs) lib;
  inherit (pkgs.stdenv.hostPlatform) system;

  hasFile = dir: name: dir != null && builtins.pathExists (dir + "/${name}");

  firstExisting =
    dir: names:
    let
      found = lib.findFirst (hasFile dir) null names;
    in
    if found == null then null else dir + "/${found}";

  # Normalize a language spec:
  # - null  => { active = detect; args = {}; }
  # - false => { active = false; }
  # - true  => { active = true; args = {}; }
  # - drv   => { drv = spec; }
  # - set   => { active = true; args = spec; }
  normalize =
    spec: detected:
    if spec == null then
      {
        active = detected;
        args = { };
      }
    else if spec == false then
      { active = false; }
    else if spec == true then
      {
        active = true;
        args = { };
      }
    else if lib.isDerivation spec then
      { drv = spec; }
    else if builtins.isAttrs spec then
      {
        active = true;
        args = spec;
      }
    else
      throw "coffee: toolchain option expected bool, attrset, derivation, or null; got ${builtins.typeOf spec}.";

  resolveWith =
    spec: detected: build:
    let
      norm = normalize spec detected;
    in
    norm.drv or (if !norm.active then null else build norm.args);
in
{
  dir ? null,
  rust ? null,
  node ? null,
  deno ? null,
  python ? null,
  go ? null,
  zig ? null,
  elm ? null,
  laravel ? null,
  llvm ? null,
  lean ? null,
  tsrs ? null,
  blaze ? null,
  forge ? null,
  bun ? null,
  java ? null,
  kotlin ? null,
  android ? null,
  packages ? [ ],
  cc ? null,
  stdenv ? null,
  venv ? false,
  nodeBin ? false,
  env ? { },
  shellHook ? "",
  inputsFrom ? [ ],
  name ? "coffee-shell",
  passthru ? { },
  shellAttrs ? { },
}:
let
  rustFile = firstExisting dir [
    "rust-toolchain.toml"
    "rust-toolchain"
  ];
  rustPkg = resolveWith rust (rustFile != null) (
    args:
    if args ? file then
      coffee.rust.fromToolchainFile args
    else if rustFile != null then
      coffee.rust.fromToolchainFile ({ file = rustFile; } // args)
    else
      coffee.rust.toolchain args
  );

  nodeFile = firstExisting dir [ "package.json" ];
  nodeArgsClean = args: builtins.removeAttrs args [ "binPath" ];
  nodeBinEnabled = nodeBin || (builtins.isAttrs node && (node.binPath or false));
  nodePkg = resolveWith node (nodeFile != null) (
    rawArgs:
    let
      args = nodeArgsClean rawArgs;
    in
    if args ? file then
      coffee.node.fromPackageJson args
    else if nodeFile != null then
      coffee.node.fromPackageJson ({ file = nodeFile; } // args)
    else
      coffee.node.toolchain args
  );

  denoFile = firstExisting dir [
    "deno.json"
    "deno.jsonc"
  ];
  denoPkg = resolveWith deno (denoFile != null) coffee.deno.toolchain;

  pythonFile = firstExisting dir [
    "pyproject.toml"
    ".python-version"
  ];
  pythonVenv = venv || (builtins.isAttrs python && (python.venv or false));
  pythonPkg = resolveWith python (pythonFile != null) (
    rawArgs:
    let
      args = builtins.removeAttrs rawArgs [ "venv" ];
    in
    if args ? file then
      if lib.hasSuffix ".toml" (toString args.file) then
        coffee.python.fromPyprojectToml args
      else
        coffee.python.fromPythonVersion args
    else if pythonFile != null then
      if lib.hasSuffix ".toml" (toString pythonFile) then
        coffee.python.fromPyprojectToml ({ file = pythonFile; } // args)
      else
        coffee.python.fromPythonVersion ({ file = pythonFile; } // args)
    else
      coffee.python.toolchain args
  );

  goFile = firstExisting dir [
    "go.mod"
    "go.work"
  ];
  goPkg = resolveWith go (goFile != null) (
    args:
    if args ? file then
      coffee.go.fromGoMod args
    else if goFile != null then
      coffee.go.fromGoMod ({ file = goFile; } // args)
    else
      coffee.go.toolchain args
  );

  zigFile = firstExisting dir [ "build.zig.zon" ];
  zigPkg = resolveWith zig (zigFile != null) (
    args:
    if args ? file then
      coffee.zig.fromBuildZigZon args
    else if zigFile != null then
      coffee.zig.fromBuildZigZon (
        {
          file = zigFile;
          fallback = true;
        }
        // args
      )
    else
      coffee.zig.toolchain args
  );

  elmFile = firstExisting dir [ "elm.json" ];
  elmPkg = resolveWith elm (elmFile != null) (
    args:
    if args ? file then
      coffee.elm.fromElmJson args
    else if elmFile != null then
      coffee.elm.fromElmJson ({ file = elmFile; } // args)
    else
      coffee.elm.toolchain args
  );

  laravelPkg = resolveWith laravel false coffee.laravel.toolchain;
  llvmPkg = resolveWith llvm false coffee.llvm.toolchain;
  leanPkg = resolveWith lean false coffee.lean.toolchain;
  tsrsPkg = resolveWith tsrs false coffee.tsrs.toolchain;

  blazePkg =
    if blaze == null || blaze == false then
      null
    else if lib.isDerivation blaze then
      blaze
    else if blaze == true then
      if builtins.elem system coffee.blaze.systems then coffee.blaze.toolchain { } else null
    else if builtins.isAttrs blaze then
      coffee.blaze.toolchain blaze
    else
      throw "coffee: `blaze` in toolchain expected bool, attrset, derivation, or null.";

  forgePkg =
    if forge == null || forge == false then
      null
    else if lib.isDerivation forge then
      forge
    else if rustPkg == null then
      throw "coffee: `forge` in toolchain requires `rust` to be enabled or passed."
    else if forge == true then
      coffee.rust.forge { toolchain = rustPkg; }
    else if builtins.isAttrs forge then
      coffee.rust.forge ({ toolchain = rustPkg; } // forge)
    else
      throw "coffee: `forge` in toolchain expected bool, attrset, derivation, or null.";

  bunPkg =
    if bun == null || bun == false then
      null
    else if lib.isDerivation bun then
      bun
    else if bun == true then
      (coffee.node.toolchain {
        vitePlus = false;
        packageManager = "bun@1";
      }).packageManager
    else if builtins.isString bun then
      (coffee.node.toolchain {
        vitePlus = false;
        packageManager = "bun@${bun}";
      }).packageManager
    else if builtins.isAttrs bun then
      (coffee.node.toolchain {
        vitePlus = false;
        packageManager = "bun@${bun.version or "1"}";
      }).packageManager
    else
      throw "coffee: `bun` in toolchain expected bool, version string, attrset, derivation, or null.";

  joinWithSetupHook = import ./join.nix { inherit lib pkgs; };

  # Resolve java (pinned Eclipse Temurin JDK + optional Gradle from data/java/).
  javaNorm = normalize java false;
  javaIsDrv = javaNorm ? drv;
  javaArgs = if javaNorm.active or false then javaNorm.args else { };
  javaEnabled = javaIsDrv || (javaNorm.active or false);
  javaPkg =
    if !javaEnabled then
      null
    else if javaIsDrv then
      javaNorm.drv
    else
      coffee.java.toolchain (
        builtins.removeAttrs javaArgs [ "version" ]
        // {
          version = javaArgs.version or "lts";
        }
      );
  javaJdk =
    if javaPkg == null then
      null
    else if javaIsDrv then
      javaPkg
    else
      javaPkg.jdk;
  javaRequestedMajor =
    if javaArgs ? version && javaArgs.version != null then toString javaArgs.version else null;

  # Resolve kotlin (pinned JetBrains/kotlin release from data/kotlin/, reusing
  # `java`'s JDK when both are enabled).
  kotlinNorm = normalize kotlin false;
  kotlinIsDrv = kotlinNorm ? drv;
  kotlinArgs = if kotlinNorm.active or false then kotlinNorm.args else { };
  kotlinEnabled = kotlinIsDrv || (kotlinNorm.active or false);
  kotlinJavaVersion = kotlinArgs.javaVersion or null;
  kotlinMismatch =
    javaJdk != null
    && kotlinJavaVersion != null
    && javaRequestedMajor != null
    && toString kotlinJavaVersion != javaRequestedMajor;
  kotlinPkg =
    if !kotlinEnabled then
      null
    else if kotlinIsDrv then
      kotlinNorm.drv
    else if kotlinMismatch then
      throw ''
        coffee: `kotlin.javaVersion` (${toString kotlinJavaVersion}) disagrees with `java.version` (${javaRequestedMajor}).
        Remove `kotlin.javaVersion` to reuse `java`'s JDK, or set both to the same version.
      ''
    else
      coffee.kotlin.toolchain (
        kotlinArgs
        // lib.optionalAttrs ((kotlinArgs.jdk or null) == null && javaJdk != null) {
          jdk = javaJdk;
        }
      );
  kotlinJdk = if kotlinPkg == null || kotlinIsDrv then null else kotlinPkg.jdk;

  # Resolve Android SDK from data/android/android.json (no nixpkgs androidenv).
  androidNorm = normalize android false;
  androidIsDrv = androidNorm ? drv;
  androidArgs = if androidNorm.active or false then androidNorm.args else { };
  androidEnabled = androidIsDrv || (androidNorm.active or false);
  androidSdk =
    if !androidEnabled then
      null
    else if androidIsDrv then
      androidNorm.drv
    else
      coffee.android.toolchain {
        acceptLicense = androidArgs.acceptLicense or false;
        buildToolsVersions = androidArgs.buildToolsVersions or null;
        platformVersions = androidArgs.platformVersions or null;
      };
  androidScrcpy =
    let
      spec = androidArgs.scrcpy or false;
    in
    if !androidEnabled || androidIsDrv || spec == false || spec == null then
      null
    else if lib.isDerivation spec then
      spec
    else if spec == true then
      pkgs.scrcpy
    else
      throw "coffee: `android.scrcpy` expected bool, derivation, or null.";
  androidNativeLibs = if androidIsDrv then false else androidArgs.nativeLibs or true;
  androidPreferLocal = if androidIsDrv then false else androidArgs.preferLocal or false;
  androidLocalProperties = if androidIsDrv then false else androidArgs.localProperties or false;
  androidSdkRoot = if androidSdk == null then null else "${androidSdk}/libexec/android-sdk";
  androidPkg =
    if !androidEnabled then
      null
    else if androidIsDrv then
      androidNorm.drv
    else
      joinWithSetupHook {
        name = "android-toolchain";
        paths = [
          androidSdk
        ]
        ++ lib.optional (androidScrcpy != null) androidScrcpy
        ++ lib.optionals androidNativeLibs (
          [
            pkgs.ncurses
            pkgs.zlib
          ]
          ++ lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.patchelf
        );
        passthru = {
          sdk = androidSdk;
          scrcpy = androidScrcpy;
          sdkRoot = androidSdkRoot;
        };
        meta = {
          description = "Android SDK environment${lib.optionalString (androidScrcpy != null) " with scrcpy"}";
        };
      };

  activeJavaHome =
    if javaJdk != null then
      "${javaJdk}"
    else if kotlinJdk != null then
      "${kotlinJdk}"
    else
      null;

  toolchains = lib.filterAttrs (_: v: v != null) {
    rust = rustPkg;
    node = nodePkg;
    deno = denoPkg;
    python = pythonPkg;
    go = goPkg;
    zig = zigPkg;
    elm = elmPkg;
    laravel = laravelPkg;
    llvm = llvmPkg;
    lean = leanPkg;
    tsrs = tsrsPkg;
    blaze = blazePkg;
    forge = forgePkg;
    bun = bunPkg;
    java = javaPkg;
    kotlin = kotlinPkg;
    android = androidPkg;
  };

  extraPackages = if builtins.isFunction packages then packages pkgs else packages;

  # Compiled languages that link via the system/wrapped C compiler need
  # mkShell (unless llvm is included, which provides its own cc-wrapper).
  needsCC =
    llvmPkg == null
    && (
      lib.any (p: p != null) [
        rustPkg
        goPkg
        zigPkg
        leanPkg
        blazePkg
        forgePkg
      ]
      || (androidPkg != null && androidNativeLibs && pkgs.stdenv.hostPlatform.isLinux)
    );
  useCC = if cc != null then cc else needsCC;
  baseMkShell = if useCC then pkgs.mkShell else pkgs.mkShellNoCC;
  mkShellFn = if stdenv != null then baseMkShell.override { inherit stdenv; } else baseMkShell;

  venvHook = lib.optionalString (pythonVenv && pythonPkg != null) (
    if (pythonPkg.uv or null) != null then
      ''
        if [ ! -d ".venv" ]; then
          uv venv
        fi
        . .venv/bin/activate
      ''
    else
      ''
        if [ ! -d ".venv" ]; then
          python3 -m venv .venv
        fi
        . .venv/bin/activate
      ''
  );
  nodeBinHook = lib.optionalString (nodeBinEnabled && nodePkg != null) ''
    export PATH="$PWD/node_modules/.bin:$PATH"
  '';
  javaHook = lib.optionalString (activeJavaHome != null && (javaIsDrv || kotlinIsDrv)) ''
    export JAVA_HOME="${activeJavaHome}"
  '';
  androidHook = lib.optionalString (androidSdkRoot != null) (
    (
      if androidPreferLocal then
        ''
          if [ -z "''${ANDROID_HOME:-}" ]; then
            if [ -d "$HOME/Library/Android/sdk" ]; then
              export ANDROID_HOME="$HOME/Library/Android/sdk"
            elif [ -d "$HOME/Android/Sdk" ]; then
              export ANDROID_HOME="$HOME/Android/Sdk"
            else
              export ANDROID_HOME="${androidSdkRoot}"
            fi
          fi
        ''
      else
        ''
          export ANDROID_HOME="${androidSdkRoot}"
        ''
    )
    + ''
      export ANDROID_SDK_ROOT="$ANDROID_HOME"
      export PATH="$ANDROID_HOME/platform-tools:$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"
    ''
    + lib.optionalString androidLocalProperties ''
      if [ -n "''${ANDROID_HOME:-}" ] && [ -w . ]; then
        if [ -f "local.properties" ]; then
          current_sdk=$(grep -E '^sdk\.dir=' local.properties | head -n1 | cut -d'=' -f2- || true)
          if [ -n "$current_sdk" ] && [ ! -d "$current_sdk" ]; then
            tmp_local=$(mktemp local.properties.XXXXXX)
            sed "s|^sdk\.dir=.*|sdk.dir=$ANDROID_HOME|" local.properties > "$tmp_local" && mv "$tmp_local" local.properties
          fi
        else
          printf 'sdk.dir=%s\n' "$ANDROID_HOME" > local.properties
        fi
      fi
    ''
  );

  combinedHook = lib.concatStringsSep "\n" (
    lib.filter (s: s != "") [
      nodeBinHook
      javaHook
      androidHook
      venvHook
      shellHook
    ]
  );

  mergedEnv =
    (lib.optionalAttrs (pythonVenv && pythonPkg != null) {
      PIP_DISABLE_PIP_VERSION_CHECK = "1";
    })
    // lib.optionalAttrs (activeJavaHome != null) {
      JAVA_HOME = activeJavaHome;
    }
    // lib.optionalAttrs (androidSdkRoot != null && !androidPreferLocal) {
      ANDROID_HOME = androidSdkRoot;
      ANDROID_SDK_ROOT = androidSdkRoot;
    }
    // env;
in
mkShellFn (
  shellAttrs
  // {
    inherit name inputsFrom;
    packages = builtins.attrValues toolchains ++ extraPackages;
    passthru = {
      inherit toolchains;
    }
    // passthru;
  }
  // lib.optionalAttrs (mergedEnv != { }) { env = mergedEnv; }
  // lib.optionalAttrs (combinedHook != "") { shellHook = combinedHook; }
)
