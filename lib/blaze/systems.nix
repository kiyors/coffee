# The Nix systems upstream blaze publishes a release binary for, in
# lib/common/systems.nix order. NOT every system coffee supports: upstream
# ships no x86_64-linux (or any other) binary. Kept in sync with PLATFORMS in
# crates/pins/src/update/blaze.rs (`crates/init/tests/sync.rs` checks it).
[
  "aarch64-linux"
  "aarch64-darwin"
]
