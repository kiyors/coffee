[← Back to README](../README.md) · [Templates](templates.md)

# Pinned Versions and Staying on One

crucible does not ask upstream for "the newest" at build time. Every release it
serves is pinned in `data/`, inside the crucible revision your `flake.lock`
points at, and evaluation fails loudly instead of substituting a version you
did not ask for. That keeps builds reproducible, but it raises a fair question:
what happens to a project that names a release after crucible's pins move past
it?

## Nothing moves until you update the input

crucible is an ordinary flake input. Its pins, including all of `data/`, live in
whatever revision `flake.lock` records, so a project keeps working unchanged
until that input moves. Two updates are worth telling apart:

```sh
nix flake update                 # every input, crucible included
nix flake update nixpkgs         # only nixpkgs; crucible stays locked
nix flake update crucible        # deliberately move the pins
```

`nix flake update nixpkgs` is the usual safe update: it moves nixpkgs without
touching the toolchain pins. Updating crucible is a toolchain change and is
worth its own commit.

## Line specs track the pin; exact specs do not

Most toolchains accept a _line_ ("24", "1.27", "3.14", "0.5") next to an exact
release. A line resolves to the newest release crucible has pinned inside it,
so it keeps building as the pins move. An exact release resolves only to
itself, which is what you want for reproducibility — and why it needs a way to
stay pinned when crucible's window moves on.

| Request               | After `nix flake update crucible`                        |
| --------------------- | -------------------------------------------------------- |
| `version = "24"`      | resolves to the new 24.x pin                             |
| `version = "24.24.0"` | resolves only while 24.24.0 is in the pin                |
| `version = "latest"`  | resolves to the pin's newest release                     |
| `version = "1.99"`    | Rust: needs the channel's own manifest input (see below) |

## Staying on one release

These inputs live in **your** `flake.lock`, so a crucible update cannot take
them away:

| Toolchain | Argument                                    | What it pins                                               |
| --------- | ------------------------------------------- | ---------------------------------------------------------- |
| Node.js   | `shasums = node-shasums`                    | a `flake = false` input with `SHASUMS256.txt`              |
| Node.js   | `sha256 = "sha256-…"`                       | one release, fetched at evaluation                         |
| Go        | `hashes = { x86_64-linux = "sha256-…"; … }` | one exact release, per system                              |
| Python    | `sha256sums = python-sums`                  | a `flake = false` input with `SHA256SUMS`                  |
| Rust      | `manifest = rust-manifest`                  | a `flake = false` input with `channel-rust-<channel>.toml` |
| Rust      | `sha256 = "sha256-…"`                       | one channel manifest, fetched at evaluation                |

```nix
inputs = {
  # A flake = false input is locked by hash, so `nix flake update crucible`
  # cannot move this release. `nix flake update node-shasums` does.
  node-shasums = {
    url = "https://nodejs.org/dist/v22.11.0/SHASUMS256.txt";
    flake = false;
  };
};

node = crucible.lib.${system}.node.toolchain {
  version = "22.11.0";
  shasums = node-shasums;
};
```

The pinned newer packages keep a **window** of recent releases instead of one:
tsrs, the Laravel CLI, LLVM, Lean, blaze and forge all still resolve an exact release that
was pinned before the last scheduled update. `latest` and a line pick the newest
release in the window (for LLVM and Lean, the newest one built for the current
system). When a release finally leaves the window, the error names
the ones that remain, and freezing the crucible revision keeps the release you
have:

```sh
nix flake update nixpkgs     # keep the crucible revision you are on
```

## The window

`data/<lang>/<pkg>.json` for those packages is

```json
{
  "latest": "0.5.5",
  "releases": {
    "0.5.3": { "version": "0.5.3", "date": "2026-12-11", "platforms": { … } },
    "0.5.5": { "version": "0.5.5", "date": "2026-12-12", "platforms": { … } }
  }
}
```

- `crucible update <scope>` pins the newest release and keeps up to five recent
  ones, dropping the oldest past that.
- Releases are ordered by upstream publish date, not by version: tsrs versions
  are prereleases where `beta.tsrs9` sorts below `beta.tsrs10`.
- `crucible update <scope> --version <release>` pins one explicitly.
- `crucible update --check` re-verifies **every** retained release against its
  upstream checksums, so an old entry cannot rot unnoticed.
- LLVM and Lean releases keep only the systems upstream published an archive
  for; `latest` and a line skip releases without a build for the current system,
  while an exact release fails with a message naming what upstream ships.

The window is a compromise: big enough that a project can skip a few scheduled
updates, small enough that the data file and the provenance check stay readable.
It is maintained by `crucible update`; never edit `data/**/*.json` by hand.

Other pins are selected by something other than a window: Node.js, Python,
Go, Zig and Deno keep one release per supported line or major, and the
package managers one per line. The `huacnlee/cargo` fork is not selectable at
all — every Rust toolchain wraps the version in `data/rust/cargo.json` — so it
keeps one pin; a project that needs the fork release it was on keeps the
crucible revision that pinned it.

## Deno keeps a major, not a window

Deno is pinned per major rather than per release, so its file stays
`{ "<major>": { version, platforms } }`. `crucible update deno` refreshes the
newest major and, when a new major appears, carries the previous one over
unchanged for one cycle before dropping it. Deno 1 predates that policy and is
not re-added; a major older than the two in `data/deno/deno.json` needs the
crucible revision that pinned it.

## When a version is not pinned

Evaluation stops with a `crucible:` error naming the pinned releases and the
next step; there is no silent substitution:

```
crucible: Go "1.26.9" matches no pinned release (1.26.12, 1.27.5).
For another release, pass its per-system `hashes`;
`nix run github:kiyors/crucible#crucible-full -- pin go <version>` prints them.
```

The three ways out, in order of preference:

1. Pass the release's own checksums (`shasums`, `hashes`, `sha256sums`,
   `manifest`, `sha256`), which stay pinned in your lock.
2. Request a line instead of an exact release, if the line is still supported.
3. Keep the crucible revision you have (`nix flake update nixpkgs`), and update
   crucible when you are ready to move the whole toolchain.

`swift`, `elixir` and `hashi` have no pins at all: they come from nixpkgs (see
[Template policy](template-policy.md)).
