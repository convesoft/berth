//! Prerequisites that several test files share.

use std::process::Command;

/// Fails the test unless the user manager answers `busctl`, which berth reaches it through. Inside
/// a sandbox it does not.
pub fn require_user_bus() {
    let out = Command::new("busctl")
        .args(["--user", "--timeout=5", "get-property"])
        .args(["org.freedesktop.systemd1", "/org/freedesktop/systemd1"])
        .args(["org.freedesktop.systemd1.Manager", "Version"])
        .output();
    assert!(
        out.as_ref().is_ok_and(|o| o.status.success()),
        "this test needs a systemd user manager on the user bus: {out:?}"
    );
}
