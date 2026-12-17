[← Back to README](../README.md) · [Templates](templates.md)

# Deno

Crucible packages official `denoland/deno` GitHub release builds.

## Toolchain attributes

| Attribute  | Value                         |
| ---------- | ----------------------------- |
| `.deno`    | The `deno` executable         |
| `.version` | Pinned release version string |

## API

```nix
crucible.lib.${system}.deno.toolchain {
  version ? "latest";  # newest pinned release, major ("2"), or exact pinned release
}
```

- Pinned in `data/deno/deno.json` and refreshed by `crucible update deno`; the pin holds the newest Deno 2, 2.9.9. When a new major ships, the previous one keeps the release it had for one update cycle, so a project on `version = "2"` is not broken by the update that pins Deno 3. Deno 1 predates this and is not re-added.
- Unpinned majors or releases fail at evaluation time instead of silently substituting another version. A major older than the two the pin keeps needs the crucible revision that pinned it; see [Pinned versions](versions.md).
- **No `fromDenoJson`:** `deno.json` / `deno.jsonc` pin dependencies and tasks, not the Deno runtime version itself. Pass `version = "2"` to stay on the 2.x line when newer majors are pinned.

## `devShell`

```nix
devShells.default = pkgs.mkShellNoCC {
  packages = [ (crucible.lib.${system}.deno.toolchain { }) ];
};
```
