[← Back to README](../README.md) · [Templates](templates.md)

# Python

Coffee packages relocatable CPython builds from [python-build-standalone](https://github.com/astral-sh/python-build-standalone) alongside [uv](https://docs.astral.sh/uv), preconfigured to use that interpreter and never download another Python.

## Toolchain attributes

| Attribute        | Value                                                                                      |
| ---------------- | ------------------------------------------------------------------------------------------ |
| `.python`        | CPython alone (`python3`, `pip`, headers, standard library)                                |
| `.uv`            | `uv` and `uvx` wrapped for this Python, or `null` (`uv = false`)                           |
| `.pythonVersion` | Major.minor string (e.g. `"3.14"`)                                                         |
| `.sitePackages`  | Site-packages path (`"lib/python3.14/site-packages"` or `"lib/python3.14t/site-packages"`) |

## API

### `toolchain`

```nix
coffee.lib.${system}.python.toolchain {
  version ? "3";        # "3" (newest pinned line), line ("3.14"), PEP 440 specifier
                        # (">=3.12,<3.15", "~=3.13.2"), or exact release; trailing "t"
                        # ("3.14t", "3.14.10t") selects the freethreaded build
  uv ? true;            # include uv, set up for this Python
  sha256sums ? null;    # a python-build-standalone release's SHA256SUMS as a file
}
```

- Pins hold the newest release of each line python.org still fixes (3.11 to 3.15 today, the `bugfix` and `security` lines of its release cycle).
- Freethreaded (no-GIL) builds are pinned as lines of their own next to the regular ones (3.13t to 3.15t today). Specs with `t` never select GIL builds and vice versa; PyPy and GraalPy are rejected at evaluation time.
- For an unpinned release, run `nix run github:kiyors/coffee#coffee-full -- pin python <x.y.z>` and pass the `SHA256SUMS` flake input as `sha256sums`:

```nix
inputs.pbs-sums = {
  url = "https://github.com/astral-sh/python-build-standalone/releases/download/20251014/SHA256SUMS";
  flake = false;
};
# ...
coffee.lib.${system}.python.toolchain { version = "3.14.0"; sha256sums = pbs-sums; }
```

### `fromPythonVersion` and `fromPyprojectToml`

```nix
coffee.lib.${system}.python.fromPythonVersion { file = ./.python-version; uv ? true; sha256sums ? null; }
coffee.lib.${system}.python.fromPyprojectToml { file = ./pyproject.toml; uv ? true; sha256sums ? null; }
```

- `fromPythonVersion`: reads the first entry of `.python-version` (`3.14`, `3.14.2`, `cpython@3.14`, `cpython-3.14`, `3.14t`, or a specifier).
- `fromPyprojectToml`: checks `.python-version` next to `pyproject.toml`, then `project.requires-python`, then the newest pinned line. A `.python-version` disallowed by `requires-python` fails at evaluation time.

## `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (coffee.lib.${system}.python.fromPyprojectToml { file = ./pyproject.toml; })
  ];
};
```

- Coffee's `uv` runs with `UV_PYTHON` pointed at this `python3`, `UV_NO_MANAGED_PYTHON=1`, and `UV_PYTHON_DOWNLOADS=never` (set as wrapper defaults and enforced in the shell setup hook, unsetting `UV_MANAGED_PYTHON` and `UV_PYTHON_PREFERENCE`).
- CPython is marked `EXTERNALLY-MANAGED` (PEP 668) so `pip install` / `uv pip install --system` point at a virtual environment.
- `sysconfig` paths are rewritten to this prefix and the shell's `cc`, `c++`, and `ar` so C extensions compile cleanly in a dev shell.

## Home Manager

```nix
programs.coffee.python = {
  enable = true;
  # package = inputs.coffee.lib.${pkgs.stdenv.hostPlatform.system}.python.toolchain { version = "3.13"; };
  extraPackages = [ pkgs.ruff ];
};
```

- Adds `~/.local/bin` (for `uv tool install`) to `PATH`.
- Warns if `PYTHONHOME`, `UV_PYTHON*`, or `UV_MANAGED_PYTHON` is set in session variables.

## How a toolchain is built

1. `lib/python/toolchain.nix` resolves the spec against `data/python/python.json` or a supplied `SHA256SUMS`.
2. `lib/python/python.nix` unpacks `install_only` (`autoPatchelf` on Linux, `dontStrip` on macOS, `sysconfig` rewritten, `EXTERNALLY-MANAGED` added).
3. `lib/python/uv.nix` installs `uv` and `uvx` wrapped for that `python3`.
4. `symlinkJoin` joins Python and `uv` with the setup hook.
