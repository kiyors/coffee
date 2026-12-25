//! Completion notification wrapper respecting `--no-notify`, `--dry-run`, and `--json`.

use common::notify;

/// Send a best-effort completion notification when enabled and mutating.
pub fn maybe_send(dry_run: bool, no_notify: bool, json: bool, message: &str) {
    if dry_run || no_notify || json {
        return;
    }
    notify::send("Coffee Cleanup", message);
}
