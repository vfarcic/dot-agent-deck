//! The live KinD test's temporary credential setup, also exercised against
//! the file-backed cluster in `e2e_substrate_kind_secret`.

use std::process::{Command, Stdio};

pub struct SecretGuard<F: Fn(&str) -> Command> {
    command: F,
}

impl<F: Fn(&str) -> Command> SecretGuard<F> {
    pub fn create(command: F) -> Result<Self, String> {
        // The script's labels identify its resources, not this invocation's.
        // Refuse the shared namespace even when it carries those labels.
        let namespace = probe(
            &command,
            &[
                "get",
                "namespace/dad-secrets",
                "--ignore-not-found",
                "-o",
                "name",
            ],
        )?;
        if !namespace.trim().is_empty() {
            return Err("refusing existing namespace dad-secrets; the live test must not reuse developer credentials".into());
        }
        let policy = probe(
            &command,
            &[
                "-n",
                "ate-system",
                "get",
                "configmap",
                "k8s-credential-provider-namespace-policy",
                "-o",
                "jsonpath={.data.namespace-policy\\.yaml}",
            ],
        )?;
        if policy.trim() != "policies: []" {
            return Err("refusing an existing credential-provider grant; the live test requires an empty policy".into());
        }
        let out = command("script")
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
        // A failed script invocation rolls back its own partial changes.
        // Arm teardown only after this invocation created its credentials.
        Ok(Self { command })
    }
}

fn probe(command: &impl Fn(&str) -> Command, args: &[&str]) -> Result<String, String> {
    let out = command("kubectl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("inspect live-test credential resources: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cannot inspect live-test credential resources: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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
