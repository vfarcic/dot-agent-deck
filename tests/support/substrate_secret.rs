//! The live KinD test's temporary credential setup, also exercised against
//! the file-backed cluster in `e2e_substrate_kind_secret`.

use std::process::{Command, Stdio};

pub struct SecretGuard<F: Fn(&str) -> Command> {
    command: F,
}

impl<F: Fn(&str) -> Command> SecretGuard<F> {
    pub fn create(command: F) -> Result<Self, String> {
        let guard = Self { command };
        let out = (guard.command)("script")
            .arg("secret")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("run secret: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "secret failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(guard)
    }
}

impl<F: Fn(&str) -> Command> Drop for SecretGuard<F> {
    fn drop(&mut self) {
        match (self.command)("script")
            .arg("secret-delete")
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) if out.status.success() => {}
            _ => eprintln!(
                "the test's Secret could not be deleted; run scripts/substrate-kind.sh secret-delete"
            ),
        }
    }
}
