//! PRD #164: a second, ordinary local account for the Windows tests about what
//! another user of the machine can do.
//!
//! It creates and deletes a real account, so it runs only on a GitHub-hosted
//! runner, a machine thrown away after the job, and only where `ci.yml` asks
//! for it. Anywhere else [`SecondAccount::create`] answers `None` and the test
//! prints that it was skipped.
//!
//! That guard reads environment variables anyone can set. It keeps the tests
//! from creating an account on a developer's machine by accident; it is not a
//! security boundary. The account's password goes to `net.exe` on its command
//! line, where other processes can read it. That is accepted: the account
//! exists for the length of one test, on a machine nobody else uses.

use std::process::Command;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW,
    RevertToSelf,
};

/// Set to `1` by the `build-windows` test step in `.github/workflows/ci.yml`.
const OPT_IN: &str = "DAD_CI_SECOND_ACCOUNT_TESTS";

/// An ordinary local account, deleted on drop.
pub(crate) struct SecondAccount {
    name: String,
    token: Token,
}

struct Token(HANDLE);
// SAFETY: a token handle is process-wide, not tied to the thread it came from.
unsafe impl Send for Token {}
// SAFETY: as above; it is only read after creation.
unsafe impl Sync for Token {}

impl Drop for Token {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle `LogonUserW` returned, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn net(args: &[&str]) -> std::process::Output {
    let net = crate::platform::exe_lookup::system_program("net.exe").expect("System32");
    Command::new(net).args(args).output().expect("run net.exe")
}

impl SecondAccount {
    /// Create the account, or print a skip and answer `None` where that is not
    /// allowed (see the module docs).
    pub(crate) fn create() -> Option<Self> {
        let is = |name: &str, value: &str| std::env::var(name).is_ok_and(|v| v == value);
        if !(is(OPT_IN, "1")
            && is("GITHUB_ACTIONS", "true")
            && is("RUNNER_ENVIRONMENT", "github-hosted"))
        {
            eprintln!("SKIP: creates a local account, so it runs only on the CI runner");
            return None;
        }
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).expect("random bytes");
        let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("dadtest{}", &hex[..10]);
        // At most 14 characters, or `net user` stops to ask a question.
        let password = format!("aA1!{}", &hex[6..16]);
        let added = net(&["user", &name, &password, "/add"]);
        assert!(added.status.success(), "create the account: {added:?}");
        // From here on the guard deletes the account, whatever fails.
        let mut account = Self {
            name,
            token: Token(std::ptr::null_mut()),
        };
        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
        // SAFETY: the three strings are NUL-terminated and outlive the call;
        // `token` is a valid out-pointer.
        let logged_on = unsafe {
            LogonUserW(
                wide(&account.name).as_ptr(),
                wide(".").as_ptr(),
                wide(&password).as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut account.token.0,
            )
        } != 0;
        assert!(
            logged_on,
            "log on as the account: {}",
            std::io::Error::last_os_error()
        );
        Some(account)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The account's SID, read from its own logon token.
    pub(crate) fn sid(&self) -> String {
        crate::platform::paths::user_sid_in_token(self.token.0).expect("read the account's SID")
    }

    /// Run `f` as this account, on a thread of its own. Only what `f` does on
    /// that thread is the account's: a thread or process it starts is not.
    pub(crate) fn run<T: Send>(&self, f: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    // SAFETY: the token is live for as long as `self`.
                    assert!(
                        unsafe { ImpersonateLoggedOnUser(self.token.0) } != 0,
                        "impersonate: {}",
                        std::io::Error::last_os_error()
                    );
                    let result = f();
                    // SAFETY: ends the impersonation this thread began.
                    unsafe { RevertToSelf() };
                    result
                })
                .join()
                .expect("what runs as the account panicked")
        })
    }
}

impl Drop for SecondAccount {
    fn drop(&mut self) {
        let deleted = net(&["user", &self.name, "/delete"]);
        if !deleted.status.success() {
            eprintln!("could not delete the account {}: {deleted:?}", self.name);
        }
    }
}
