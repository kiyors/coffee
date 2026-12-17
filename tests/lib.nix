# Shared helpers for language test suites under tests/<lang>/default.nix.
{ lib }:
{
  # Whether evaluating a toolchain fails with an evaluation error.
  rejected = toolchain: !(builtins.tryEval toolchain.drvPath).success;

  # Assert on thrown text across a list of source files (tryEval reports failure
  # but not the message). Collapse whitespace so phrases can span nixfmt lines.
  says =
    files: phrase:
    let
      source = lib.concatMapStrings builtins.readFile files;
      flat = lib.concatStringsSep " " (
        builtins.filter builtins.isString (builtins.split "[[:space:]]+" source)
      );
    in
    lib.strings.hasInfix phrase flat;

  # Pinned release window sorted oldest-first, matching lib/common/releases.nix.
  window = pins: (import ../lib/common/releases.nix { inherit lib; }).releases "test" pins;
}
