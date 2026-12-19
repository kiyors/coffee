# Shared streaming unpacker for `.tar.zst` toolchain archives.
#
# Upstream archives like LLVM and Lean 4 compress with a 1 GiB zstd window
# (`--long=30`), which the decoder refuses unless given `--long=31 --memory=1100MB`.
# Streaming straight into `$out` avoids a second multi-gigabyte copy in the build
# directory, and `chmod -R u+w "$out"` ensures Nix-built archives (whose files
# arrive 0555/0444) remain writable for patchelf, shebang patching, or cleanup.
_:
{
  dest ? "$out",
  extraInstall ? "",
}:
''
  runHook preInstall
  mkdir -p ${dest}
  zstd -dc --long=31 --memory=1100MB "$src" | tar -xf - --strip-components=1 -C ${dest}
  chmod -R u+w ${dest}
  ${extraInstall}
  runHook postInstall
''
