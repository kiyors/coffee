# Composable devShell builder over crucible's language toolchains.
#
# Resolves explicit language settings and/or project files in `dir` offline,
# chooses `mkShell` vs `mkShellNoCC` from whether a C linker is needed,
# optionally manages a uv `.venv`, and exposes every resolved toolchain under
# `.toolchains` so `packages` outputs (like `buildRustPackage`) can reuse them.
{ pkgs, crucible }:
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
      throw "crucible: toolchain option expected bool, attrset, derivation, or null; got ${builtins.typeOf spec}.";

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
  packages ? [ ],
  cc ? null,
  stdenv ? null,
  venv ? false,
  nodeBin ? false,
  env ? { },
  shellHook ? "",
  inputsFrom ? [ ],
  name ? "crucible-shell",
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
      crucible.rust.fromToolchainFile args
    else if rustFile != null then
      crucible.rust.fromToolchainFile ({ file = rustFile; } // args)
    else
      crucible.rust.toolchain args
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
      crucible.node.fromPackageJson args
    else if nodeFile != null then
      crucible.node.fromPackageJson ({ file = nodeFile; } // args)
    else
      crucible.node.toolchain args
  );

  denoFile = firstExisting dir [
    "deno.json"
    "deno.jsonc"
  ];
  denoPkg = resolveWith deno (denoFile != null) crucible.deno.toolchain;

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
        crucible.python.fromPyprojectToml args
      else
        crucible.python.fromPythonVersion args
    else if pythonFile != null then
      if lib.hasSuffix ".toml" (toString pythonFile) then
        crucible.python.fromPyprojectToml ({ file = pythonFile; } // args)
      else
        crucible.python.fromPythonVersion ({ file = pythonFile; } // args)
    else
      crucible.python.toolchain args
  );

  goFile = firstExisting dir [
    "go.mod"
    "go.work"
  ];
  goPkg = resolveWith go (goFile != null) (
    args:
    if args ? file then
      crucible.go.fromGoMod args
    else if goFile != null then
      crucible.go.fromGoMod ({ file = goFile; } // args)
    else
      crucible.go.toolchain args
  );

  zigFile = firstExisting dir [ "build.zig.zon" ];
  zigPkg = resolveWith zig (zigFile != null) (
    args:
    if args ? file then
      crucible.zig.fromBuildZigZon args
    else if zigFile != null then
      crucible.zig.fromBuildZigZon (
        {
          file = zigFile;
          fallback = true;
        }
        // args
      )
    else
      crucible.zig.toolchain args
  );

  elmFile = firstExisting dir [ "elm.json" ];
  elmPkg = resolveWith elm (elmFile != null) (
    args:
    if args ? file then
      crucible.elm.fromElmJson args
    else if elmFile != null then
      crucible.elm.fromElmJson ({ file = elmFile; } // args)
    else
      crucible.elm.toolchain args
  );

  laravelPkg = resolveWith laravel false crucible.laravel.toolchain;
  llvmPkg = resolveWith llvm false crucible.llvm.toolchain;
  leanPkg = resolveWith lean false crucible.lean.toolchain;
  tsrsPkg = resolveWith tsrs false crucible.tsrs.toolchain;

  blazePkg =
    if blaze == null || blaze == false then
      null
    else if lib.isDerivation blaze then
      blaze
    else if blaze == true then
      if builtins.elem system crucible.blaze.systems then crucible.blaze.toolchain { } else null
    else if builtins.isAttrs blaze then
      crucible.blaze.toolchain blaze
    else
      throw "crucible: `blaze` in toolchain expected bool, attrset, derivation, or null.";

  forgePkg =
    if forge == null || forge == false then
      null
    else if lib.isDerivation forge then
      forge
    else if rustPkg == null then
      throw "crucible: `forge` in toolchain requires `rust` to be enabled or passed."
    else if forge == true then
      crucible.rust.forge { toolchain = rustPkg; }
    else if builtins.isAttrs forge then
      crucible.rust.forge ({ toolchain = rustPkg; } // forge)
    else
      throw "crucible: `forge` in toolchain expected bool, attrset, derivation, or null.";

  bunPkg =
    if bun == null || bun == false then
      null
    else if lib.isDerivation bun then
      bun
    else if bun == true then
      (crucible.node.toolchain {
        vitePlus = false;
        packageManager = "bun@1";
      }).packageManager
    else if builtins.isString bun then
      (crucible.node.toolchain {
        vitePlus = false;
        packageManager = "bun@${bun}";
      }).packageManager
    else if builtins.isAttrs bun then
      (crucible.node.toolchain {
        vitePlus = false;
        packageManager = "bun@${bun.version or "1"}";
      }).packageManager
    else
      throw "crucible: `bun` in toolchain expected bool, version string, attrset, derivation, or null.";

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
  };

  extraPackages = if builtins.isFunction packages then packages pkgs else packages;

  # Compiled languages that link via the system/wrapped C compiler need
  # mkShell (unless llvm is included, which provides its own cc-wrapper).
  needsCC =
    llvmPkg == null
    && lib.any (p: p != null) [
      rustPkg
      goPkg
      zigPkg
      leanPkg
      blazePkg
      forgePkg
    ];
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

  combinedHook = lib.concatStringsSep "\n" (
    lib.filter (s: s != "") [
      nodeBinHook
      venvHook
      shellHook
    ]
  );

  mergedEnv =
    (lib.optionalAttrs (pythonVenv && pythonPkg != null) {
      PIP_DISABLE_PIP_VERSION_CHECK = "1";
    })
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
