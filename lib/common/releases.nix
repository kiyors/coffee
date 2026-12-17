# Selecting one release from a pinned window, and wrapping windowed toolchains.
#
# A package that ships one archive per release has no version range to
# satisfy: a project names the release it is on, and `crucible update` moves
# the pins past it. Keeping only the newest pin made the next scheduled update
# break such a project for good, with no way back short of freezing the whole
# crucible input. So those pins are a window,
#
#   { latest, releases.<version> = { version, date, platforms } }
#
# and this resolves a `version` argument against it the same way everywhere:
# "latest", an exact pinned release, or a line ("0.5", "7") for the newest
# pinned release inside it.
#
# Dates order the window, not versions: tsrs tags releases `beta.tsrs9` and
# `beta.tsrs10`, and comparing those as versions puts 10 first.
{ lib }:
let
  inherit (builtins)
    attrValues
    concatStringsSep
    elemAt
    filter
    length
    sort
    ;

  # A line is a dotted prefix, so "0.5" does not match "0.50.1".
  inLine = spec: release: lib.hasPrefix "${spec}." release.version;

  # Oldest first, so the last release in a line is its newest.
  releasedBefore =
    latest: a: b:
    if a.date < b.date then
      true
    else if b.date < a.date then
      false
    # `update --version` can add a release published on the same day as the
    # pin's own latest; that one stays on top so the file's key order can
    # never decide which release "latest" means.
    else if a.version == latest then
      false
    else if b.version == latest then
      true
    else
      a.version < b.version;

  # Thrown for a pin that predates the window shape, or a hand-edited one:
  # every caller trusts these fields, so fail with the repair rather than a
  # missing-attribute trace.
  malformed =
    name:
    throw ''
      crucible: ${name}'s pin in data/ has no { latest, releases } window; it was not
      written by this crucible. Update the crucible input, or run `crucible update`.
    '';
  # Every pinned release, oldest first.
  releasesOf =
    name: data:
    if data ? latest && data ? releases && data.releases != { } then
      sort (releasedBefore data.latest) (attrValues data.releases)
    else
      malformed name;

  # Look up the platform source for `system`, or throw an actionable error naming
  # the systems upstream actually shipped for `release`.
  platformSource =
    name: release: system:
    release.platforms.${system}
      or (throw "crucible: ${name} ${release.version} has no build for ${system}; upstream ships ${concatStringsSep ", " (builtins.attrNames release.platforms)} only.");

  # The release `spec` names, or a `crucible:` error that lists the window and
  # ends with the caller's `next` advice. `where` narrows what "latest" and a
  # line may pick (forge uses it for the rustc releases a backend covers);
  # an exact release is still returned so the caller can explain why it does
  # not fit instead of reporting it as missing. `noMatch` customizes the error
  # when `where` filters out every release in the window.
  resolve =
    {
      name,
      spec,
      data,
      next,
      where ? (_: true),
      noMatch ? null,
    }:
    let
      all = releasesOf name data;
      wanted = lib.trim spec;
      candidates = filter where all;
      exact = lib.findFirst (release: release.version == wanted) null all;
      line = filter (inLine wanted) candidates;
    in
    if candidates == [ ] then
      throw (
        if noMatch != null then
          noMatch all
        else
          ''
            crucible: no pinned ${name} release matches the environment.
            The window is ${concatStringsSep ", " (map (release: release.version) all)}.
            ${next}
          ''
      )
    else if wanted == "latest" then
      elemAt candidates (length candidates - 1)
    else if exact != null then
      exact
    else if line != [ ] then
      elemAt line (length line - 1)
    else
      throw ''
        crucible: ${name} "${wanted}" matches no pinned release (${
          concatStringsSep ", " (map (release: release.version) all)
        }).
        ${next}
      '';

  # Shared `toolchain { version ? "latest" }` builder for windowed packages.
  windowToolchain =
    {
      pkgs,
      name,
      data,
      pkgFor,
      exampleLine,
      filterBySystem ? false,
    }:
    let
      assertNative = import ./cross.nix { inherit lib pkgs; };
      system = pkgs.stdenv.hostPlatform.system;
      available = release: release.platforms ? ${system};
      next = ''
        Pass one of those, or a line such as "${exampleLine}". The pin keeps a window of
        recent releases; to stay on one that has left it, keep the crucible revision
        your flake.lock already has (`nix flake update nixpkgs` moves nixpkgs without
        moving crucible).
      '';
      noMatch =
        all:
        let
          knownSystems = lib.unique (lib.concatMap (release: builtins.attrNames release.platforms) all);
        in
        ''
          crucible: no pinned ${name} release has a build for ${system}.
          The window is ${concatStringsSep ", " (map (release: release.version) all)};
          upstream ships ${concatStringsSep ", " knownSystems} only. Update crucible, or
          build on one of those systems.
        '';
    in
    {
      version ? "latest",
    }:
    assert (assertNative name "");
    pkgFor (resolve {
      inherit name data next;
      spec = version;
      where = if filterBySystem then available else (_: true);
      noMatch = if filterBySystem then noMatch else null;
    });
in
{
  releases = releasesOf;
  inherit platformSource resolve windowToolchain;
}
